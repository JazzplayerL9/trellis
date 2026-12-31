//! Which conversation a question belongs to: the current one, a new one, or the one before.
//!
//! See [`trellis_proto::ai_conversation`] for when a conversation ends and what is in the
//! folder. This side moves the files. Everything of a conversation moves together, the labels of
//! what it has read last: whatever is interrupted halfway, a conversation is found with its own
//! labels or with none, and none counts as having read everything
//! ([`crate::memory::labels::AskLedger`]). What a cut-off exchange left in between is deleted by
//! the next question.
//!
//! Files are moved only while no question is being answered, so an answer under way never ends
//! up in another conversation. Nothing of a conversation that was put away is read for a
//! question, let alone sent.

use std::cell::Cell;
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_proto::ai_conversation::{
    CONVERSATION_FILES, Kept, LABELS_FILE, LAST_USED_FILE, PREVIOUS_DIR, can_go_back, forget,
    forget_old_alone, has_ended, id, last_used, open_lock, since, stamp,
};

use crate::chain::ChainObserver;
use crate::provider::{AiProvider, BrainEvent};
use crate::run::write_private;

/// Where the current conversation waits while the previous one takes its place.
const SWAP_DIR: &str = "swapping";

/// How often at most the time of an answer under way is noted.
const NOTE_EVERY: Duration = Duration::from_secs(5);

/// How long a question waits for another one to be out of the way: one that was just stopped
/// may still be ending.
const STEP_ASIDE: Duration = Duration::from_secs(2);

/// What the caller asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// The current one, or a new one if it has ended.
    Auto,
    /// The current one, however long ago it was used.
    Continue,
    /// A new one; the current one can be continued for a while.
    Fresh,
    /// The one before; the current one takes its place.
    Previous,
    /// A new one, and all others are forgotten.
    New,
}

/// Why the question cannot be asked in that conversation.
#[derive(Debug, thiserror::Error)]
pub enum BeginError {
    /// Another `trellis-ai ask` is running.
    #[error("another question is still being answered; ask again when it is done")]
    Busy,
    /// [`Which::Previous`] without one.
    #[error("there is no earlier conversation to go back to")]
    NoPrevious,
    /// The files.
    #[error("the remembered conversations: {0}")]
    Io(#[from] io::Error),
}

/// The conversation in use, for one question.
#[derive(Debug)]
pub struct InUse {
    dir: PathBuf,
    id: u64,
    noted: Cell<Instant>,
    /// Whether the last conversation had ended and can be gone back to.
    pub put_away: bool,
    /// Held until the question is answered.
    _lock: File,
}

/// Forgets every conversation in `dir`, the one before included. Waits a moment for a question
/// that is ending.
///
/// # Errors
/// [`BeginError::Busy`], with nothing forgotten, if one goes on: it would save its session where
/// the next conversation is. Otherwise the first I/O error from a file that is there but cannot
/// be removed.
pub fn forget_all(dir: &Path) -> Result<(), BeginError> {
    private_dir(dir)?;
    let lock = open_lock(dir)?;
    if !lock_alone(&lock, STEP_ASIDE)? {
        return Err(BeginError::Busy);
    }
    Ok(remove_all(dir)?)
}

/// [`forget_all`] for who has the lock alone.
fn remove_all(dir: &Path) -> io::Result<()> {
    forget(dir)?;
    forget(&dir.join(PREVIOUS_DIR))?;
    forget(&dir.join(SWAP_DIR))
}

/// Notes that conversation `id` in `dir` is used now.
fn note(dir: &Path, now: SystemTime, id: u64) -> io::Result<()> {
    write_private(&dir.join(LAST_USED_FILE), stamp(now, id).as_bytes())
}

/// A number for a new conversation: when it began, in nanoseconds.
fn new_id() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    u64::try_from(since.unwrap_or_default().as_nanos()).unwrap_or(u64::MAX)
}

/// Makes `dir`, for the user alone.
fn private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Moves the conversation in `from` to `to`, where there must be none.
fn move_to(from: &Path, to: &Path) -> io::Result<()> {
    private_dir(to)?;
    for name in CONVERSATION_FILES
        .iter()
        .chain([&LAST_USED_FILE, &LABELS_FILE])
    {
        match std::fs::rename(from.join(name), to.join(name)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// Puts the current conversation where the previous one was, which is forgotten.
fn put_away(dir: &Path) -> io::Result<()> {
    let previous = dir.join(PREVIOUS_DIR);
    forget(&previous)?;
    move_to(dir, &previous)
}

/// Exchanges the current conversation and the previous one.
fn swap(dir: &Path) -> io::Result<()> {
    let (previous, aside) = (dir.join(PREVIOUS_DIR), dir.join(SWAP_DIR));
    let has_current = last_used(dir).is_some();
    move_to(dir, &aside)?;
    move_to(&previous, dir)?;
    if has_current {
        move_to(&aside, &previous)?;
    }
    forget(&aside)
}

/// Whether `lock` could be had alone within `patience`.
fn lock_alone(lock: &File, patience: Duration) -> io::Result<bool> {
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(true),
            Err(TryLockError::WouldBlock) if start.elapsed() >= patience => return Ok(false),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Finds the conversation for a question in `dir`, moving the files as `which` says, and keeps
/// it in use until the result is dropped. `limit` is after how long one ends.
///
/// # Errors
/// [`BeginError`]; nothing was moved then, except by an I/O error.
pub fn begin(
    dir: &Path,
    which: Which,
    limit: Option<Duration>,
    now: SystemTime,
) -> Result<InUse, BeginError> {
    private_dir(dir)?;
    let lock = open_lock(dir)?;
    let ended = |kept: &Kept| {
        let last = kept.current;
        last.is_some_and(|last| has_ended(since(last, now), limit))
    };
    let moves = match which {
        Which::Auto => ended(&Kept::read(dir)),
        // What is still running would count as part of it, or save its session over it: the
        // supervisor tells by the number what the conversation has read.
        Which::Fresh | Which::Previous | Which::New => true,
        Which::Continue => false,
    };
    let patience = if moves { STEP_ASIDE } else { Duration::ZERO };
    let alone = lock_alone(&lock, patience)?;
    if alone {
        // Left by a run that was cut off while it moved them.
        forget(&dir.join(SWAP_DIR))?;
        // Best effort: what is too old is not used below either.
        if which != Which::Continue
            && let Err(error) = forget_old_alone(dir, limit, now)
        {
            tracing::warn!(%error, "cannot delete an old conversation");
        }
    }
    // Only now does nobody else move them.
    let kept = Kept::read(dir);
    let which = match which {
        // In use is not idle.
        Which::Auto if alone && ended(&kept) => Which::Fresh,
        Which::Auto => Which::Continue,
        which => which,
    };
    let mut kept_old = false;
    match which {
        Which::Continue | Which::Auto => {}
        Which::New | Which::Fresh | Which::Previous if !alone => return Err(BeginError::Busy),
        Which::New => remove_all(dir)?,
        Which::Fresh => {
            // Without one there is nothing to put in the place of the previous one.
            if kept.current.is_some() {
                put_away(dir)?;
                kept_old = true;
            }
            // Labels without a conversation would be the next one's.
            forget(dir)?;
        }
        Which::Previous => {
            if !kept
                .previous
                .is_some_and(|last| can_go_back(last, limit, now))
            {
                return Err(BeginError::NoPrevious);
            }
            swap(dir)?;
        }
    }
    // A note without a conversation is from a question nobody answered.
    let id = last_used(dir).and_then(|_| id(dir)).unwrap_or_else(new_id);
    note(dir, now, id)?;
    // From alone to shared; if somebody moves files in between, they are done in a moment.
    lock.lock_shared()?;
    Ok(InUse {
        dir: dir.to_owned(),
        id,
        noted: Cell::new(Instant::now()),
        put_away: kept_old,
        _lock: lock,
    })
}

impl InUse {
    /// The conversation's number ([`trellis_proto::ai_conversation::id`]).
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Notes that something was said just now.
    pub fn note(&self) {
        self.noted.set(Instant::now());
        if let Err(error) = note(&self.dir, SystemTime::now(), self.id) {
            tracing::warn!(%error, "cannot note when the conversation was used");
        }
    }
}

/// Passes a chain's events on, and notes now and then that the conversation is in use: an answer
/// that is stopped leaves the time of its last words.
pub struct Noting<'a> {
    /// Where the events go.
    pub inner: &'a mut dyn ChainObserver,
    /// The conversation; `None` if there is none because the AI is paused.
    pub conversation: Option<&'a InUse>,
}

impl ChainObserver for Noting<'_> {
    fn skipped(&mut self, provider: AiProvider, reason: &str) {
        self.inner.skipped(provider, reason);
    }

    fn event(&mut self, event: &BrainEvent) {
        if let Some(used) = self.conversation
            && used.noted.get().elapsed() >= NOTE_EVERY
        {
            used.note();
        }
        self.inner.event(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::file::tests::{Temp, TestResult};

    const HALF: Option<Duration> = Some(Duration::from_mins(30));
    const HOUR: Duration = Duration::from_hours(1);

    /// A conversation `id` in `dir`, with labels.
    fn talk(dir: &Path, id: &str) -> io::Result<()> {
        std::fs::write(dir.join("session"), id)?;
        std::fs::write(dir.join("local-conversation.json"), id)?;
        std::fs::write(dir.join(LABELS_FILE), id)
    }

    /// What is in `dir`: the two files and the labels, which must belong together.
    fn who(dir: &Path) -> Option<String> {
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
        let id = read("session");
        assert_eq!(read("local-conversation.json"), id);
        assert_eq!(read(LABELS_FILE), id);
        assert_eq!(id.is_some(), last_used(dir).is_some());
        id
    }

    fn both(dir: &Path) -> (Option<String>, Option<String>) {
        (who(dir), who(&dir.join(PREVIOUS_DIR)))
    }

    fn pair(a: &str, b: &str) -> (Option<String>, Option<String>) {
        let some = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        (some(a), some(b))
    }

    #[test]
    fn an_idle_conversation_is_put_away_and_can_be_fetched_back() -> TestResult {
        let temp = Temp::new("conv-idle")?;
        let dir = temp.0.as_path();
        let start = SystemTime::now();
        assert!(!begin(dir, Which::Auto, HALF, start)?.put_away);
        talk(dir, "one")?;
        assert!(!begin(dir, Which::Auto, HALF, start + HOUR / 4)?.put_away);
        assert_eq!(both(dir), pair("one", ""));
        // Never, or because the user says so.
        drop(begin(dir, Which::Auto, None, start + HOUR * 2)?);
        drop(begin(dir, Which::Continue, HALF, start + HOUR * 4)?);
        assert_eq!(both(dir), pair("one", ""));
        let one = Kept::read(dir).current_id;
        assert!(one.is_some());

        assert!(begin(dir, Which::Auto, HALF, start + HOUR * 6)?.put_away);
        assert_eq!(both(dir), pair("", "one"));
        assert_eq!(std::fs::read_dir(dir.join(PREVIOUS_DIR))?.count(), 4);
        talk(dir, "two")?;
        assert_eq!(Kept::read(dir).previous_id, one);
        assert_ne!(Kept::read(dir).current_id, one);
        for (expected, is_one) in [(pair("one", "two"), true), (pair("two", "one"), false)] {
            drop(begin(dir, Which::Previous, HALF, start + HOUR * 6)?);
            assert_eq!(both(dir), expected);
            assert_eq!(Kept::read(dir).current_id == one, is_one);
        }
        // Only one is kept.
        drop(begin(dir, Which::Fresh, HALF, start + HOUR * 6)?);
        assert_eq!(both(dir), pair("", "two"));
        // A new one that nobody answered does not push it out.
        assert!(!begin(dir, Which::Fresh, HALF, start + HOUR * 7)?.put_away);
        assert_eq!(both(dir), pair("", "two"));
        drop(begin(dir, Which::Previous, HALF, start + HOUR * 7)?);
        assert_eq!(both(dir), pair("two", ""));
        let none = begin(dir, Which::Previous, HALF, start + HOUR * 7);
        assert!(matches!(none, Err(BeginError::NoPrevious)));
        drop(begin(dir, Which::Fresh, HALF, start + HOUR * 7)?);
        talk(dir, "three")?;
        drop(begin(dir, Which::New, HALF, start + HOUR * 7)?);
        assert_eq!(both(dir), pair("", ""), "forgotten");
        Ok(())
    }

    #[test]
    fn a_new_one_waits_for_one_that_is_ending() -> TestResult {
        let temp = Temp::new("conv-ending")?;
        let dir = temp.0.as_path();
        let now = SystemTime::now();
        let ending = begin(dir, Which::Auto, HALF, now)?;
        let ends_in = Duration::from_millis(300);
        let start = Instant::now();
        let last = std::thread::spawn(move || {
            std::thread::sleep(ends_in);
            drop(ending);
        });
        drop(begin(dir, Which::New, HALF, now)?);
        assert!(start.elapsed() >= ends_in);
        last.join().map_err(|_| "the other one failed")?;
        Ok(())
    }

    #[test]
    fn what_is_too_old_is_gone() -> TestResult {
        let temp = Temp::new("conv-old")?;
        let dir = temp.0.as_path();
        let start = SystemTime::now();
        drop(begin(dir, Which::Auto, HALF, start)?);
        talk(dir, "one")?;
        assert!(!begin(dir, Which::Auto, HALF, start + HOUR * 25)?.put_away);
        assert_eq!(both(dir), pair("", ""));
        // The user names it: `--continue` still works if nobody has looked since.
        drop(begin(dir, Which::Auto, HALF, start)?);
        talk(dir, "two")?;
        drop(begin(dir, Which::Continue, HALF, start + HOUR * 25)?);
        assert_eq!(both(dir), pair("two", ""));
        Ok(())
    }

    #[test]
    fn what_is_too_old_is_gone_also_after_waiting() -> TestResult {
        let temp = Temp::new("conv-old-wait")?;
        let dir = temp.0.as_path();
        let start = SystemTime::now();
        let ending = begin(dir, Which::Auto, HALF, start)?;
        talk(dir, "one")?;
        let last = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(ending);
        });
        assert!(!begin(dir, Which::Auto, HALF, start + HOUR * 25)?.put_away);
        assert_eq!(both(dir), pair("", ""));
        last.join().map_err(|_| "the other one failed")?;
        Ok(())
    }

    #[test]
    fn nothing_moves_while_a_question_is_answered() -> TestResult {
        let temp = Temp::new("conv-busy")?;
        let dir = temp.0.as_path();
        let start = SystemTime::now();
        drop(begin(dir, Which::Auto, HALF, start)?);
        talk(dir, "one")?;
        drop(begin(dir, Which::Fresh, HALF, start)?);
        talk(dir, "two")?;
        let running = begin(dir, Which::Continue, HALF, start)?;
        let later = start + HOUR;
        for which in [Which::New, Which::Fresh, Which::Previous] {
            assert!(matches!(
                begin(dir, which, HALF, later),
                Err(BeginError::Busy)
            ));
            // Its number stands for what it has read, so it may not change under it.
            assert_eq!(id(dir), Some(running.id()));
        }
        assert!(matches!(forget_all(dir), Err(BeginError::Busy)));
        assert_eq!(id(dir), Some(running.id()));
        // Two at once share it, as they did before.
        assert!(!begin(dir, Which::Auto, HALF, later)?.put_away);
        assert_eq!(both(dir), pair("two", "one"));
        drop(running);
        assert!(begin(dir, Which::Auto, HALF, later + HOUR)?.put_away);
        assert_eq!(both(dir), pair("", "two"));
        Ok(())
    }

    #[test]
    fn a_long_answer_is_noted_while_it_comes() -> TestResult {
        struct Nobody;
        impl ChainObserver for Nobody {
            fn skipped(&mut self, _: AiProvider, _: &str) {}
            fn event(&mut self, _: &BrainEvent) {}
        }
        let temp = Temp::new("conv-long")?;
        let dir = temp.0.as_path();
        let start = SystemTime::now() - HOUR;
        let used = begin(dir, Which::Auto, HALF, start)?;
        talk(dir, "one")?;
        let mut inner = Nobody;
        let mut noting = Noting {
            inner: &mut inner,
            conversation: Some(&used),
        };
        let idle = || last_used(dir).map(|last| since(last, SystemTime::now()) > HOUR / 2);
        noting.event(&BrainEvent::Text("a".to_owned()));
        assert_eq!(idle(), Some(true), "not for each word");
        let before = Instant::now().checked_sub(NOTE_EVERY);
        used.noted.set(before.ok_or("just booted")?);
        noting.event(&BrainEvent::Text("b".to_owned()));
        assert_eq!(idle(), Some(false));
        Ok(())
    }

    /// Cut off after each step of a swap, the labels never belong to another conversation.
    #[test]
    fn an_interrupted_swap_leaves_no_wrong_labels() -> TestResult {
        let temp = Temp::new("conv-cut")?;
        let dir = temp.0.as_path();
        let aside = dir.join(SWAP_DIR);
        drop(begin(dir, Which::Auto, HALF, SystemTime::now())?);
        talk(dir, "one")?;
        drop(begin(dir, Which::Fresh, HALF, SystemTime::now())?);
        talk(dir, "two")?;
        // After the first of the current files, and after the first of the previous ones.
        private_dir(&aside)?;
        std::fs::rename(dir.join("session"), aside.join("session"))?;
        assert_eq!(std::fs::read_to_string(dir.join(LABELS_FILE))?, "two");
        std::fs::rename(aside.join("session"), dir.join("session"))?;
        move_to(dir, &aside)?;
        assert!(!dir.join(LABELS_FILE).exists());
        std::fs::rename(dir.join(PREVIOUS_DIR).join("session"), dir.join("session"))?;
        assert!(!dir.join(LABELS_FILE).exists(), "it counts as unknown");
        drop(begin(dir, Which::Fresh, HALF, SystemTime::now())?);
        drop(begin(dir, Which::Previous, HALF, SystemTime::now())?);
        assert_eq!(last_used(&aside), None, "what was left over is gone");
        assert!(!dir.join(LABELS_FILE).exists());
        // Labels left over from another conversation are not taken for this one's.
        private_dir(&aside)?;
        std::fs::write(aside.join(LABELS_FILE), "other")?;
        // A question cleans up only while it is alone. A program that another test starts has the
        // lock too, for a moment, and then the next question does it.
        let start = Instant::now();
        while aside.join(LABELS_FILE).exists() {
            assert!(start.elapsed() < STEP_ASIDE, "never cleaned up");
            drop(begin(dir, Which::Continue, HALF, SystemTime::now())?);
        }
        Ok(())
    }
}
