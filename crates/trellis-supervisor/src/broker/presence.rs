//! What the AI chat does while its window is closed ([`trellis_proto::chat_presence`]).
//!
//! It belongs to the connection that said it last and goes with it. The lock and Privacy
//! Blackout take it back, and nothing new is taken until they are over.

use std::sync::atomic::{AtomicU64, Ordering};

use trellis_proto::chat_presence::ChatPresence;
use trellis_proto::{ClientRole, IpcResponse, StateDelta};

use super::{BrokerInner, SupervisorBroker};

/// Names a connection that publishes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner(u64);

impl Owner {
    /// A name no other connection has.
    #[must_use]
    pub fn unique() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl BrokerInner {
    /// The desktop is locked or blacked out: takes back what was said. The caller tells clients.
    pub(super) fn forget_chat(&mut self) {
        self.ai.chat = ChatPresence::default();
        self.chat_owner = None;
    }
}

impl SupervisorBroker {
    /// Takes what the chat on connection `owner` does, from the shell only.
    pub async fn publish_chat_presence(
        &self,
        role: ClientRole,
        chat: ChatPresence,
        owner: Owner,
    ) -> IpcResponse {
        let error = |code: &str, message: &str| IpcResponse::Error {
            code: code.to_owned(),
            message: message.to_owned(),
        };
        if role != ClientRole::Shell {
            return error(
                "permission_denied",
                "only the shell may say what the chat does",
            );
        }
        let mut guard = self.inner.write().await;
        if guard.privacy.active {
            return error(
                "privacy_blackout",
                "the chat is silent during Privacy Blackout",
            );
        }
        if guard.privacy.session_locked {
            return error(
                "session_locked",
                "the chat is silent while the session is locked",
            );
        }
        guard.chat_owner = Some(owner);
        self.show_chat(&mut guard, chat.normalized());
        drop(guard);
        IpcResponse::Ok
    }

    /// Connection `owner` has ended.
    pub async fn chat_publisher_gone(&self, owner: Owner) {
        let mut guard = self.inner.write().await;
        if guard.chat_owner == Some(owner) {
            guard.chat_owner = None;
            self.show_chat(&mut guard, ChatPresence::default());
        }
        drop(guard);
    }

    fn show_chat(&self, guard: &mut BrokerInner, chat: ChatPresence) {
        if guard.ai.chat != chat {
            guard.ai.chat = chat;
            let _ = self
                .delta_tx
                .send(StateDelta::AiStatusUpdated(guard.ai.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trellis_proto::{IpcRequest, PrivacyState, TrellisConfig};

    fn said() -> ChatPresence {
        ChatPresence {
            unseen: true,
            caption: Some("what I\nsaid".to_owned()),
            ..ChatPresence::default()
        }
    }

    async fn chat(broker: &SupervisorBroker, role: ClientRole) -> Option<ChatPresence> {
        match broker.handle_request(role, IpcRequest::GetSnapshot).await {
            IpcResponse::Snapshot(snapshot) => Some(snapshot.ai.chat),
            _ => None,
        }
    }

    #[tokio::test]
    async fn the_words_reach_the_shell_alone_and_go_with_the_connection() {
        let broker = SupervisorBroker::new(TrellisConfig::default());
        let (one, two) = (Owner::unique(), Owner::unique());
        for role in [ClientRole::AiAgent, ClientRole::Cli, ClientRole::Compositor] {
            let answer = broker.publish_chat_presence(role, said(), one).await;
            assert!(matches!(answer, IpcResponse::Error { .. }), "{role:?}");
        }
        let shell = ClientRole::Shell;
        let ok = broker.publish_chat_presence(shell, said(), one).await;
        assert_eq!(ok, IpcResponse::Ok);
        let seen = chat(&broker, shell).await.unwrap_or_default();
        assert_eq!(seen.caption.as_deref(), Some("what I said"));
        for role in [
            ClientRole::AiActions,
            ClientRole::ExternalMcp,
            ClientRole::Cli,
        ] {
            let seen = chat(&broker, role).await.unwrap_or_default();
            assert!(seen.unseen && seen.caption.is_none(), "{role:?}");
        }
        // Only the newest one's end counts.
        broker.publish_chat_presence(shell, said(), two).await;
        broker.chat_publisher_gone(one).await;
        assert!(chat(&broker, shell).await.is_some_and(|c| c.unseen));
        broker.chat_publisher_gone(two).await;
        assert_eq!(chat(&broker, shell).await, Some(ChatPresence::default()));
    }

    #[tokio::test]
    async fn the_lock_and_blackout_take_it_back_and_nothing_new() {
        for (active, session_locked) in [(true, false), (false, true)] {
            let broker = SupervisorBroker::new(TrellisConfig::default());
            let (shell, owner) = (ClientRole::Shell, Owner::unique());
            broker.publish_chat_presence(shell, said(), owner).await;
            let privacy = PrivacyState {
                active,
                session_locked,
                ..PrivacyState::default()
            };
            let set = IpcRequest::SetPrivacyState(privacy);
            let done = broker.handle_request(ClientRole::Compositor, set).await;
            assert_eq!(done, IpcResponse::Ok);
            assert_eq!(chat(&broker, shell).await, Some(ChatPresence::default()));
            let answer = broker.publish_chat_presence(shell, said(), owner).await;
            assert!(matches!(answer, IpcResponse::Error { .. }));
            assert_eq!(chat(&broker, shell).await, Some(ChatPresence::default()));
        }
    }
}
