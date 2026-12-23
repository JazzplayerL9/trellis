//! The fallback chain: ask providers in order until one answers.
//!
//! # Rules
//! * Move to the next provider only when this one is **unavailable** (its program is
//!   missing, its server refuses connections, or it reports a sign-in or quota failure)
//!   **and it has not started replying** (no text and no tool call yet). Once it has, its
//!   outcome stands, failure included, so the user never gets two answers to one question.
//! * Privacy Blackout is checked before *every* attempt, not only the first: blackout stops
//!   the whole chain, and is never a reason to fall through to the next provider (the local
//!   one included, even though it never leaves the machine).
//! * Each skip is reported with its reason, so the caller can say why an answer came from
//!   where it did.
//!
//! # Research
//! `LiteLLM`'s router (`fallbacks`) and `OpenRouter`'s provider routing both move a request to
//! another model when one errors with rate limits, auth failures or outages. Trellis adds one
//! rule of its own: no fallback once a reply has started, because the chat panel and voice
//! cannot take back words already shown or spoken. The decision is a pure function
//! ([`decide`]) so its table is tested on its own.

use crate::provider::{AiProvider, BrainEvent, Outcome, Provider, ProviderError, SessionStore};

/// What to do after one provider's attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// It answered (or failed after starting); this is the result.
    Stop,
    /// It was unavailable before saying anything; try the next one.
    FallThrough(String),
}

/// The fallback decision for one attempt. `replied` says whether it emitted any text or
/// tool call.
#[must_use]
pub fn decide(attempt: &Result<Outcome, ProviderError>, replied: bool) -> Decision {
    if replied {
        return Decision::Stop;
    }
    match attempt {
        Ok(outcome)
            if outcome.is_error && crate::provider::reads_as_unavailable(&outcome.result) =>
        {
            Decision::FallThrough(outcome.result.clone())
        }
        Err(ProviderError::Unavailable(reason)) => Decision::FallThrough(reason.clone()),
        Err(ProviderError::Failed(reason)) if crate::provider::reads_as_unavailable(reason) => {
            Decision::FallThrough(reason.clone())
        }
        Ok(_) | Err(ProviderError::Failed(_)) => Decision::Stop,
    }
}

/// Why the chain gave no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChainError {
    /// Privacy Blackout is on.
    #[error("Privacy Blackout is on; the AI is paused")]
    Blackout,
    /// Every provider was unavailable.
    #[error("no AI provider is available ({})", describe(.0))]
    NoneAvailable(Vec<(AiProvider, String)>),
    /// The provider that was answering failed.
    #[error("{provider} failed: {reason}")]
    Failed {
        /// Which one.
        provider: AiProvider,
        /// Why.
        reason: String,
    },
}

fn describe(skipped: &[(AiProvider, String)]) -> String {
    if skipped.is_empty() {
        return "none configured".to_owned();
    }
    skipped
        .iter()
        .map(|(provider, reason)| format!("{provider}: {reason}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Hooks the chain reports through.
pub trait ChainObserver {
    /// Whether Privacy Blackout is on right now.
    fn blacked_out(&mut self) -> bool;
    /// `provider` was skipped for `reason`.
    fn skipped(&mut self, provider: AiProvider, reason: &str);
    /// An event from the provider being tried.
    fn event(&mut self, event: &BrainEvent);
}

/// Asks each provider in turn (see the module rules) and returns the first real outcome.
///
/// # Errors
/// See [`ChainError`].
pub fn ask_chain(
    providers: &[&dyn Provider],
    store: &SessionStore,
    prompt: &str,
    observer: &mut dyn ChainObserver,
) -> Result<Outcome, ChainError> {
    let mut skipped = Vec::new();
    for provider in providers {
        if observer.blacked_out() {
            return Err(ChainError::Blackout);
        }
        let mut replied = false;
        let attempt = provider.ask(store, prompt, &mut |event| {
            if matches!(event, BrainEvent::Text(_) | BrainEvent::ToolUse { .. }) {
                replied = true;
            }
            observer.event(event);
        });
        match decide(&attempt, replied) {
            Decision::FallThrough(reason) => {
                observer.skipped(provider.kind(), &reason);
                skipped.push((provider.kind(), reason));
            }
            Decision::Stop => {
                return attempt.map_err(|e| ChainError::Failed {
                    provider: provider.kind(),
                    reason: e.to_string(),
                });
            }
        }
    }
    Err(ChainError::NoneAvailable(skipped))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn outcome(is_error: bool, result: &str) -> Outcome {
        Outcome {
            provider: AiProvider::Claude,
            result: result.into(),
            is_error,
            cost_usd: None,
        }
    }

    #[test]
    fn the_decision_table() {
        let unavailable = || Err(ProviderError::Unavailable("not installed".into()));
        let failed = |m: &str| Err(ProviderError::Failed(m.into()));
        let cases: [(Result<Outcome, ProviderError>, bool, Decision); 10] = [
            (Ok(outcome(false, "Hi.")), false, Decision::Stop),
            (Ok(outcome(false, "Hi.")), true, Decision::Stop),
            (
                unavailable(),
                false,
                Decision::FallThrough("not installed".into()),
            ),
            (unavailable(), true, Decision::Stop),
            (
                Ok(outcome(true, "Invalid API key · Please run /login")),
                false,
                Decision::FallThrough("Invalid API key · Please run /login".into()),
            ),
            (
                Ok(outcome(true, "Invalid API key · Please run /login")),
                true,
                Decision::Stop,
            ),
            (Ok(outcome(true, "error_max_turns")), false, Decision::Stop),
            (
                failed("agy exited without an answer: authentication required"),
                false,
                Decision::FallThrough(
                    "agy exited without an answer: authentication required".into(),
                ),
            ),
            (
                failed("agy exited without an answer: segfault"),
                false,
                Decision::Stop,
            ),
            (failed("quota"), true, Decision::Stop),
        ];
        for (attempt, replied, want) in cases {
            assert_eq!(
                decide(&attempt, replied),
                want,
                "{attempt:?} replied={replied}"
            );
        }
    }

    /// A scripted provider: emits `events`, then returns `result`, counting calls.
    struct Fake {
        kind: AiProvider,
        events: Vec<BrainEvent>,
        result: Result<Outcome, ProviderError>,
        calls: RefCell<u32>,
    }

    impl Provider for Fake {
        fn kind(&self) -> AiProvider {
            self.kind
        }
        fn ask(
            &self,
            _: &SessionStore,
            _: &str,
            on_event: &mut dyn FnMut(&BrainEvent),
        ) -> Result<Outcome, ProviderError> {
            *self.calls.borrow_mut() += 1;
            for event in &self.events {
                on_event(event);
            }
            self.result.clone()
        }
    }

    #[derive(Default)]
    struct Log {
        blackout_after: Option<u32>,
        checks: u32,
        skipped: Vec<(AiProvider, String)>,
        events: Vec<BrainEvent>,
    }

    impl ChainObserver for Log {
        fn blacked_out(&mut self) -> bool {
            self.checks += 1;
            self.blackout_after.is_some_and(|n| self.checks > n)
        }
        fn skipped(&mut self, provider: AiProvider, reason: &str) {
            self.skipped.push((provider, reason.to_owned()));
        }
        fn event(&mut self, event: &BrainEvent) {
            self.events.push(event.clone());
        }
    }

    fn fake(
        kind: AiProvider,
        events: Vec<BrainEvent>,
        result: Result<Outcome, ProviderError>,
    ) -> Fake {
        Fake {
            kind,
            events,
            result,
            calls: RefCell::new(0),
        }
    }

    fn answer(kind: AiProvider) -> Outcome {
        Outcome {
            provider: kind,
            result: "Hi.".into(),
            is_error: false,
            cost_usd: None,
        }
    }

    #[test]
    fn the_chain_falls_through_only_unavailable_silent_providers() {
        let store = SessionStore::new(std::env::temp_dir().join("trellis-ai-chain-unused"));
        let claude = fake(
            AiProvider::Claude,
            Vec::new(),
            Err(ProviderError::Unavailable("not installed".into())),
        );
        let gemini = fake(
            AiProvider::Gemini,
            vec![BrainEvent::Text("Half an".into())],
            Err(ProviderError::Unavailable("quota".into())),
        );
        let local = fake(AiProvider::Local, Vec::new(), Ok(answer(AiProvider::Local)));
        let mut log = Log::default();
        let result = ask_chain(&[&claude, &gemini, &local], &store, "q", &mut log);
        assert_eq!(
            result,
            Err(ChainError::Failed {
                provider: AiProvider::Gemini,
                reason: "quota".into()
            }),
            "gemini had started replying, so it is not retried elsewhere"
        );
        assert_eq!(*local.calls.borrow(), 0);
        assert_eq!(
            log.skipped,
            [(AiProvider::Claude, "not installed".to_owned())]
        );

        let mut log = Log::default();
        let result = ask_chain(&[&claude, &local], &store, "q", &mut log);
        assert_eq!(result, Ok(answer(AiProvider::Local)));
        assert_eq!(*local.calls.borrow(), 1);

        let mut log = Log::default();
        assert_eq!(
            ask_chain(&[&claude], &store, "q", &mut log),
            Err(ChainError::NoneAvailable(vec![(
                AiProvider::Claude,
                "not installed".into()
            )]))
        );
        assert_eq!(
            ask_chain(&[], &store, "q", &mut log).map_err(|e| e.to_string()),
            Err("no AI provider is available (none configured)".to_owned())
        );
    }

    #[test]
    fn a_tool_call_counts_as_having_started() {
        let store = SessionStore::new(std::env::temp_dir().join("trellis-ai-chain-unused"));
        let looked = fake(
            AiProvider::Local,
            vec![BrainEvent::ToolUse {
                name: "desktop_state".into(),
                input: serde_json::json!({}),
            }],
            Err(ProviderError::Unavailable("HTTP 503".into())),
        );
        let claude = fake(
            AiProvider::Claude,
            Vec::new(),
            Ok(answer(AiProvider::Claude)),
        );
        let mut log = Log::default();
        assert!(matches!(
            ask_chain(&[&looked, &claude], &store, "q", &mut log),
            Err(ChainError::Failed {
                provider: AiProvider::Local,
                ..
            })
        ));
        assert_eq!(*claude.calls.borrow(), 0);
    }

    #[test]
    fn blackout_stops_the_chain_before_any_provider_including_local() {
        let store = SessionStore::new(std::env::temp_dir().join("trellis-ai-chain-unused"));
        let claude = fake(
            AiProvider::Claude,
            Vec::new(),
            Err(ProviderError::Unavailable("not installed".into())),
        );
        let local = fake(AiProvider::Local, Vec::new(), Ok(answer(AiProvider::Local)));
        let mut log = Log {
            blackout_after: Some(0),
            ..Log::default()
        };
        assert_eq!(
            ask_chain(&[&local], &store, "q", &mut log),
            Err(ChainError::Blackout)
        );
        assert_eq!(*local.calls.borrow(), 0);

        // Blackout that starts while the first provider is being skipped stops the rest.
        let mut log = Log {
            blackout_after: Some(1),
            ..Log::default()
        };
        assert_eq!(
            ask_chain(&[&claude, &local], &store, "q", &mut log),
            Err(ChainError::Blackout)
        );
        assert_eq!(*claude.calls.borrow(), 1);
        assert_eq!(*local.calls.borrow(), 0);
    }
}
