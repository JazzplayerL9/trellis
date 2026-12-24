//! Remembering conversations between asks, and running a CLI provider's process.
//!
//! Each `trellis-ai ask` is one run of a provider that continues the previous conversation,
//! so the conversation carries on across asks until the user starts a new one. Every
//! provider keeps its own conversation id, because ids mean nothing across providers; all of
//! them live in `$XDG_STATE_HOME/trellis/ai/`:
//!
//! | provider | file |
//! | :-- | :-- |
//! | claude | `session` (the name it had before there were other providers) |
//! | gemini | `gemini-session` |
//! | local  | `local-conversation.json` (the messages themselves; see [`crate::local`]) |
//!
//! `trellis-ai new` forgets them all. CLI providers run with their working directory in this
//! folder (or a subfolder), so they never load a project's `CLAUDE.md`, `.agents/` or settings
//! by accident.

use std::io::{self, BufRead, BufReader, Read as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::provider::{AiProvider, BrainEvent, Outcome, ProviderError, reads_as_unavailable};
use crate::watch::Watch;

/// Largest `stream-json` line kept, in bytes. Tool results can carry base64 screenshots
/// (a few MB); anything bigger is skipped, since the events read here are small.
pub const MAX_LINE_BYTES: u64 = 32 * 1024 * 1024;

/// Where conversations are remembered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStore {
    dir: PathBuf,
}

impl SessionStore {
    /// A store in `dir` (created on first save).
    #[must_use]
    pub const fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The store's folder; Claude Code runs here.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The file holding `provider`'s conversation.
    #[must_use]
    pub fn file(&self, provider: AiProvider) -> PathBuf {
        self.dir.join(match provider {
            AiProvider::Claude => "session",
            AiProvider::Gemini => "gemini-session",
            AiProvider::Local => "local-conversation.json",
        })
    }

    /// `provider`'s current conversation id, if one is under way. Only id-shaped text
    /// ([`is_id`]) is returned, so a tampered file can't inject flags.
    #[must_use]
    pub fn current(&self, provider: AiProvider) -> Option<String> {
        let text = std::fs::read_to_string(self.file(provider)).ok()?;
        let id = text.trim();
        is_id(id).then(|| id.to_owned())
    }

    /// Remembers `id` as `provider`'s current conversation.
    ///
    /// # Errors
    /// The I/O error if the folder or file cannot be written.
    pub fn save(&self, provider: AiProvider, id: &str) -> io::Result<()> {
        self.write_atomic(provider, format!("{id}\n").as_bytes())
    }

    /// Replaces `provider`'s file with `bytes` (write to a temporary file, then rename).
    ///
    /// # Errors
    /// The I/O error if the folder or file cannot be written.
    pub fn write_atomic(&self, provider: AiProvider, bytes: &[u8]) -> io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let file = self.file(provider);
        let tmp = file.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(tmp, file)
    }

    /// Forgets `provider`'s conversation.
    ///
    /// # Errors
    /// The I/O error if the file exists but cannot be removed.
    pub fn forget(&self, provider: AiProvider) -> io::Result<()> {
        match std::fs::remove_file(self.file(provider)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    /// Forgets every provider's conversation; the next ask starts fresh everywhere.
    ///
    /// # Errors
    /// The first I/O error from a file that exists but cannot be removed.
    pub fn forget_all(&self) -> io::Result<()> {
        for provider in AiProvider::ALL {
            self.forget(provider)?;
        }
        Ok(())
    }
}

/// Whether `id` looks like a conversation id: 1 to 128 ASCII letters, digits and `-`, not
/// starting with `-` (it is passed as the value of `--resume` / `--conversation`).
#[must_use]
pub fn is_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// One run of a CLI provider.
#[derive(Debug)]
pub struct ProcessRun<'a> {
    /// The program.
    pub program: &'a Path,
    /// Its arguments.
    pub args: Vec<std::ffi::OsString>,
    /// Its working directory.
    pub cwd: &'a Path,
    /// Written to its stdin, which is then closed.
    pub stdin: &'a [u8],
}

/// How a CLI provider's process ended.
#[derive(Debug)]
pub struct ProcessEnd {
    /// Its exit status, as text.
    pub status: String,
    /// Whether it exited successfully.
    pub success: bool,
    /// The last non-empty line of its stderr.
    pub stderr_tail: String,
}

/// Asks with `provider`'s remembered conversation, and once more without it if the CLI no
/// longer has it.
///
/// The CLIs report a conversation they have lost in their own words, so the rule goes by what
/// happened: a resumed run that failed without any reply text or tool call is repeated once,
/// fresh. Failures that say the provider is unavailable (sign-in, quota, not installed) are
/// not, as the conversation is not the cause; nor is a run that was stopped. If the fresh run
/// fails the same silent way, the id was not to blame and is put back.
///
/// `attempt` gets the conversation to resume and where to report events.
///
/// # Errors
/// What `attempt` fails with, or [`ProviderError::Failed`] if the id cannot be changed.
pub fn ask_resuming(
    store: &SessionStore,
    provider: AiProvider,
    watch: &Watch,
    on_event: &mut dyn FnMut(&BrainEvent),
    mut attempt: impl FnMut(Option<&str>, &mut dyn FnMut(&BrainEvent)) -> Result<Outcome, ProviderError>,
) -> Result<Outcome, ProviderError> {
    let changing = |e: io::Error| failed("changing the remembered conversation", &e);
    let mut try_once = |resume: Option<&str>| {
        let mut replied = false;
        let result = attempt(resume, &mut |event| {
            replied |= event.is_reply();
            on_event(event);
        });
        let silent_failure = !replied
            && watch.stopped().is_none()
            && match &result {
                Ok(outcome) => outcome.is_error && !reads_as_unavailable(&outcome.result),
                Err(ProviderError::Failed(reason)) => !reads_as_unavailable(reason),
                Err(ProviderError::Unavailable(_)) => false,
            };
        (result, silent_failure)
    };
    let resume = store.current(provider);
    let (first, silent_failure) = try_once(resume.as_deref());
    let Some(old) = resume.filter(|_| silent_failure) else {
        return first;
    };
    tracing::warn!(%provider, "the last conversation could not be continued; starting a new one");
    store.forget(provider).map_err(changing)?;
    let (second, silent_failure) = try_once(None);
    if silent_failure {
        store.save(provider, &old).map_err(changing)?;
    }
    second
}

/// Runs `run` in its own process group, handing each stdout line to `on_line` as it arrives.
/// `watch` ends the group when the AI may no longer run.
///
/// # Errors
/// [`ProviderError::Unavailable`] if the program cannot be started (it is missing or not
/// executable), [`ProviderError::Failed`] if reading its output or `on_line` fails.
pub fn stream_process(
    run: &ProcessRun<'_>,
    watch: &Watch,
    mut on_line: impl FnMut(&str) -> Result<(), ProviderError>,
) -> Result<ProcessEnd, ProviderError> {
    std::fs::create_dir_all(run.cwd).map_err(|e| failed("creating the working folder", &e))?;
    let mut child = Command::new(run.program)
        .args(&run.args)
        .current_dir(run.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| {
            ProviderError::Unavailable(format!("cannot run {}: {e}", run.program.display()))
        })?;
    watch.track(&child);
    if let Some(mut stdin) = child.stdin.take() {
        // A provider that exits early closes stdin; its result (or lack of one) says why.
        let _ = stdin.write_all(run.stdin);
    }
    let stderr = child.stderr.take().map(|pipe| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = pipe.take(64 * 1024).read_to_string(&mut text);
            text
        })
    });
    let mut result = Ok(());
    if let Some(stdout) = child.stdout.take() {
        let mut reader = BufReader::new(stdout);
        loop {
            match read_bounded_line(&mut reader) {
                Ok(Some(line)) => {
                    if let Err(e) = on_line(&line) {
                        result = Err(e);
                        watch.kill();
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    result = Err(failed("reading the provider's output", &e));
                    watch.kill();
                    break;
                }
            }
        }
    }
    let status = watch
        .reap(&mut child)
        .map_err(|e| failed("waiting for the provider", &e))?;
    result?;
    let stderr = stderr
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    Ok(ProcessEnd {
        status: status.to_string(),
        success: status.success(),
        stderr_tail: stderr
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or_default()
            .to_owned(),
    })
}

fn failed(what: &str, error: &io::Error) -> ProviderError {
    ProviderError::Failed(format!("{what}: {error}"))
}

/// The error for a CLI that exited without a result: unavailable if what it printed reads
/// like a sign-in or quota problem (and nothing was said yet; the chain checks that),
/// failed otherwise.
#[must_use]
pub fn no_result(program: &str, end: &ProcessEnd) -> ProviderError {
    let mut message = format!("{program} exited without an answer ({})", end.status);
    if !end.stderr_tail.is_empty() {
        message.push_str(": ");
        message.push_str(&end.stderr_tail);
    }
    if reads_as_unavailable(&end.stderr_tail) {
        ProviderError::Unavailable(message)
    } else {
        ProviderError::Failed(message)
    }
}

/// Saves the session id an event carries and records the outcome a `Done` event carries.
/// Shared by the CLI providers.
///
/// # Errors
/// [`ProviderError::Failed`] if the id cannot be saved.
pub fn remember(
    store: &SessionStore,
    event: &BrainEvent,
    outcome: &mut Option<Outcome>,
) -> Result<(), ProviderError> {
    let save = |provider: AiProvider, id: &str| {
        if is_id(id) {
            store
                .save(provider, id)
                .map_err(|e| ProviderError::Failed(format!("saving the conversation id: {e}")))
        } else {
            Ok(())
        }
    };
    match event {
        BrainEvent::Started {
            provider,
            session_id,
        } => save(*provider, session_id),
        BrainEvent::Done {
            provider,
            session_id,
            is_error,
            result,
            cost_usd,
        } => {
            if let Some(id) = session_id {
                save(*provider, id)?;
            }
            *outcome = Some(Outcome {
                provider: *provider,
                result: result.clone(),
                is_error: *is_error,
                cost_usd: *cost_usd,
            });
            Ok(())
        }
        BrainEvent::TextDelta(_) | BrainEvent::Text(_) | BrainEvent::ToolUse { .. } => Ok(()),
    }
}

/// The next line (without its newline) or `None` at end of input. Lines over
/// [`MAX_LINE_BYTES`] come back empty, their bytes skipped.
fn read_bounded_line(reader: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    let read = reader
        .by_ref()
        .take(MAX_LINE_BYTES)
        .read_until(b'\n', &mut bytes)?;
    if read == 0 {
        return Ok(None);
    }
    if bytes.last() != Some(&b'\n') && u64::try_from(bytes.len()).is_ok_and(|n| n >= MAX_LINE_BYTES)
    {
        // Too long: drop the rest of this line.
        let mut sink = Vec::new();
        let _ = reader.read_until(b'\n', &mut sink)?;
        return Ok(Some(String::new()));
    }
    Ok(Some(String::from_utf8_lossy(&bytes).trim_end().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_keeps_one_conversation_per_provider() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-ai-store-{}", std::process::id()));
        let store = SessionStore::new(dir.clone());
        assert_eq!(store.current(AiProvider::Claude), None);
        store.save(AiProvider::Claude, "0b6e-41aa")?;
        store.save(AiProvider::Gemini, "96a7ef21-fbb6")?;
        assert_eq!(
            store.current(AiProvider::Claude).as_deref(),
            Some("0b6e-41aa")
        );
        assert_eq!(
            store.current(AiProvider::Gemini).as_deref(),
            Some("96a7ef21-fbb6")
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("session"))?,
            "0b6e-41aa\n",
            "Claude keeps its original file"
        );
        std::fs::write(dir.join("session"), "../../etc/passwd\n")?;
        assert_eq!(
            store.current(AiProvider::Claude),
            None,
            "only id-shaped text is used"
        );
        std::fs::write(
            dir.join("gemini-session"),
            "--dangerously-skip-permissions\n",
        )?;
        assert_eq!(store.current(AiProvider::Gemini), None, "no flags");
        store.write_atomic(AiProvider::Local, b"{}")?;
        store.forget_all()?;
        store.forget_all()?;
        for provider in AiProvider::ALL {
            assert!(!store.file(provider).exists(), "{provider} forgotten");
        }
        std::fs::remove_dir_all(dir)
    }

    #[test]
    fn ids_are_bounded_and_flag_free() {
        assert!(is_id("96a7ef21-fbb6-40e7-9fc9-9fa506540122"));
        assert!(!is_id(""));
        assert!(!is_id("a b"));
        assert!(!is_id("a/b"));
        assert!(!is_id("-r"));
        assert!(is_id(&"a".repeat(128)));
        assert!(!is_id(&"a".repeat(129)));
    }

    #[test]
    fn long_lines_are_skipped_whole() -> io::Result<()> {
        let mut input = io::Cursor::new(b"a\nbb\n\nlast".to_vec());
        assert_eq!(read_bounded_line(&mut input)?.as_deref(), Some("a"));
        assert_eq!(read_bounded_line(&mut input)?.as_deref(), Some("bb"));
        assert_eq!(read_bounded_line(&mut input)?.as_deref(), Some(""));
        assert_eq!(read_bounded_line(&mut input)?.as_deref(), Some("last"));
        assert_eq!(read_bounded_line(&mut input)?, None);
        Ok(())
    }

    #[test]
    fn a_missing_program_is_unavailable_and_a_silent_exit_is_classified() {
        let dir = std::env::temp_dir();
        let missing = Path::new("/nonexistent/trellis-ai-test/claude");
        let outcome = stream_process(
            &ProcessRun {
                program: missing,
                args: Vec::new(),
                cwd: &dir,
                stdin: b"",
            },
            &crate::watch::tests::clear(),
            |_| Ok(()),
        );
        assert!(
            matches!(outcome, Err(ProviderError::Unavailable(ref m)) if m.contains("cannot run")),
            "{outcome:?}"
        );
        let end = |tail: &str| ProcessEnd {
            status: "exit status: 1".into(),
            success: false,
            stderr_tail: tail.into(),
        };
        assert!(matches!(
            no_result("agy", &end("Error: authentication required")),
            ProviderError::Unavailable(_)
        ));
        assert_eq!(
            no_result("agy", &end("segfault")),
            ProviderError::Failed("agy exited without an answer (exit status: 1): segfault".into())
        );
        assert_eq!(
            no_result("agy", &end("")),
            ProviderError::Failed("agy exited without an answer (exit status: 1)".into())
        );
    }

    /// Runs [`ask_resuming`] with the scripted attempts, each `(events, result)`, on a store
    /// that remembers "old". Every attempt saves a new id, as the CLIs do when they start.
    /// Returns the ids tried, the result and the id remembered afterwards.
    fn resuming(
        name: &str,
        watch: &Watch,
        attempts: Vec<(Vec<BrainEvent>, Result<Outcome, ProviderError>)>,
    ) -> io::Result<Tried> {
        let dir = std::env::temp_dir().join(format!("trellis-ai-{name}-{}", std::process::id()));
        let store = SessionStore::new(dir.clone());
        store.save(AiProvider::Claude, "old")?;
        let mut script = attempts.into_iter();
        let mut ids = Vec::new();
        let result = ask_resuming(&store, AiProvider::Claude, watch, &mut |_| {}, |id, on| {
            ids.push(id.map(str::to_owned));
            store
                .save(AiProvider::Claude, "new")
                .map_err(|e| failed("saving", &e))?;
            let (events, result) = script
                .next()
                .unwrap_or_else(|| (Vec::new(), Err(ProviderError::Failed("too many".into()))));
            events.iter().for_each(on);
            result
        });
        let left = store.current(AiProvider::Claude);
        std::fs::remove_dir_all(dir)?;
        Ok((ids, result, left))
    }

    type Tried = (
        Vec<Option<String>>,
        Result<Outcome, ProviderError>,
        Option<String>,
    );

    fn outcome(is_error: bool, result: &str) -> Outcome {
        Outcome {
            provider: AiProvider::Claude,
            result: result.into(),
            is_error,
            cost_usd: None,
        }
    }

    #[test]
    fn a_lost_conversation_is_retried_once_without_it() -> io::Result<()> {
        let watch = crate::watch::tests::clear();
        let old = Some("old".to_owned());
        let lost = || Err(ProviderError::Failed("no such conversation".into()));
        let hello = || Ok(outcome(false, "Hi"));
        for (i, first) in [lost(), Ok(outcome(true, "no such conversation"))]
            .into_iter()
            .enumerate()
        {
            let script = vec![(Vec::new(), first), (Vec::new(), hello())];
            let (ids, result, left) = resuming(&format!("lost{i}"), &watch, script)?;
            assert_eq!(ids, [old.clone(), None]);
            assert_eq!(result, hello());
            assert_eq!(left.as_deref(), Some("new"));
        }

        let script = vec![(Vec::new(), lost()), (Vec::new(), lost())];
        let (ids, result, left) = resuming("twice", &watch, script)?;
        assert_eq!(ids.len(), 2, "never more than once");
        assert_eq!(result, lost());
        assert_eq!(left, old, "the id was not the reason, so it is kept");
        Ok(())
    }

    #[test]
    fn nothing_is_retried_after_a_reply_or_for_other_reasons() -> io::Result<()> {
        let broke = || Err(ProviderError::Failed("segfault".into()));
        let tool = BrainEvent::ToolUse {
            name: "screenshot".into(),
            input: serde_json::json!({}),
        };
        let quiet = Vec::new;
        let cases = [
            (vec![BrainEvent::TextDelta("H".into())], broke()),
            (vec![BrainEvent::Text("Hi".into())], broke()),
            (vec![tool], broke()),
            (quiet(), Ok(outcome(false, "Hi"))),
            (quiet(), Err(ProviderError::Unavailable("missing".into()))),
            (quiet(), Ok(outcome(true, "usage limit reached"))),
        ];
        for (i, case) in cases.into_iter().enumerate() {
            let want = case.1.clone();
            let watch = crate::watch::tests::clear();
            let (ids, result, _) = resuming(&format!("once{i}"), &watch, vec![case])?;
            assert_eq!(ids.len(), 1, "case {i}");
            assert_eq!(result, want);
        }
        let stopped = Watch::new(
            crate::watch::POLL,
            Box::new(|| Some(crate::watch::Paused::Blackout)),
        );
        assert!(stopped.check().is_err());
        let (ids, ..) = resuming("stopped", &stopped, vec![(Vec::new(), broke())])?;
        assert_eq!(ids.len(), 1, "a stopped run is not repeated");
        Ok(())
    }
}
