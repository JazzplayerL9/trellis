//! Renewing Claude Code's sign-in before a run that may not do it.
//!
//! The access token of a sign-in lasts some hours. Claude Code renews it in the last five
//! minutes, and with that the old refresh token is used up: if the new one could not be saved,
//! the user would be signed out everywhere. Behind a shield ([`crate::shields`]) it can save
//! nothing in its folder, so it is renewed before, by Claude Code itself, outside the shield.
//!
//! # Research (2027-01-02, Claude Code 2.1.358)
//! Seen with a made-up sign-in, a proxy that refuses everything, and `strace`:
//! - it takes `.oauth_refresh.lock` in its folder and then `~/.claude.lock`. If the folder cannot
//!   be written, it does not ask for a new token at all. If only the second cannot be made, it
//!   does, without that lock. So the whole folder is closed, not a part of it;
//! - `claude auth status` renews a sign-in with up to five minutes left, and asks no model.
//!
//! What is left: a run that is still going when its token ends gets an error. The next is fine.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// The file with the sign-in, in Claude Code's folder.
pub const FILE: &str = ".credentials.json";

/// It is renewed when it lasts no longer than this.
const SOON: Duration = Duration::from_mins(5);

/// Longest wait for it. It is not stopped then: it may just be saving the new one.
const PATIENCE: Duration = Duration::from_secs(20);

/// Claude Code, and the file with its sign-in.
#[derive(Debug, Clone)]
pub struct SignIn {
    /// The program.
    pub claude: PathBuf,
    /// The file.
    pub file: PathBuf,
}

impl SignIn {
    /// Has the sign-in renewed if it ends soon. Whether that worked shows in the run after it.
    pub fn renew_if_needed(&self) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let soon = now.saturating_add(SOON);
        if ends_at(&self.file).is_none_or(|end| end > soon) {
            return;
        }
        let started = Command::new(&self.claude)
            .args(["auth", "status"])
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match started {
            Ok(child) => child,
            Err(error) => {
                tracing::warn!(%error, "could not have Claude's sign-in renewed");
                return;
            }
        };
        let (done, wait) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = child.wait();
            let _ = done.send(());
        });
        if wait.recv_timeout(PATIENCE).is_err() {
            tracing::warn!("renewing Claude's sign-in takes long; going on without");
        }
    }
}

/// When the sign-in in `file` ends, since 1970. `None` if there is none, or one without an end.
fn ends_at(file: &Path) -> Option<Duration> {
    let all: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let end = all.get("claudeAiOauth")?.get("expiresAt")?.as_u64()?;
    Some(Duration::from_millis(end))
}
