//! The lock screen of the recording: the real one, with a made-up check of the password.
//!
//! The real check would ask PAM about the person who records, and count wrong passwords.

use std::sync::Arc;
use std::time::Duration;

use trellis_shell::lock_screen::{
    SessionLockOptions, load_user_config_or_default, run_session_locker,
};
use trellis_shell::pam::Authenticator;
use trellis_shell::text::TextRenderer;
use trellis_shell::theme::LiveTheme;

use crate::AnyError;

/// What opens it.
pub const PASSWORD: &str = "three lakes";

/// Knows one password.
struct MadeUp;

impl Authenticator for MadeUp {
    fn authenticate(&self, _username: &str, password: &str) -> Result<(), String> {
        std::thread::sleep(Duration::from_millis(500));
        if password == PASSWORD {
            Ok(())
        } else {
            Err("Wrong password".to_owned())
        }
    }
}

/// Locks the recorded desktop until the password is typed.
///
/// # Errors
/// If the compositor does not allow it.
pub fn lock() -> Result<(), AnyError> {
    let theme = load_user_config_or_default().theme;
    let text = TextRenderer::system(&theme.font_family);
    run_session_locker(SessionLockOptions {
        wayland_socket: None,
        username: "you".to_owned(),
        theme: LiveTheme::new(theme),
        text,
        font_loader: None,
        authenticator: Arc::new(MadeUp),
        enable_fprintd: false,
        fingerprint_finger: None,
        ready_tx: None,
        status_tx: None,
    })?;
    Ok(())
}
