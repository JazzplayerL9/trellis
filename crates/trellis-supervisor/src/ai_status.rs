//! Works out what the bar's AI label should say.
//!
//! `trellis-ai ask` tries the configured providers in order and skips those that are not
//! installed, so the first installed one is the provider that normally answers; the label
//! names it. This is a cheap local check (is the program on `$PATH`), run at startup and after
//! a config change. It makes no request, so it cannot tell that a provider is signed out or
//! out of quota, or that the local model's server is not running.
//!
//! Prior art: desktop status areas (GNOME's and KDE's network and account indicators) show
//! the active backend by name rather than a transport category; `$PATH` lookup follows
//! POSIX `command -v`.

use tokio::sync::broadcast::error::RecvError;
use trellis_proto::config::{AiConfig, AiProvider};
use trellis_proto::{AiProviderMode, StateDelta};

use crate::broker::SupervisorBroker;

/// Label used when no configured provider is installed.
pub const NO_PROVIDER: &str = "unconfigured";

/// The program a provider needs, or `None` for the local one (it is a server, not a program).
const fn program(provider: AiProvider) -> Option<&'static str> {
    match provider {
        AiProvider::Claude => Some("claude"),
        AiProvider::Gemini => Some("agy"),
        AiProvider::Local => None,
    }
}

/// The mode and label of the first provider in `config` that `installed` says can be tried.
#[must_use]
pub fn active_provider(
    config: &AiConfig,
    installed: impl Fn(&str) -> bool,
) -> (AiProviderMode, String) {
    config
        .providers
        .iter()
        .find(|provider| program(**provider).is_none_or(&installed))
        .map_or_else(
            || (AiProviderMode::Offline, NO_PROVIDER.to_owned()),
            |provider| {
                let mode = match provider {
                    AiProvider::Local => AiProviderMode::Local,
                    AiProvider::Claude | AiProvider::Gemini => AiProviderMode::Cloud,
                };
                (mode, provider.as_str().to_owned())
            },
        )
}

/// Keeps the broker's AI status current: once now, then after every config change.
#[must_use]
pub fn spawn_ai_status(broker: SupervisorBroker) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // Subscribe before the first read, so a change in between is not missed.
        let mut deltas = broker.subscribe_deltas();
        loop {
            broker
                .refresh_ai_provider(trellis_proto::programs::is_installed)
                .await;
            loop {
                match deltas.recv().await {
                    // After missed messages the config may have changed: look again.
                    Ok(StateDelta::ConfigUpdated(_)) | Err(RecvError::Lagged(_)) => break,
                    Ok(_) => {}
                    Err(RecvError::Closed) => return,
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(providers: &[AiProvider]) -> AiConfig {
        AiConfig {
            providers: providers.to_vec(),
            ..AiConfig::default()
        }
    }

    #[test]
    fn the_first_installed_provider_is_named() {
        let named = |mode, label: &str| (mode, label.to_owned());
        let all = chain(&AiProvider::ALL);
        assert_eq!(
            active_provider(&all, |_| true),
            named(AiProviderMode::Cloud, "claude")
        );
        assert_eq!(
            active_provider(&all, |program| program == "agy"),
            named(AiProviderMode::Cloud, "gemini")
        );
        assert_eq!(
            active_provider(&all, |_| false),
            named(AiProviderMode::Local, "local")
        );
        assert_eq!(
            active_provider(&chain(&[AiProvider::Gemini, AiProvider::Claude]), |_| true),
            named(AiProviderMode::Cloud, "gemini")
        );
        assert_eq!(
            active_provider(&chain(&[AiProvider::Claude]), |_| false),
            named(AiProviderMode::Offline, NO_PROVIDER)
        );
    }

    #[tokio::test]
    async fn the_status_reaches_clients_once_and_keeps_the_voice_state() {
        let broker = SupervisorBroker::new(trellis_proto::TrellisConfig::default());
        let before = broker.snapshot().await.ai;
        assert_eq!(before.provider_mode, AiProviderMode::Offline);
        let mut deltas = broker.subscribe_deltas();
        broker.refresh_ai_provider(|_| true).await;
        // Unchanged: no second message.
        broker.refresh_ai_provider(|_| true).await;
        let ai = broker.snapshot().await.ai;
        assert_eq!(ai.provider_mode, AiProviderMode::Cloud);
        assert_eq!(ai.model_label, "claude");
        assert_eq!(ai.voice_state, before.voice_state);
        assert!(matches!(deltas.try_recv(), Ok(StateDelta::AiStatusUpdated(sent)) if sent == ai));
        assert!(deltas.try_recv().is_err());
    }
}
