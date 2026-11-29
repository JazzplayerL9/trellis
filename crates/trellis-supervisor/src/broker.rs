//! In-memory State Graph store, policy gate, and delta broadcaster.

use std::sync::Arc;

use tokio::sync::{RwLock, broadcast, watch};
use trellis_proto::{
    AiStatusState, AudioState, BatteryStatus, CURRENT_PROTOCOL_VERSION, ClientRole, HealthEvent,
    HealthRingBuffer, HealthSeverity, IpcRequest, IpcResponse, PowerProfile, PowerState,
    PrivacyState, PrivacyTrigger, ProtoError, SleepLockDirective, SleepLockEvent, SleepLockMachine,
    StateDelta, StateSnapshot, TrellisConfig, VoiceState, WmState,
};

/// Capacity of the broadcast channel used to fan out [`StateDelta`] updates.
const BROADCAST_CAPACITY: usize = 256;

#[derive(Debug)]
struct BrokerInner {
    config: TrellisConfig,
    wm: WmState,
    privacy: PrivacyState,
    ai: AiStatusState,
    audio: AudioState,
    power: PowerState,
    sleep_lock: SleepLockMachine,
    health: HealthRingBuffer,
}

/// Thread-safe State Graph and capability broker shared across IPC connections and watchers.
#[derive(Debug, Clone)]
pub struct SupervisorBroker {
    inner: Arc<RwLock<BrokerInner>>,
    delta_tx: broadcast::Sender<StateDelta>,
    privacy_active_tx: watch::Sender<bool>,
}

impl SupervisorBroker {
    /// Creates a new broker initialized with `initial_config`.
    #[must_use]
    pub fn new(initial_config: TrellisConfig) -> Self {
        let (delta_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let (privacy_active_tx, _) = watch::channel(false);
        let mut health = HealthRingBuffer::default();
        let _ = health.push(
            "supervisor",
            HealthSeverity::Info,
            "trellis-supervisor initialized",
        );

        let inner = BrokerInner {
            config: initial_config,
            wm: WmState::default(),
            privacy: PrivacyState::default(),
            ai: AiStatusState {
                model_label: "unconfigured".to_owned(),
                ..AiStatusState::default()
            },
            audio: AudioState::default(),
            power: PowerState::default(),
            sleep_lock: SleepLockMachine::new(),
            health,
        };

        Self {
            inner: Arc::new(RwLock::new(inner)),
            delta_tx,
            privacy_active_tx,
        }
    }

    /// Subscribes to asynchronous [`StateDelta`] broadcasts.
    #[must_use]
    pub fn subscribe_deltas(&self) -> broadcast::Receiver<StateDelta> {
        self.delta_tx.subscribe()
    }

    /// Subscribes to instant Privacy Blackout activation notifications.
    #[must_use]
    pub fn subscribe_privacy_active(&self) -> watch::Receiver<bool> {
        self.privacy_active_tx.subscribe()
    }

    /// Returns whether Privacy Blackout Mode is currently engaged.
    pub async fn is_privacy_active(&self) -> bool {
        self.inner.read().await.privacy.active
    }

    /// Captures a complete, consistent [`StateSnapshot`].
    pub async fn snapshot(&self) -> StateSnapshot {
        let guard = self.inner.read().await;
        StateSnapshot {
            config: guard.config.clone(),
            wm: guard.wm.clone(),
            privacy: guard.privacy.clone(),
            ai: guard.ai.clone(),
            audio: guard.audio.clone(),
            power: guard.power.clone(),
            recent_health: guard.health.snapshot(),
        }
    }

    /// Advances the zero-flash `systemd-logind` sleep-lock state machine and enforces
    /// immediate Privacy Blackout severance whenever screen-lock privacy engages.
    pub async fn handle_sleep_lock_event(&self, event: SleepLockEvent) -> Vec<SleepLockDirective> {
        let (directives, privacy_update) = {
            let mut guard = self.inner.write().await;
            let directives = guard.sleep_lock.handle_event(event);
            let mut privacy_update = None;

            for &directive in &directives {
                match directive {
                    SleepLockDirective::EngageScreenLockPrivacy => {
                        let next = PrivacyState {
                            active: true,
                            trigger: Some(PrivacyTrigger::ScreenLock),
                            clipboard_masked: true,
                        };
                        privacy_update = Some(next);
                    }
                    SleepLockDirective::ReleaseScreenLockPrivacy => {
                        // Preserve an active UserHotkey blackout; only release ScreenLock trigger.
                        if guard.privacy.trigger == Some(PrivacyTrigger::ScreenLock) {
                            let next = PrivacyState {
                                active: false,
                                trigger: None,
                                clipboard_masked: true,
                            };
                            privacy_update = Some(next);
                        }
                    }
                    SleepLockDirective::ActivateSessionLock
                    | SleepLockDirective::DeactivateSessionLock
                    | SleepLockDirective::AcquireSleepInhibitor
                    | SleepLockDirective::ReleaseSleepInhibitor => {}
                }
            }
            (directives, privacy_update)
        };

        if let Some(next_privacy) = privacy_update {
            self.set_privacy_authoritative(next_privacy).await;
        }
        directives
    }

    /// Updates `UPower`-sourced battery/AC/lid fields while preserving the active power profile.
    pub async fn update_upower_state(
        &self,
        battery_pct: Option<u8>,
        battery_status: BatteryStatus,
        on_ac_power: bool,
        lid_closed: bool,
    ) {
        let updated = {
            let mut guard = self.inner.write().await;
            guard.power.battery_pct = battery_pct;
            guard.power.battery_status = battery_status;
            guard.power.on_ac_power = on_ac_power;
            guard.power.lid_closed = lid_closed;
            guard.power = guard.power.clone().clamped();
            guard.power.clone()
        };
        let _ = self.delta_tx.send(StateDelta::PowerUpdated(updated));
    }

    /// Updates the active `power-profiles-daemon` mode while preserving `UPower` telemetry.
    pub async fn update_power_profile(&self, profile: PowerProfile) {
        let updated = {
            let mut guard = self.inner.write().await;
            guard.power.profile = profile;
            guard.power.clone()
        };
        let _ = self.delta_tx.send(StateDelta::PowerUpdated(updated));
    }

    /// Records a structured health event and broadcasts [`StateDelta::HealthRecorded`].
    pub async fn record_health(
        &self,
        source: impl Into<String>,
        severity: HealthSeverity,
        message: impl Into<String>,
    ) -> HealthEvent {
        let event = {
            let mut guard = self.inner.write().await;
            guard.health.push(source, severity, message)
        };
        let _ = self
            .delta_tx
            .send(StateDelta::HealthRecorded(event.clone()));
        event
    }

    /// Validates a candidate TOML string in memory and atomically swaps the live config
    /// if valid.
    ///
    /// If parsing or validation fails, the existing active configuration remains untouched
    /// and a structured [`HealthSeverity::Warning`] event is recorded and broadcast.
    ///
    /// # Errors
    /// Returns [`ProtoError`] describing the exact syntax or semantic validation failure.
    pub async fn apply_config_toml(&self, toml_str: &str) -> Result<TrellisConfig, ProtoError> {
        match TrellisConfig::parse_and_validate(toml_str) {
            Ok(valid) => {
                let event = {
                    let mut guard = self.inner.write().await;
                    guard.config = valid.clone();
                    guard.health.push(
                        "config",
                        HealthSeverity::Info,
                        "configuration validated and hot-reloaded",
                    )
                };
                let _ = self
                    .delta_tx
                    .send(StateDelta::ConfigUpdated(Box::new(valid.clone())));
                let _ = self.delta_tx.send(StateDelta::HealthRecorded(event));
                Ok(valid)
            }
            Err(err) => {
                let _ = self
                    .record_health(
                        "config",
                        HealthSeverity::Warning,
                        format!("rejected invalid configuration (retained previous): {err}"),
                    )
                    .await;
                Err(err)
            }
        }
    }

    /// Evaluates an [`IpcRequest`] under the caller's [`ClientRole`] and current Privacy
    /// Blackout policy.
    pub async fn handle_request(&self, role: ClientRole, request: IpcRequest) -> IpcResponse {
        if role.blocked_in_privacy_mode() && self.is_privacy_active().await {
            return IpcResponse::Error {
                code: "privacy_blackout".to_owned(),
                message: "request blocked: Privacy Blackout Mode is active".to_owned(),
            };
        }

        match request {
            IpcRequest::Hello {
                protocol_version, ..
            } => {
                if !CURRENT_PROTOCOL_VERSION.accepts_client(protocol_version) {
                    return IpcResponse::Error {
                        code: "incompatible_protocol".to_owned(),
                        message: format!(
                            "client protocol {protocol_version} is incompatible with supervisor protocol {CURRENT_PROTOCOL_VERSION}"
                        ),
                    };
                }
                IpcResponse::Ok
            }
            IpcRequest::Subscribe => IpcResponse::Ok,
            IpcRequest::Ping => IpcResponse::Pong,
            IpcRequest::GetSnapshot => IpcResponse::Snapshot(Box::new(self.snapshot().await)),
            IpcRequest::GetConfigSchema => {
                match serde_json::to_string(&TrellisConfig::json_schema()) {
                    Ok(schema) => IpcResponse::ConfigSchema(schema),
                    Err(err) => IpcResponse::Error {
                        code: "schema_error".to_owned(),
                        message: format!("failed to serialize config schema: {err}"),
                    },
                }
            }
            IpcRequest::ValidateConfigToml { toml } => {
                match TrellisConfig::parse_and_validate(&toml) {
                    Ok(_) => IpcResponse::Ok,
                    Err(err) => IpcResponse::Error {
                        code: "validation_failed".to_owned(),
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::PublishWmState(wm) => {
                if role != ClientRole::Compositor {
                    return IpcResponse::Error {
                        code: "permission_denied".to_owned(),
                        message: "only the compositor may publish authoritative WM state"
                            .to_owned(),
                    };
                }
                {
                    let mut guard = self.inner.write().await;
                    guard.wm = wm.clone();
                }
                let _ = self.delta_tx.send(StateDelta::WmUpdated(wm));
                IpcResponse::Ok
            }
            IpcRequest::SetPrivacyState(new_privacy) => {
                if !role.may_control_privacy() {
                    let _ = self
                        .record_health(
                            "privacy",
                            HealthSeverity::Warning,
                            format!("blocked unauthorized privacy toggle attempt from `{role:?}`"),
                        )
                        .await;
                    return IpcResponse::Error {
                        code: "permission_denied".to_owned(),
                        message: "only the compositor may change Privacy Blackout state".to_owned(),
                    };
                }
                self.set_privacy_authoritative(new_privacy).await;
                IpcResponse::Ok
            }
            IpcRequest::PublishAudioState(audio) => self.publish_audio_state(role, audio).await,
            IpcRequest::PublishPowerState(power) => self.publish_power_state(role, power).await,
        }
    }

    async fn publish_audio_state(&self, role: ClientRole, audio: AudioState) -> IpcResponse {
        if !role.may_publish_system_telemetry() {
            return IpcResponse::Error {
                code: "permission_denied".to_owned(),
                message: "only compositor or system daemons may publish audio telemetry".to_owned(),
            };
        }
        let normalized = audio.clamped();
        {
            let mut guard = self.inner.write().await;
            guard.audio = normalized.clone();
        }
        let _ = self.delta_tx.send(StateDelta::AudioUpdated(normalized));
        IpcResponse::Ok
    }

    async fn publish_power_state(&self, role: ClientRole, power: PowerState) -> IpcResponse {
        if !role.may_publish_system_telemetry() {
            return IpcResponse::Error {
                code: "permission_denied".to_owned(),
                message: "only compositor or system daemons may publish power telemetry".to_owned(),
            };
        }
        let normalized = power.clamped();
        {
            let mut guard = self.inner.write().await;
            guard.power = normalized.clone();
        }
        let _ = self.delta_tx.send(StateDelta::PowerUpdated(normalized));
        IpcResponse::Ok
    }

    async fn set_privacy_authoritative(&self, new_privacy: PrivacyState) {
        let active = new_privacy.active;
        let updated_ai = {
            let mut guard = self.inner.write().await;
            guard.privacy = new_privacy.clone();
            if active {
                guard.ai.voice_state = VoiceState::BlackoutSevered;
            } else if guard.ai.voice_state == VoiceState::BlackoutSevered {
                guard.ai.voice_state = VoiceState::Off;
            }
            guard.ai.clone()
        };

        // Notify connection loops FIRST so AI/MCP sockets sever immediately.
        let _ = self.privacy_active_tx.send(active);
        let _ = self.delta_tx.send(StateDelta::PrivacyUpdated(new_privacy));
        let _ = self.delta_tx.send(StateDelta::AiStatusUpdated(updated_ai));
    }
}
