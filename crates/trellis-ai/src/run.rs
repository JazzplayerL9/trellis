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
//! | gemini | `gemini-chat-session` |
//! | local  | `local-conversation.json` (the messages themselves; see [`crate::local`]) |
//!
//! `trellis-ai new` forgets them all, and a conversation that was idle for long is put away
//! ([`crate::conversations`]). CLI providers run with their working directory in this
//! folder (or a subfolder), so they never load a project's `CLAUDE.md`, `.agents/` or settings
//! by accident. Claude's memory and `CLAUDE.md` files are turned off as well (see
//! [`trellis_proto::claude_cli`]).

use std::io::{self, BufRead, BufReader, Read as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use trellis_proto::confirm::QUESTION_ENV;

use crate::guard::Guard;
use crate::outside::Outside;
use crate::provider::{AiProvider, BrainEvent, Outcome, ProviderError, reads_as_unavailable};
use crate::shields::{AiShield, secrets_in_environment};
use crate::watch::{SpawnError, Watch};

/// Largest `stream-json` line kept, in bytes. Tool results can carry base64 screenshots
/// (a few MB); anything bigger is skipped, since the events read here are small.
pub const MAX_LINE_BYTES: u64 = 32 * 1024 * 1024;

/// How much of the end of a provider's stderr is kept, in bytes.
const MAX_STDERR_BYTES: usize = 64 * 1024;

/// Replaces `file` with `bytes` through a temporary file, readable by the user alone.
///
/// The folder is made `0700` and the file `0600`, whatever they were and whatever the
/// umask is. The conversations kept here can hold what memory gave them, local-only
/// entries included (`local-conversation.json` is the whole local conversation).
///
/// # Errors
/// The I/O error if the folder or file cannot be written.
pub fn write_private(file: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let tmp = file.with_extension("tmp");
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut out| {
            // An older temporary file keeps its mode through `open`; make it exact.
            out.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            out.write_all(bytes)
        })
        .and_then(|()| std::fs::rename(&tmp, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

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

    /// The folder for the temporary files of `provider`'s program.
    #[must_use]
    pub fn temporary(&self, provider: AiProvider) -> PathBuf {
        self.dir.join("tmp").join(provider.as_str())
    }

    /// The file holding `provider`'s conversation.
    #[must_use]
    pub fn file(&self, provider: AiProvider) -> PathBuf {
        self.dir.join(match provider {
            AiProvider::Claude => "session",
            AiProvider::Gemini => "gemini-chat-session",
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

    /// Replaces `provider`'s file with `bytes` (write to a temporary file, then rename), for
    /// the user alone: see [`write_private`].
    ///
    /// # Errors
    /// The I/O error if the folder or file cannot be written.
    pub fn write_atomic(&self, provider: AiProvider, bytes: &[u8]) -> io::Result<()> {
        write_private(&self.file(provider), bytes)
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

    /// Forgets every conversation, the one before and what they have read included; the next ask
    /// starts fresh everywhere.
    ///
    /// # Errors
    /// As for [`crate::conversations::forget_all`]: not while a question is being answered.
    pub fn forget_all(&self) -> Result<(), crate::conversations::BeginError> {
        crate::conversations::forget_all(&self.dir)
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
    /// Environment variables set on top of the inherited ones.
    pub env: &'a [(&'a str, &'a str)],
    /// Written to its stdin, which is then closed.
    pub stdin: &'a [u8],
    /// What keeps it from the user's other files.
    pub shield: Option<AiShield>,
    /// The server it uses that is not behind the shield.
    pub outside: Option<Outside>,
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

/// Whether a CLI's failure `message` says that it does not have conversation `id`.
///
/// The wording was seen by resuming a made-up id with an empty home (2026-12-23): Claude Code
/// prints "No conversation found with session ID: ID", `agy` prints "conversation \"ID\" not
/// found". The id has to be in the message, so nothing else that was "not found" counts.
#[must_use]
pub fn says_conversation_is_unknown(message: &str, id: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains(&id.to_lowercase())
        && (lower.contains("no conversation found")
            || (lower.contains("conversation") && lower.contains("not found")))
}

/// When a run's conversation id replaces the remembered one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keep {
    /// As soon as there is any reply, so a reply that is stopped can be followed up.
    OnReply,
    /// Only once it was answered.
    OnSuccess,
}

/// Asks with `provider`'s remembered conversation, and once more without it if the CLI says it
/// no longer has it. Remembers the conversation the CLI reports.
///
/// Only that one message leads to a retry: any other failure (network, overload, quota) says
/// nothing about the conversation, and the next ask should continue it. For the same reason the
/// old id stays until the fresh run has answered; a stopped or failed one changes nothing.
/// [`BrainEvent::ConversationLost`] is reported before the retry.
///
/// `attempt` gets the conversation to resume and where to report events.
///
/// # Errors
/// What `attempt` fails with, or [`ProviderError::Failed`] if the id cannot be saved.
pub fn ask_resuming(
    store: &SessionStore,
    provider: AiProvider,
    watch: &Watch,
    on_event: &mut dyn FnMut(&BrainEvent),
    mut attempt: impl FnMut(Option<&str>, &mut dyn FnMut(&BrainEvent)) -> Result<Outcome, ProviderError>,
) -> Result<Outcome, ProviderError> {
    let mut try_once = |resume: Option<&str>, keep: Keep, on_event: &mut dyn FnMut(&BrainEvent)| {
        let mut replied = false;
        let mut id: Option<String> = None;
        let mut saved = Ok(());
        let mut save = |id: String| {
            if saved.is_ok() {
                saved = store.save(provider, &id);
            }
        };
        let result = attempt(resume, &mut |event| {
            replied |= event.is_reply();
            if let Some(new) = event.conversation_id().filter(|new| is_id(new)) {
                id = Some(new.to_owned());
            }
            if replied && keep == Keep::OnReply {
                id.take().into_iter().for_each(&mut save);
            }
            on_event(event);
        });
        if result.as_ref().is_ok_and(|outcome| !outcome.is_error) {
            id.take().into_iter().for_each(&mut save);
        }
        let result = result.and_then(|outcome| {
            saved
                .map(|()| outcome)
                .map_err(|e| failed("saving the conversation id", &e))
        });
        (result, replied)
    };
    let resume = store.current(provider);
    let (first, replied) = try_once(resume.as_deref(), Keep::OnReply, on_event);
    let failure = match &first {
        Ok(outcome) if outcome.is_error => outcome.result.clone(),
        Ok(_) => return first,
        Err(error) => error.to_string(),
    };
    let lost = resume.is_some_and(|id| says_conversation_is_unknown(&failure, &id));
    if !lost || replied || watch.stopped().is_some() {
        return first;
    }
    on_event(&BrainEvent::ConversationLost { provider });
    try_once(None, Keep::OnSuccess, on_event).0
}

/// Runs `run` in a process group of its own, which ends with this process however that ends
/// ([`Guard`]), handing each stdout line to `on_line` as it arrives.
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
    let guard = Guard::start().map_err(|e| failed("starting the provider's guard", &e))?;
    let serve = |outside: &Outside| outside.serve(run.cwd, guard.group());
    let serving = run.outside.as_ref().map(serve).transpose();
    let serving = serving.map_err(|e| failed("making room for the workshop's server", &e))?;
    let mut command = Command::new(run.program);
    if run.shield.is_some() {
        for name in secrets_in_environment() {
            command.env_remove(name);
        }
    }
    command
        .args(&run.args)
        // Only the desktop server may have it.
        .env_remove(QUESTION_ENV)
        .envs(run.env.iter().copied())
        .envs(run.shield.iter().flat_map(AiShield::env))
        .current_dir(run.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(guard.group());
    let mut child = watch
        .spawn(|| match &run.shield {
            Some(shield) => shield.start(|| command.spawn()),
            None => command.spawn(),
        })
        .map_err(|e| match e {
            SpawnError::Stopped(why) => ProviderError::Failed(why.to_string()),
            SpawnError::Io(e) => {
                ProviderError::Unavailable(format!("cannot run {}: {e}", run.program.display()))
            }
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        // A provider that exits early closes stdin; its result (or lack of one) says why.
        let _ = stdin.write_all(run.stdin);
    }
    let stderr = child
        .stderr
        .take()
        .map(|pipe| std::thread::spawn(move || read_tail(pipe)));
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
    drop(serving);
    guard.dismiss();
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

/// The outcome a `Done` event carries. Shared by the CLI providers.
#[must_use]
pub fn outcome_of(event: &BrainEvent) -> Option<Outcome> {
    match event {
        BrainEvent::Done {
            provider,
            is_error,
            result,
            cost_usd,
            ..
        } => Some(Outcome {
            provider: *provider,
            result: result.clone(),
            is_error: *is_error,
            cost_usd: *cost_usd,
        }),
        _ => None,
    }
}

/// Reads `pipe` to its end and returns the last part of it as text. Reading on past the part
/// that is kept matters: a full pipe would block the CLI, and a closed one could end it.
fn read_tail(mut pipe: impl io::Read) -> String {
    let mut tail = Vec::new();
    let mut chunk = [0_u8; 8 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                tail.extend_from_slice(chunk.get(..read).unwrap_or_default());
                let extra = tail.len().saturating_sub(MAX_STDERR_BYTES);
                tail.drain(..extra);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&tail).into_owned()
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
    fn the_store_keeps_one_conversation_per_provider() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("trellis-ai-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = SessionStore::new(dir.clone());
        assert_eq!(store.current(AiProvider::Claude), None);
        // The folder and what is in it are for the user alone, even if they were not.
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))?;
        let loose = store.file(AiProvider::Local);
        std::fs::write(&loose, "{}")?;
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o644))?;
        std::fs::write(loose.with_extension("tmp"), "left over")?;
        store.write_atomic(AiProvider::Local, b"{\"local only\":1}")?;
        store.save(AiProvider::Claude, "0b6e-41aa")?;
        let mode = |path: &Path| std::fs::metadata(path).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode(&dir)?, 0o700);
        assert_eq!(mode(&loose)?, 0o600);
        assert_eq!(mode(&store.file(AiProvider::Claude))?, 0o600);
        assert!(!loose.with_extension("tmp").exists());
        store.forget(AiProvider::Local)?;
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
            dir.join("gemini-chat-session"),
            "--dangerously-skip-permissions\n",
        )?;
        assert_eq!(store.current(AiProvider::Gemini), None, "no flags");
        store.write_atomic(AiProvider::Local, b"{}")?;
        store.forget_all()?;
        store.forget_all()?;
        for provider in AiProvider::ALL {
            assert!(!store.file(provider).exists(), "{provider} forgotten");
        }
        Ok(std::fs::remove_dir_all(dir)?)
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
                env: &[],
                stdin: b"",
                shield: None,
                outside: None,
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

    type Script = Vec<(Vec<BrainEvent>, Result<Outcome, ProviderError>)>;

    /// The ids tried, the events reported, the result, and the id remembered afterwards.
    type Tried = (
        Vec<Option<String>>,
        Vec<BrainEvent>,
        Result<Outcome, ProviderError>,
        Option<String>,
    );

    const OLD: &str = "0b6e1111-2222";

    /// Runs [`ask_resuming`] with the scripted attempts on a store that remembers [`OLD`].
    /// Every attempt first reports the id "new", as the CLIs do when they start.
    fn resuming(name: &str, watch: &Watch, attempts: Script) -> io::Result<Tried> {
        let dir = std::env::temp_dir().join(format!("trellis-ai-{name}-{}", std::process::id()));
        let store = SessionStore::new(dir.clone());
        store.save(AiProvider::Claude, OLD)?;
        let mut script = attempts.into_iter();
        let mut ids = Vec::new();
        let mut seen = Vec::new();
        let mut on_event = |event: &BrainEvent| seen.push(event.clone());
        let result = ask_resuming(
            &store,
            AiProvider::Claude,
            watch,
            &mut on_event,
            |id, on| {
                ids.push(id.map(str::to_owned));
                on(&BrainEvent::Started {
                    provider: AiProvider::Claude,
                    session_id: "new".into(),
                });
                let (events, result) = script
                    .next()
                    .unwrap_or_else(|| (Vec::new(), Err(ProviderError::Failed("too many".into()))));
                events.iter().for_each(on);
                result
            },
        );
        let left = store.current(AiProvider::Claude);
        std::fs::remove_dir_all(dir)?;
        seen.retain(|e| !matches!(e, BrainEvent::Started { .. }));
        Ok((ids, seen, result, left))
    }

    fn outcome(is_error: bool, result: &str) -> Outcome {
        Outcome {
            provider: AiProvider::Claude,
            result: result.into(),
            is_error,
            cost_usd: None,
        }
    }

    fn lost() -> String {
        format!("No conversation found with session ID: {OLD}")
    }

    #[test]
    fn a_lost_conversation_is_recognised_by_what_the_clis_say() {
        assert!(says_conversation_is_unknown(&lost(), OLD));
        let agy = format!("agy exited: error: conversation \"{OLD}\" not found");
        assert!(says_conversation_is_unknown(&agy, OLD));
        for other in [
            "",
            "No conversation found with session ID: other",
            "API Error: 529 overloaded",
            &format!("conversation {OLD}: API Error: Connection error."),
            &format!("file {OLD} not found"),
        ] {
            assert!(!says_conversation_is_unknown(other, OLD), "{other}");
        }
    }

    #[test]
    fn a_lost_conversation_is_replaced_once_and_reported() -> io::Result<()> {
        let watch = crate::watch::tests::clear();
        let hello = || Ok(outcome(false, "Hi"));
        let firsts = [
            Err(ProviderError::Failed(lost())),
            Ok(outcome(true, &lost())),
        ];
        for (i, first) in firsts.into_iter().enumerate() {
            let script = vec![(Vec::new(), first), (Vec::new(), hello())];
            let (ids, seen, result, left) = resuming(&format!("lost{i}"), &watch, script)?;
            assert_eq!(ids, [Some(OLD.to_owned()), None]);
            assert_eq!(
                seen,
                [BrainEvent::ConversationLost {
                    provider: AiProvider::Claude
                }]
            );
            assert_eq!(result, hello());
            assert_eq!(left.as_deref(), Some("new"));
        }
        let again = || (Vec::new(), Err(ProviderError::Failed(lost())));
        let (ids, ..) = resuming("twice", &watch, vec![again(), again()])?;
        assert_eq!(ids.len(), 2, "never more than once");
        Ok(())
    }

    #[test]
    fn the_old_conversation_stays_until_a_new_one_has_answered() -> io::Result<()> {
        let watch = crate::watch::tests::clear();
        let half = vec![BrainEvent::Text("Half".into())];
        let failed_retries = [
            (Vec::new(), Err(ProviderError::Failed("network".into()))),
            (Vec::new(), Ok(outcome(true, "API Error: 529"))),
            // Stopped or broken off after it began to answer.
            (half, Err(ProviderError::Failed("killed".into()))),
        ];
        for (i, retry) in failed_retries.into_iter().enumerate() {
            let script = vec![(Vec::new(), Err(ProviderError::Failed(lost()))), retry];
            let (ids, _, _, left) = resuming(&format!("kept{i}"), &watch, script)?;
            assert_eq!(ids.len(), 2);
            assert_eq!(left.as_deref(), Some(OLD), "retry {i}");
        }
        Ok(())
    }

    #[test]
    fn other_failures_neither_retry_nor_forget() -> io::Result<()> {
        let broke = |why: &str| Err(ProviderError::Failed(why.into()));
        let cases = [
            (broke("segfault"), OLD),
            (broke("API Error: Connection error."), OLD),
            (Ok(outcome(true, "API Error: 529 overloaded")), OLD),
            (Ok(outcome(true, "usage limit reached")), OLD),
            (Err(ProviderError::Unavailable("missing".into())), OLD),
            (Ok(outcome(false, "Hi")), "new"),
        ];
        for (i, (result, want)) in cases.into_iter().enumerate() {
            let watch = crate::watch::tests::clear();
            let script = vec![(Vec::new(), result.clone())];
            let (ids, seen, got, left) = resuming(&format!("once{i}"), &watch, script)?;
            assert_eq!((ids.len(), seen.len()), (1, 0), "case {i}");
            assert_eq!(got, result);
            assert_eq!(left.as_deref(), Some(want), "case {i}");
        }
        // A reply that broke off can be followed up in its own conversation, whatever it said.
        let tool = BrainEvent::ToolUse {
            name: "screenshot".into(),
            input: serde_json::json!({}),
        };
        for (i, reply) in [BrainEvent::TextDelta("H".into()), tool]
            .into_iter()
            .enumerate()
        {
            let watch = crate::watch::tests::clear();
            let script = vec![(vec![reply], broke(&lost()))];
            let (ids, _, _, left) = resuming(&format!("replied{i}"), &watch, script)?;
            assert_eq!(ids.len(), 1);
            assert_eq!(left.as_deref(), Some("new"));
        }
        let stopped = Watch::new(
            crate::watch::POLL,
            Box::new(|| Some(crate::watch::Paused::Blackout)),
        );
        assert!(stopped.check().is_err());
        let (ids, ..) = resuming("stopped", &stopped, vec![(Vec::new(), broke(&lost()))])?;
        assert_eq!(ids.len(), 1, "a stopped run is not repeated");
        Ok(())
    }

    #[test]
    fn stderr_is_read_to_its_end_and_keeps_the_last_words() {
        let mut noisy = vec![b'x'; MAX_STDERR_BYTES * 3];
        noisy.extend(b"\xff\xfe\nthe reason\n");
        let mut pipe = io::Cursor::new(noisy);
        let text = read_tail(&mut pipe);
        assert!(text.ends_with("\nthe reason\n"));
        assert!(text.len() < MAX_STDERR_BYTES + 16);
        assert_eq!(read_tail(&mut pipe), "", "nothing is left unread");
    }
}
