//! Running one exchange with the brain, and remembering the conversation between runs.
//!
//! Each `trellis-ai ask` is one `claude --print` run that resumes the previous session, so
//! the conversation carries on across asks until the user starts a new one. The session id
//! is kept in `$XDG_STATE_HOME/trellis/ai/session` and is the only state this module writes.
//! Claude Code runs with its working directory in that same folder, so it never loads a
//! project's `CLAUDE.md` or settings by accident.

use std::io::{self, BufRead, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::brain::{BrainConfig, BrainEvent, claude_args, parse_line};

/// Largest `stream-json` line kept, in bytes. Tool results can carry base64 screenshots
/// (a few MB); anything bigger is skipped, since the events this module reads are small.
pub const MAX_LINE_BYTES: u64 = 32 * 1024 * 1024;

/// Where the conversation is remembered.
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

    fn file(&self) -> PathBuf {
        self.dir.join("session")
    }

    /// The current session id, if a conversation is under way.
    #[must_use]
    pub fn current(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.file()).ok()?;
        let id = text.trim();
        (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
            .then(|| id.to_owned())
    }

    /// Remembers `id` as the current session.
    ///
    /// # Errors
    /// The I/O error if the folder or file cannot be written.
    pub fn save(&self, id: &str) -> io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let tmp = self.dir.join("session.tmp");
        std::fs::write(&tmp, format!("{id}\n"))?;
        std::fs::rename(tmp, self.file())
    }

    /// Forgets the conversation; the next ask starts a new one.
    ///
    /// # Errors
    /// The I/O error if the file exists but cannot be removed.
    pub fn forget(&self) -> io::Result<()> {
        match std::fs::remove_file(self.file()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

/// How an exchange ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The final reply (or the failure message).
    pub result: String,
    /// Whether the brain reported a failure.
    pub is_error: bool,
    /// What it cost, when reported.
    pub cost_usd: Option<f64>,
}

/// Why an exchange could not run.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// `claude` could not be started.
    #[error("could not run {program}: {source}")]
    Spawn {
        /// The program.
        program: String,
        /// Why.
        source: io::Error,
    },
    /// Reading its output failed.
    #[error("reading the brain's output failed: {0}")]
    Io(#[from] io::Error),
    /// It exited without a result.
    #[error("the brain exited without an answer ({status}){stderr}")]
    NoResult {
        /// Its exit status.
        status: String,
        /// The tail of its stderr, prefixed with ": " when present.
        stderr: String,
    },
}

/// Asks the brain `prompt`, continuing the stored conversation, and calls `on_event` for each
/// event as it arrives. The new session id is saved as soon as the brain reports it.
///
/// # Errors
/// See [`RunError`]. A reply that is itself an error is an `Ok` [`Outcome`] with `is_error`.
pub fn ask(
    config: &BrainConfig,
    store: &SessionStore,
    prompt: &str,
    mut on_event: impl FnMut(&BrainEvent),
) -> Result<Outcome, RunError> {
    std::fs::create_dir_all(store.dir())?;
    let resume = store.current();
    let mut child = Command::new(&config.claude)
        .args(claude_args(config, resume.as_deref()))
        .current_dir(store.dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| RunError::Spawn {
            program: config.claude.display().to_string(),
            source,
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        // A brain that exits early closes stdin; its result (or lack of one) says why.
        let _ = stdin.write_all(prompt.as_bytes());
    }
    let stderr = child.stderr.take().map(|pipe| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = pipe.take(64 * 1024).read_to_string(&mut text);
            text
        })
    });
    let mut outcome = None;
    if let Some(stdout) = child.stdout.take() {
        let mut reader = BufReader::new(stdout);
        while let Some(line) = read_bounded_line(&mut reader)? {
            for event in parse_line(&line) {
                match &event {
                    BrainEvent::Started { session_id } => store.save(session_id)?,
                    BrainEvent::Done {
                        session_id,
                        is_error,
                        result,
                        cost_usd,
                    } => {
                        if let Some(id) = session_id {
                            store.save(id)?;
                        }
                        outcome = Some(Outcome {
                            result: result.clone(),
                            is_error: *is_error,
                            cost_usd: *cost_usd,
                        });
                    }
                    BrainEvent::Text(_) | BrainEvent::ToolUse { .. } => {}
                }
                on_event(&event);
            }
        }
    }
    let status = child.wait()?;
    let stderr = stderr
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    outcome.ok_or_else(|| {
        let tail: String = stderr.trim().lines().last().unwrap_or_default().to_owned();
        RunError::NoResult {
            status: status.to_string(),
            stderr: if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            },
        }
    })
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
    fn the_store_remembers_forgets_and_rejects_junk() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-ai-store-{}", std::process::id()));
        let store = SessionStore::new(dir.clone());
        assert_eq!(store.current(), None);
        store.save("0b6e-41aa")?;
        assert_eq!(store.current().as_deref(), Some("0b6e-41aa"));
        std::fs::write(dir.join("session"), "../../etc/passwd\n")?;
        assert_eq!(store.current(), None, "only id-shaped text is used");
        store.forget()?;
        store.forget()?;
        assert_eq!(store.current(), None);
        std::fs::remove_dir_all(dir)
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
}
