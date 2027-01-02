//! In-memory State Graph store, policy gate, and delta broadcaster.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::{RwLock, broadcast, watch};
use trellis_proto::ai_web_config::AiWebConfig;
use trellis_proto::documents::OpenRequest;
use trellis_proto::{
    ActionError, ActionErrorCode, ActionReport, ActionResult, AiStatusState, AudioState,
    BatteryStatus, CURRENT_PROTOCOL_VERSION, ClientRole, DesktopAction, HealthEvent,
    HealthRingBuffer, HealthSeverity, IpcRequest, IpcResponse, PowerProfile, PowerState,
    PrivacyState, PrivacyTrigger, ProtoError, SleepLockDirective, SleepLockEvent, SleepLockMachine,
    SleepLockPhase, StateDelta, StateSnapshot, TrellisConfig, VoiceState, WmState,
};
use trellis_watch::record::Record;

use crate::actions::ActionDesk;
use crate::devices::DeviceReader;
use crate::services::ServiceReader;
use crate::stalls::StallLog;
use crate::web::WebDesk;

mod confirm;
mod documents;
mod web;

mod ending;
pub mod presence;
mod report;
mod scenes;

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
    /// Connections that say they listen to the user.
    listeners: usize,
    /// The connection that said last what the chat does.
    chat_owner: Option<presence::Owner>,
}

impl BrokerInner {
    /// What the voice state is outside a blackout.
    const fn voice_state(&self) -> VoiceState {
        if self.listeners > 0 {
            VoiceState::Listening
        } else {
            VoiceState::Off
        }
    }
}

/// Observable summary of the [`SleepLockMachine`], published after every transition.
///
/// Lets the `logind` bridge can react to transitions driven by other callers (e.g. a lock-surface
/// commit) without blocking its signal loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SleepLockStatus {
    /// Current machine phase.
    pub phase: SleepLockPhase,
    /// Whether the machine believes a `logind` delay inhibitor is held.
    pub inhibitor_held: bool,
}

impl SleepLockStatus {
    const fn of(machine: &SleepLockMachine) -> Self {
        Self {
            phase: machine.phase(),
            inhibitor_held: machine.inhibitor_held(),
        }
    }
}

/// A compositor update that says "locked, but no blackout" (`blackout_on_screen_lock = false`)
/// while the supervisor holds its own suspend blackout only reports the lock: it must neither
/// lift that blackout nor count as the unlock in `reconcile_sleep_lock_locked`.
fn lock_notice_during_sleep(guard: &BrokerInner, update: PrivacyState) -> PrivacyState {
    if update.session_locked
        && !update.active
        && guard.sleep_lock.phase() != SleepLockPhase::Unlocked
    {
        return PrivacyState {
            session_locked: true,
            ..guard.privacy.clone()
        };
    }
    update
}

/// The answer to whoever is not served during Privacy Blackout.
fn blacked_out() -> IpcResponse {
    IpcResponse::Error {
        code: "privacy_blackout".to_owned(),
        message: "request blocked: Privacy Blackout Mode is active".to_owned(),
    }
}

/// The answer to [`IpcRequest::GetConfigSchema`].
fn config_schema() -> IpcResponse {
    match serde_json::to_string(&TrellisConfig::json_schema()) {
        Ok(schema) => IpcResponse::ConfigSchema(schema),
        Err(err) => IpcResponse::Error {
            code: "schema_error".to_owned(),
            message: format!("failed to serialize config schema: {err}"),
        },
    }
}

/// The answer to a request the caller's role may not make.
pub(crate) fn denied(message: &str) -> IpcResponse {
    IpcResponse::Error {
        code: "permission_denied".to_owned(),
        message: message.to_owned(),
    }
}

/// Thread-safe State Graph and capability broker shared across IPC connections and watchers.
#[derive(Debug, Clone)]
pub struct SupervisorBroker {
    inner: Arc<RwLock<BrokerInner>>,
    delta_tx: broadcast::Sender<StateDelta>,
    /// Blackout epoch: incremented every time Privacy Blackout is (re-)engaged. Connections
    /// of blocked roles sever when it moves past the value they saw at connect, so even a
    /// blackout that started and ended while a connection task was busy is never missed.
    privacy_active_tx: watch::Sender<u64>,
    sleep_lock_tx: watch::Sender<SleepLockStatus>,
    actions: ActionDesk,
    web: WebDesk,
    record: Arc<Mutex<Record>>,
    stalls: Arc<Mutex<StallLog>>,
    services: ServiceReader,
    /// Tells what the computer is made of.
    devices: DeviceReader,
}

impl SupervisorBroker {
    /// Creates a new broker initialized with `initial_config`.
    #[must_use]
    pub fn new(initial_config: TrellisConfig) -> Self {
        let (delta_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let (privacy_active_tx, _) = watch::channel(0_u64);
        let (sleep_lock_tx, _) = watch::channel(SleepLockStatus::of(&SleepLockMachine::new()));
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
            listeners: 0,
            chat_owner: None,
        };

        Self {
            inner: Arc::new(RwLock::new(inner)),
            delta_tx,
            privacy_active_tx,
            sleep_lock_tx,
            actions: ActionDesk::default(),
            web: WebDesk::installed(),
            record: Arc::new(Mutex::new(Record::new(None))),
            stalls: Arc::default(),
            services: ServiceReader::default(),
            devices: DeviceReader::default(),
        }
    }

    /// Asks `services` about services instead of `systemd`.
    #[must_use]
    pub fn with_services(mut self, services: ServiceReader) -> Self {
        self.services = services;
        self
    }

    /// Reads the devices with `devices` instead of this computer's.
    #[must_use]
    pub fn with_devices(mut self, devices: DeviceReader) -> Self {
        self.devices = devices;
        self
    }

    /// Looks things up with `web` instead of the installed programs.
    #[must_use]
    pub fn with_web(mut self, web: WebDesk) -> Self {
        self.web = web;
        self
    }

    /// Counts what its work takes in `record`.
    #[must_use]
    pub fn with_record(mut self, record: Record) -> Self {
        self.record = Arc::new(Mutex::new(record));
        self
    }

    /// One run of `piece` that began at `started` is over, and may take `limit`.
    pub fn note(&self, piece: &str, started: Instant, limit: Duration) {
        let now = Instant::now();
        let mut record = self.record.lock().unwrap_or_else(PoisonError::into_inner);
        record.note(piece, now.saturating_duration_since(started), limit);
        record.tend(now);
    }

    /// Uses `actions` as the desk for AI actions (the default one keeps no log).
    #[must_use]
    pub fn with_actions(mut self, actions: ActionDesk) -> Self {
        self.actions = actions;
        self
    }

    /// The desk AI actions pass through.
    #[must_use]
    pub const fn actions(&self) -> &ActionDesk {
        &self.actions
    }

    /// Subscribes to [`SleepLockStatus`] changes (phase and inhibitor bookkeeping).
    #[must_use]
    pub fn subscribe_sleep_lock(&self) -> watch::Receiver<SleepLockStatus> {
        self.sleep_lock_tx.subscribe()
    }

    /// Returns the current [`SleepLockStatus`].
    #[must_use]
    pub fn sleep_lock_status(&self) -> SleepLockStatus {
        *self.sleep_lock_tx.borrow()
    }

    /// Subscribes to asynchronous [`StateDelta`] broadcasts.
    #[must_use]
    pub fn subscribe_deltas(&self) -> broadcast::Receiver<StateDelta> {
        self.delta_tx.subscribe()
    }

    /// Subscribes to the Privacy Blackout epoch, which increments on every blackout start.
    /// Compare against the value seen at connect: any change means a blackout began.
    #[must_use]
    pub fn subscribe_privacy_active(&self) -> watch::Receiver<u64> {
        self.privacy_active_tx.subscribe()
    }

    /// Recomputes which AI provider would answer (see [`crate::ai_status`]), telling clients
    /// only if it changed. `installed` says whether a program is available.
    pub async fn refresh_ai_provider(&self, installed: impl Fn(&str) -> bool + Send) {
        let mut guard = self.inner.write().await;
        let (mode, label) = crate::ai_status::active_provider(&guard.config.ai, installed);
        if guard.ai.provider_mode == mode && guard.ai.model_label == label {
            return;
        }
        guard.ai.provider_mode = mode;
        guard.ai.model_label = label;
        let _ = self
            .delta_tx
            .send(StateDelta::AiStatusUpdated(guard.ai.clone()));
    }

    /// Returns whether Privacy Blackout Mode is currently engaged.
    pub async fn is_privacy_active(&self) -> bool {
        self.inner.read().await.privacy.active
    }

    /// Captures a complete, consistent [`StateSnapshot`].
    pub async fn snapshot(&self) -> StateSnapshot {
        let guard = self.inner.read().await;
        Self::snapshot_from(&guard)
    }

    fn snapshot_from(guard: &BrokerInner) -> StateSnapshot {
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
        {
            let mut guard = self.inner.write().await;
            let directives = guard.sleep_lock.handle_event(event);
            self.sleep_lock_tx
                .send_replace(SleepLockStatus::of(&guard.sleep_lock));
            let mut privacy_update = None;

            for &directive in &directives {
                match directive {
                    SleepLockDirective::EngageScreenLockPrivacy => {
                        let next = PrivacyState {
                            active: true,
                            trigger: Some(PrivacyTrigger::ScreenLock),
                            clipboard_masked: true,
                            session_locked: true,
                        };
                        privacy_update = Some(next);
                    }
                    SleepLockDirective::ReleaseScreenLockPrivacy => {
                        // Preserve an active UserHotkey blackout; only release ScreenLock trigger.
                        // (Checked and applied under this same guard: no check-then-act race.)
                        if guard.privacy.trigger == Some(PrivacyTrigger::ScreenLock) {
                            let next = PrivacyState {
                                active: false,
                                trigger: None,
                                clipboard_masked: true,
                                session_locked: false,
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
            if let Some(next) = privacy_update {
                self.apply_and_broadcast_privacy_locked(&mut guard, next);
            }
            drop(guard);
            directives
        }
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
    /// If parsing or validation fails, the active configuration stays, except that the AI may
    /// not act any more ([`Self::suspend_ai_actions`]), and a structured
    /// [`HealthSeverity::Warning`] event is recorded and broadcast.
    ///
    /// # Errors
    /// Returns [`ProtoError`] describing the exact syntax or semantic validation failure.
    pub async fn apply_config_toml(&self, toml_str: &str) -> Result<TrellisConfig, ProtoError> {
        match TrellisConfig::parse_and_validate(toml_str) {
            Ok(valid) => {
                let event = {
                    let mut guard = self.inner.write().await;
                    guard.config = valid.clone();
                    self.withdraw_what_is_off(&guard.config);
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
                self.suspend_ai_actions().await;
                Err(err)
            }
        }
    }

    /// Empties `[ai.actions] allow` and turns web lookups off until a valid configuration is
    /// applied. For a file that cannot be read: it may ask for less than the list in force, and nobody can tell.
    pub async fn suspend_ai_actions(&self) {
        let config = {
            let mut guard = self.inner.write().await;
            let ai = &mut guard.config.ai;
            if ai.actions.allow.is_empty() && !ai.web.is_on() {
                return;
            }
            ai.actions.allow.clear();
            ai.web = AiWebConfig::default();
            self.withdraw_what_is_off(&guard.config);
            guard.config.clone()
        };
        let _ = self
            .delta_tx
            .send(StateDelta::ConfigUpdated(Box::new(config)));
        let _ = self
            .record_health(
                "ai",
                HealthSeverity::Warning,
                "the configuration cannot be read: the AI may only look until it is valid again",
            )
            .await;
    }

    /// Evaluates an [`IpcRequest`] under the caller's [`ClientRole`] and current Privacy
    /// Blackout policy.
    pub async fn handle_request(&self, role: ClientRole, request: IpcRequest) -> IpcResponse {
        if role.blocked_in_privacy_mode() && self.is_privacy_active().await {
            return blacked_out();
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
            IpcRequest::GetSnapshot => {
                // Re-check privacy under the same read guard as the snapshot: a blackout that
                // engages after the entry check must not leak state to a blocked role.
                let guard = self.inner.read().await;
                if role.blocked_in_privacy_mode() && guard.privacy.active {
                    return blacked_out();
                }
                let snapshot = Self::snapshot_from(&guard).for_role(role);
                drop(guard);
                IpcResponse::Snapshot(Box::new(snapshot))
            }
            IpcRequest::GetConfigSchema => config_schema(),
            IpcRequest::ValidateConfigToml { toml } => {
                match TrellisConfig::parse_and_validate(&toml) {
                    Ok(_) => IpcResponse::Ok,
                    Err(err) => IpcResponse::Error {
                        code: "validation_failed".to_owned(),
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::PublishWmState(wm) => self.publish_wm_state(role, wm).await,
            IpcRequest::SetPrivacyState(privacy) => self.set_privacy(role, privacy).await,
            IpcRequest::AnswerAction { id, outcome } if role == ClientRole::Compositor => {
                self.actions.answer(id, outcome);
                IpcResponse::Ok
            }
            // The server itself takes `ServeActions` from a compositor connection.
            IpcRequest::ServeActions | IpcRequest::AnswerAction { .. } => {
                denied("only the compositor may carry out actions")
            }
            IpcRequest::ProposeCommand { question, command } => {
                IpcResponse::Action(self.propose_command(role, &question, command).await)
            }
            // The server itself takes this one: the answer comes later.
            IpcRequest::AskUser { .. } => denied("only a workshop chat may ask the user"),
            // The server itself takes these from the chat panel's connection.
            IpcRequest::ShowOffers { .. }
            | IpcRequest::EndChat
            | IpcRequest::AnswerOffer { .. } => denied("only the chat panel may confirm proposals"),
            IpcRequest::OpenDocument { question, what } => {
                IpcResponse::Action(self.open_document(role, &question, what).await)
            }
            IpcRequest::StartScene { question, scene } => {
                IpcResponse::Action(self.start_scene(role, &question, scene).await)
            }
            IpcRequest::SaveScene { question, name } => {
                IpcResponse::Action(self.save_scene(role, &question, name).await)
            }
            IpcRequest::ReportSystem {
                question,
                about,
                service,
            } => {
                let outcome = self.system_report(role, &question, about, service).await;
                IpcResponse::Action(outcome)
            }
            IpcRequest::EndProgram {
                question,
                process,
                name,
            } => IpcResponse::Action(self.end_program(role, &question, process, name).await),
            IpcRequest::WebLookup { question } => {
                IpcResponse::Action(self.web_lookup(role, &question).await)
            }
            IpcRequest::PerformAction(action) => {
                IpcResponse::Action(self.perform_action(role, action).await)
            }
            IpcRequest::UndoAction => IpcResponse::Action(self.undo_action(role).await),
            IpcRequest::PublishAudioState(audio) => self.publish_audio_state(role, audio).await,
            IpcRequest::PublishPowerState(power) => self.publish_power_state(role, power).await,
            IpcRequest::PublishVoiceState(v) => self.publish_voice_state(role, v, false).await,
            // The server itself takes this one: it ends with the connection.
            IpcRequest::PublishChatPresence(_) => denied("only the chat may say what it does"),
        }
    }

    async fn set_privacy(&self, role: ClientRole, new_privacy: PrivacyState) -> IpcResponse {
        if !role.may_control_privacy() {
            let _ = self
                .record_health(
                    "privacy",
                    HealthSeverity::Warning,
                    format!("blocked unauthorized privacy toggle attempt from `{role:?}`"),
                )
                .await;
            return denied("only the compositor may change Privacy Blackout state");
        }
        // Phase check, sleep-lock transition and privacy write all happen under ONE write
        // guard, so a PrepareForSleep landing in between can never be overwritten by a
        // stale compositor update.
        let mut guard = self.inner.write().await;
        let new_privacy = lock_notice_during_sleep(&guard, new_privacy);
        if let Err(resp) = self.reconcile_sleep_lock_locked(&mut guard, &new_privacy) {
            return resp;
        }
        self.apply_and_broadcast_privacy_locked(&mut guard, new_privacy);
        drop(guard);
        IpcResponse::Ok
    }

    async fn publish_wm_state(&self, role: ClientRole, wm: WmState) -> IpcResponse {
        if role != ClientRole::Compositor {
            return denied("only the compositor may publish authoritative WM state");
        }
        {
            let mut guard = self.inner.write().await;
            guard.wm = wm.clone();
        }
        let _ = self.delta_tx.send(StateDelta::WmUpdated(wm));
        IpcResponse::Ok
    }

    async fn may_act(&self, role: ClientRole) -> Result<(), ActionError> {
        if role.may_request_actions() {
            return Ok(());
        }
        let _ = self
            .record_health(
                "ai",
                HealthSeverity::Warning,
                format!("blocked a desktop action from `{role:?}`"),
            )
            .await;
        Err(ActionError::new(
            ActionErrorCode::PermissionDenied,
            "Only Trellis's own AI tools may act on the desktop.",
        ))
    }

    /// Checks blackout and the user's `[ai.actions]` as they are now, together. Also returns
    /// the action that would restore the volume, if `action` changes it.
    async fn check_action(
        &self,
        action: &DesktopAction,
    ) -> Result<Option<DesktopAction>, ActionError> {
        let guard = self.inner.read().await;
        if guard.privacy.active {
            return Err(ActionError::blackout());
        }
        guard.config.ai.actions.check(action)?;
        let audio = &guard.audio;
        // Without a known sink the reported volume is only a default.
        let restore_volume = (matches!(action, DesktopAction::SetVolume { .. })
            && audio.default_sink_name.is_some())
        .then(|| DesktopAction::SetVolume {
            percent: u8::try_from(audio.sink_volume_pct.min(100)).unwrap_or(100),
        });
        drop(guard);
        Ok(restore_volume)
    }

    /// Charges a request (`None` is an undo) against the rate limits.
    async fn admit(&self, action: Option<&DesktopAction>) -> Result<(), ActionError> {
        let Err(refused) = self.actions.admit(action) else {
            return Ok(());
        };
        if self.is_privacy_active().await {
            return Err(ActionError::blackout());
        }
        let result = Err(refused.error);
        if refused.first
            && let Some(action) = action
        {
            self.log_action(action, false, &result).await;
        }
        result.map(|_: ActionReport| ())
    }

    /// Checks `action` and has the compositor do it. The report includes how to undo it.
    async fn carry_out(&self, action: &DesktopAction, undo: bool) -> ActionResult {
        let restore_volume = self.check_action(action).await?;
        // The caller has the turn, so nothing can be proposed until the action is done.
        self.actions
            .confirm()
            .admit_action(matches!(action, DesktopAction::Conjure { .. }))?;
        self.check_after_web(action, undo)?;
        if let DesktopAction::Conjure { step, .. } = action {
            // Widgets are not the compositor's: the asking program goes on by itself.
            return Ok(ActionReport {
                summary: step.admitted().to_owned(),
                undo: None,
                document: None,
                scene: None,
                saving: None,
            });
        }
        let mut report = self.actions.forward(action.clone()).await?;
        report.undo = report.undo.or(restore_volume);
        if matches!(action, DesktopAction::SetVolume { .. }) {
            let guard = self.inner.read().await;
            if guard.audio.default_sink_name.is_some() && guard.audio.sink_muted {
                report
                    .summary
                    .push_str(" The output is muted, and only the user can unmute it.");
            }
        }
        Ok(report)
    }

    /// Carries out one AI action; see [`crate::actions`] for the order of checks.
    async fn perform_action(&self, role: ClientRole, action: DesktopAction) -> ActionResult {
        if let Some(what) = OpenRequest::from_action(&action) {
            // Without a question the user cannot be asked, but may have agreed before.
            return self.open_document(role, "", what).await;
        }
        if let DesktopAction::StartScene { scene } = action {
            return self.start_scene(role, "", scene).await;
        }
        if let DesktopAction::SaveScene { name } = action {
            return self.save_scene(role, "", name).await;
        }
        self.may_act(role).await?;
        self.admit(Some(&action)).await?;
        let _turn = self.actions.take_turn().await;
        let mut result = match action.check_requested() {
            Ok(()) => self.carry_out(&action, false).await,
            Err(error) => Err(error),
        };
        if let Ok(report) = &mut result
            && let Some(undo) = report.undo.take()
        {
            self.actions.push_undo(undo);
        }
        self.log_action(&action, false, &result).await;
        result
    }

    /// Puts the last reversible action back, under the same checks as any action.
    async fn undo_action(&self, role: ClientRole) -> ActionResult {
        self.may_act(role).await?;
        self.admit(None).await?;
        let _turn = self.actions.take_turn().await;
        let Some(action) = self.actions.last_undo() else {
            return Err(ActionError::new(
                ActionErrorCode::NothingToUndo,
                "There is no AI action left to undo.",
            ));
        };
        let result = self
            .carry_out(&action, true)
            .await
            .map(|report| ActionReport {
                undo: None,
                ..report
            });
        // A refusal that can pass keeps the step; anything else would fail again.
        let retry = result.as_ref().is_err_and(|e| {
            matches!(
                e.code,
                ActionErrorCode::Locked
                    | ActionErrorCode::PrivacyBlackout
                    | ActionErrorCode::NotAllowed
                    | ActionErrorCode::Unsupported
                    | ActionErrorCode::RateLimited
            )
        });
        if !retry {
            self.actions.drop_last_undo();
        }
        self.log_action(&action, true, &result).await;
        result
    }

    async fn log_action(&self, action: &DesktopAction, undo: bool, result: &ActionResult) {
        let in_blackout = result
            .as_ref()
            .is_err_and(|e| e.code == ActionErrorCode::PrivacyBlackout);
        if in_blackout {
            return;
        }
        let outputs: Vec<String> = {
            let guard = self.inner.read().await;
            guard.wm.outputs.iter().map(|o| o.name.clone()).collect()
        };
        self.actions.record(action, undo, result, &outputs);
    }

    /// Keeps the [`SleepLockMachine`] consistent with a compositor privacy update.
    ///
    /// `trellis-lock` checks the password or the finger and tells the compositor, not this
    /// machine, so after a suspend/resume it stays `Locked` and
    /// the `ScreenLock` blackout stays engaged (fail-closed). The only way out is an explicit
    /// `SetPrivacyState { active: false }` from the (role-verified) compositor, e.g. the user
    /// toggling the privacy hotkey. When that happens while `Locked`, the machine is unlocked
    /// too; otherwise it would stay `Locked` with privacy off, and the next
    /// `PrepareForSleep(true)` would *not* re-engage Privacy Blackout.
    ///
    /// Clearing privacy while a suspend is in flight (`LockingForSleep` / `Suspended`) is
    /// refused so a stale compositor update cannot lift the blackout mid-suspend.
    fn reconcile_sleep_lock_locked(
        &self,
        guard: &mut BrokerInner,
        new_privacy: &PrivacyState,
    ) -> Result<(), IpcResponse> {
        if new_privacy.active {
            return Ok(());
        }
        match guard.sleep_lock.phase() {
            SleepLockPhase::Unlocked => Ok(()),
            SleepLockPhase::LockingForSleep | SleepLockPhase::Suspended => {
                Err(IpcResponse::Error {
                    code: "sleep_lock_in_progress".to_owned(),
                    message: "cannot clear Privacy Blackout while the session is suspending"
                        .to_owned(),
                })
            }
            SleepLockPhase::Locked => {
                // Inhibitor directives are reconciled by the logind bridge via the
                // SleepLockStatus watch; privacy is applied by the caller.
                let _ = guard
                    .sleep_lock
                    .handle_event(SleepLockEvent::UnlockSucceeded);
                self.sleep_lock_tx
                    .send_replace(SleepLockStatus::of(&guard.sleep_lock));
                Ok(())
            }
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

    /// Takes the shell's word that the user is being listened to, or no longer.
    ///
    /// Checked and written under one guard, so a blackout that begins in between can never be
    /// overwritten: then the state stays [`VoiceState::BlackoutSevered`].
    ///
    /// `listening`: the same connection has said so before and not taken it back. Connections
    /// are counted, so one that ends cannot hide that another still listens.
    pub async fn publish_voice_state(
        &self,
        role: ClientRole,
        voice: VoiceState,
        listening: bool,
    ) -> IpcResponse {
        let error = |code: &str, message: &str| IpcResponse::Error {
            code: code.to_owned(),
            message: message.to_owned(),
        };
        if role != ClientRole::Shell {
            return error(
                "permission_denied",
                "only the shell may publish the voice state",
            );
        }
        if !matches!(voice, VoiceState::Listening | VoiceState::Off) {
            return error(
                "invalid_state",
                "the shell may only publish `listening` or `off`",
            );
        }
        let mut guard = self.inner.write().await;
        if guard.privacy.active {
            return error(
                "privacy_blackout",
                "no listening while Privacy Blackout is on",
            );
        }
        // A lock need not be a blackout (`privacy.blackout_on_screen_lock = false`).
        if voice == VoiceState::Listening && guard.privacy.session_locked {
            return error("session_locked", "no listening while the session is locked");
        }
        match (listening, voice == VoiceState::Listening) {
            (false, true) => guard.listeners += 1,
            (true, false) => guard.listeners = guard.listeners.saturating_sub(1),
            _ => {}
        }
        self.show_voice_state(&mut guard);
        drop(guard);
        IpcResponse::Ok
    }

    /// Broadcasts the voice state if the number of listeners changed it.
    fn show_voice_state(&self, guard: &mut BrokerInner) {
        let voice = guard.voice_state();
        if !guard.privacy.active && guard.ai.voice_state != voice {
            guard.ai.voice_state = voice;
            let _ = self
                .delta_tx
                .send(StateDelta::AiStatusUpdated(guard.ai.clone()));
        }
    }

    /// A shell connection that had published `Listening` has ended.
    pub async fn voice_publisher_gone(&self) {
        let mut guard = self.inner.write().await;
        guard.listeners = guard.listeners.saturating_sub(1);
        self.show_voice_state(&mut guard);
        drop(guard);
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

    /// Writes `new_privacy` and broadcasts it **while the caller still holds the write
    /// guard**, so state, the `privacy_active` watch and the delta stream can never disagree:
    /// two concurrent writers apply *and* broadcast in the same order. Both sends are
    /// synchronous and non-blocking, so holding the guard across them cannot deadlock.
    fn apply_and_broadcast_privacy_locked(
        &self,
        guard: &mut BrokerInner,
        new_privacy: PrivacyState,
    ) {
        guard.privacy = new_privacy.clone();
        if new_privacy.active {
            guard.ai.voice_state = VoiceState::BlackoutSevered;
        } else if guard.ai.voice_state == VoiceState::BlackoutSevered {
            // Whoever still says so then is believed: better a warning too many.
            guard.ai.voice_state = guard.voice_state();
        }
        if new_privacy.active || new_privacy.session_locked {
            guard.forget_chat();
        }
        // Notify connection loops FIRST so AI/MCP sockets sever immediately.
        if new_privacy.active {
            // `send_modify` updates in place under one lock (borrowing the value while calling
            // `send_replace` would self-deadlock) and stores it even with no subscribers.
            self.privacy_active_tx
                .send_modify(|epoch| *epoch = epoch.wrapping_add(1));
        }
        if new_privacy.active || new_privacy.session_locked {
            // Under the same guard a proposal is checked under, so none slips in behind this.
            self.actions.confirm().end_all();
        }
        let _ = self.delta_tx.send(StateDelta::PrivacyUpdated(new_privacy));
        let _ = self
            .delta_tx
            .send(StateDelta::AiStatusUpdated(guard.ai.clone()));
    }
}
