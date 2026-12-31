//! When a conversation with the AI ends by itself, and which earlier one can still be continued.
//!
//! After `[ai] idle_minutes` without a question or an answer the next question starts a new
//! conversation, unless the user says that it belongs to the old one. `trellis-ai` keeps the
//! conversations and moves them; the chat panel reads the same folder
//! (`$XDG_STATE_HOME/trellis/ai/`) to say beforehand what the next question will do.
//!
//! | in the folder | what |
//! | :-- | :-- |
//! | [`CONVERSATION_FILES`] | the conversation under way, one file for each provider |
//! | [`LABELS_FILE`] | what it has read |
//! | [`LAST_USED_FILE`] | when something was last asked or answered in it, in seconds since 1970, and in a second line a number that tells it from others |
//! | [`PREVIOUS_DIR`] | the same files of the one conversation before it |
//! | [`LOCK_FILE`] | locked (shared) while a question is answered, and alone to move or delete |
//!
//! # Time
//! The wall clock counts, because it goes on during sleep and across logins. If it was set back,
//! the conversation ends as if that much time had passed ([`since`]), but is not deleted for it
//! ([`can_go_back`]). A clock that was set *forward* by more than [`KEPT_FOR`] does delete it:
//! that looks the same as the time having passed.
//!
//! # How long an old one is kept
//! One conversation is kept besides the current one, for [`KEPT_FOR`] after it ended. After
//! that Trellis deletes its files ([`forget_old`]) the next time the panel or `trellis-ai`
//! looks. The providers' own programs keep copies by their own rules.
//!
//! # Research
//! - **Home Assistant** (`helpers/chat_session.py`, Apache-2.0, behaviour only): a conversation
//!   that was idle for five minutes is over, and one that is in use never is. It drops the old
//!   one without a word; here the user is told first, and can go back.
//! - **Claude Code** (`--continue`, documented behaviour): going on with the last conversation
//!   is one short option.

use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Each provider's conversation: Claude's, Gemini's and the local model's.
pub const CONVERSATION_FILES: [&str; 3] =
    ["session", "gemini-chat-session", "local-conversation.json"];

/// The labels of what the conversation has read.
pub const LABELS_FILE: &str = "conversation-labels";

/// When the conversation was last used.
pub const LAST_USED_FILE: &str = "last-used";

/// The folder of the conversation before the current one.
pub const PREVIOUS_DIR: &str = "previous";

/// Locked while a conversation is in use.
pub const LOCK_FILE: &str = "in-use";

/// How long a conversation can be continued after it ended.
pub const KEPT_FOR: Duration = Duration::from_hours(24);

/// Longest [`LAST_USED_FILE`] that is read, in bytes.
const MAX_STAMP_BYTES: usize = 64;

/// How long ago `then` was. A clock that was set back counts by how far.
#[must_use]
pub fn since(then: SystemTime, now: SystemTime) -> Duration {
    now.duration_since(then).unwrap_or_else(|e| e.duration())
}

/// `[ai] idle_minutes` as a limit; `None` for 0, which means never.
#[must_use]
pub fn limit(minutes: u16) -> Option<Duration> {
    (minutes > 0).then(|| Duration::from_mins(u64::from(minutes)))
}

/// Whether a conversation that was idle for `idle` has ended.
#[must_use]
pub fn has_ended(idle: Duration, limit: Option<Duration>) -> bool {
    limit.is_some_and(|limit| idle >= limit)
}

/// Whether a conversation last used at `last` may still be continued.
#[must_use]
pub fn can_go_back(last: SystemTime, limit: Option<Duration>, now: SystemTime) -> bool {
    let idle = now.duration_since(last).unwrap_or_default();
    idle < KEPT_FOR.saturating_add(limit.unwrap_or_default())
}

/// The conversations kept in a folder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Kept {
    /// When the one under way was last used, if there is one.
    pub current: Option<SystemTime>,
    /// When the one before it was, if there is one.
    pub previous: Option<SystemTime>,
    /// Tells the one under way from others; `None` for one from before there were numbers.
    pub current_id: Option<u64>,
    /// The same for the one before it.
    pub previous_id: Option<u64>,
}

impl Kept {
    /// Reads the folder `dir`.
    #[must_use]
    pub fn read(dir: &Path) -> Self {
        let previous = dir.join(PREVIOUS_DIR);
        Self {
            current: last_used(dir),
            previous: last_used(&previous),
            current_id: id(dir),
            previous_id: id(&previous),
        }
    }
}

/// When the conversation in `dir` was last used, if there is one. Without a readable note of it
/// (from before there was one) the newest of its files tells.
#[must_use]
pub fn last_used(dir: &Path) -> Option<SystemTime> {
    let changed = CONVERSATION_FILES
        .iter()
        .filter_map(|name| std::fs::metadata(dir.join(name)).ok())
        .map(|file| file.modified().unwrap_or(UNIX_EPOCH))
        .max()?;
    let noted = number(dir, 0).and_then(|secs| UNIX_EPOCH.checked_add(Duration::from_secs(secs)));
    Some(noted.unwrap_or(changed))
}

/// The number of the conversation in `dir`, if it has one.
#[must_use]
pub fn id(dir: &Path) -> Option<u64> {
    number(dir, 1)
}

/// Line `at` of the note in `dir`.
fn number(dir: &Path, at: usize) -> Option<u64> {
    let text = std::fs::read_to_string(dir.join(LAST_USED_FILE)).ok()?;
    if text.len() > MAX_STAMP_BYTES {
        return None;
    }
    text.lines().nth(at)?.trim().parse().ok()
}

/// What [`LAST_USED_FILE`] holds for conversation `id`, used at `now`.
#[must_use]
pub fn stamp(now: SystemTime, id: u64) -> String {
    let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    format!("{secs}\n{id}\n")
}

/// Opens the lock file of `dir`, for the user alone.
///
/// # Errors
/// The I/O error if it cannot be made, for example because there is no such folder.
pub fn open_lock(dir: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join(LOCK_FILE))
}

/// Deletes the conversation in `dir` with its labels; [`PREVIOUS_DIR`] stays.
///
/// # Errors
/// The first I/O error from a file that is there but cannot be removed.
pub fn forget(dir: &Path) -> io::Result<()> {
    // The labels last: a conversation without them counts as having read everything.
    for name in CONVERSATION_FILES
        .iter()
        .chain([&LAST_USED_FILE, &LABELS_FILE])
    {
        match std::fs::remove_file(dir.join(name)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// Deletes the conversations in `dir` that are too old to go back to. Does nothing while a
/// question is being answered. With `limit` `None` the one under way never ends and stays.
///
/// # Errors
/// The I/O error if something cannot be locked or removed.
pub fn forget_old(dir: &Path, limit: Option<Duration>, now: SystemTime) -> io::Result<()> {
    if !any_old(&Kept::read(dir), limit, now) {
        return Ok(());
    }
    let lock = open_lock(dir)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    forget_old_alone(dir, limit, now)
}

fn is_old(last: Option<SystemTime>, limit: Option<Duration>, now: SystemTime) -> bool {
    last.is_some_and(|last| !can_go_back(last, limit, now))
}

fn any_old(kept: &Kept, limit: Option<Duration>, now: SystemTime) -> bool {
    is_old(kept.previous, limit, now) || (limit.is_some() && is_old(kept.current, limit, now))
}

/// [`forget_old`] for who has the lock alone, so that nobody else moves the files.
///
/// # Errors
/// The I/O error if something cannot be removed.
pub fn forget_old_alone(dir: &Path, limit: Option<Duration>, now: SystemTime) -> io::Result<()> {
    let old = |last| is_old(last, limit, now);
    let kept = Kept::read(dir);
    if old(kept.previous) {
        forget(&dir.join(PREVIOUS_DIR))?;
    }
    if limit.is_some() && old(kept.current) {
        forget(dir)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const HOUR: Duration = Duration::from_hours(1);
    const HALF: Option<Duration> = Some(Duration::from_mins(30));

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> io::Result<Self> {
            let dir =
                std::env::temp_dir().join(format!("trellis-conv-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join(PREVIOUS_DIR))?;
            Ok(Self(dir))
        }

        /// A conversation in `sub`, last used at `last`.
        fn put(&self, sub: &str, last: SystemTime) -> io::Result<()> {
            let dir = self.0.join(sub);
            std::fs::write(dir.join("session"), "a-1\n")?;
            std::fs::write(dir.join(LABELS_FILE), "private\n")?;
            let secs = since(UNIX_EPOCH, last).as_secs();
            std::fs::write(dir.join(LAST_USED_FILE), format!("{secs}\n"))
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_conversation_ends_after_the_limit_and_zero_is_never() {
        assert_eq!(limit(0), None);
        assert_eq!(limit(30), HALF);
        assert!(!has_ended(Duration::from_secs(1_799), HALF));
        assert!(has_ended(Duration::from_mins(30), HALF));
        assert!(!has_ended(HOUR * 1_000, None));
        let now = UNIX_EPOCH + HOUR * 1_000;
        assert_eq!(since(now - HOUR, now), HOUR);
        assert_eq!(since(now + HOUR, now), HOUR, "the clock was set back");
        assert!(can_go_back(now - HOUR * 24, HALF, now));
        assert!(!can_go_back(now - HOUR * 24, None, now));
        assert!(!can_go_back(now - HOUR * 25, HALF, now));
        assert!(can_go_back(now + HOUR * 900, HALF, now), "a wrong clock");
    }

    #[test]
    fn the_note_counts_and_without_one_the_newest_file() -> io::Result<()> {
        let temp = Temp::new("note")?;
        assert_eq!(Kept::read(&temp.0), Kept::default());
        std::fs::write(temp.0.join(LAST_USED_FILE), "5\n")?;
        assert_eq!(last_used(&temp.0), None, "no conversation");
        std::fs::write(temp.0.join("session"), "a-1\n")?;
        let five = Some(UNIX_EPOCH + Duration::from_secs(5));
        assert_eq!(last_used(&temp.0), five);
        assert_eq!(id(&temp.0), None, "from before there were numbers");
        let at = UNIX_EPOCH + Duration::from_secs(5);
        std::fs::write(temp.0.join(LAST_USED_FILE), stamp(at, 7))?;
        let kept = Kept::read(&temp.0);
        assert_eq!((kept.current, kept.current_id), (five, Some(7)));
        assert_eq!((kept.previous, kept.previous_id), (None, None));
        for bad in [
            "",
            "soon",
            "-5",
            &"9".repeat(70),
            &format!("{}\n1", "9".repeat(30)),
        ] {
            std::fs::write(temp.0.join(LAST_USED_FILE), bad)?;
            let last = last_used(&temp.0).ok_or(io::ErrorKind::NotFound)?;
            assert!(since(last, SystemTime::now()) < HOUR, "{bad:?}");
        }
        Ok(())
    }

    #[test]
    fn only_what_is_too_old_is_deleted_and_never_in_use() -> io::Result<()> {
        let temp = Temp::new("old")?;
        let now = SystemTime::now();
        let there = || {
            let kept = Kept::read(&temp.0);
            (kept.current.is_some(), kept.previous.is_some())
        };
        temp.put("", now - HOUR * 26)?;
        temp.put(PREVIOUS_DIR, now - HOUR * 23)?;
        forget_old(&temp.0, None, now)?;
        assert_eq!(there(), (true, true), "0 minutes: it never ended");
        temp.put(PREVIOUS_DIR, now - HOUR * 25)?;
        forget_old(&temp.0, None, now)?;
        assert_eq!(there(), (true, false));
        temp.put(PREVIOUS_DIR, now - HOUR * 23)?;
        let used = open_lock(&temp.0)?;
        used.lock_shared()?;
        forget_old(&temp.0, HALF, now)?;
        assert_eq!(there(), (true, true), "a question is being answered");
        drop(used);
        forget_old(&temp.0, HALF, now)?;
        assert_eq!(there(), (false, true));
        assert!(!temp.0.join(LABELS_FILE).exists());
        forget_old(&temp.0, HALF, now + HOUR * 2)?;
        assert_eq!(there(), (false, false));
        assert!(!temp.0.join(PREVIOUS_DIR).join(LABELS_FILE).exists());
        Ok(())
    }
}
