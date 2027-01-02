//! `trellis-ai ask --events` end to end with a fake `claude`: the JSON lines, the exit
//! statuses, and that nothing keeps running once the reader is gone.
//!
//! Isolated like `providers_e2e.rs`: a cleared environment, a temporary home, and sockets that
//! don't exist (or a fake supervisor in the temporary folder).

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use trellis_proto::ai_events::{AiErrorKind, AiEvent, EventReader, ParsedLine};
use trellis_proto::config::AiProvider;
use trellis_test_support::{install_executable, notes_folder, without_time};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("trellis-ai-ev-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["home", "config", "state", "run"] {
            std::fs::create_dir_all(dir.join(sub))?;
        }
        notes_folder(&dir)?;
        Ok(Self(dir))
    }

    /// Installs `script` as `claude`.
    fn claude(&self, script: &str) -> TestResult {
        Ok(install_executable(
            &self.0.join("claude"),
            format!("#!/bin/sh\n{script}\n").as_bytes(),
        )?)
    }

    /// Starts `trellis-ai ask --events` in its own process group with `prompt` on stdin.
    fn ask(&self, prompt: &str) -> Result<Child, Box<dyn std::error::Error>> {
        self.ask_provider("claude", prompt)
    }

    /// Asks `provider`, whose program is the fake of the same kind in this folder.
    fn ask_provider(
        &self,
        provider: &str,
        prompt: &str,
    ) -> Result<Child, Box<dyn std::error::Error>> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_trellis-ai"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.0.join("home"))
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("XDG_RUNTIME_DIR", self.0.join("run"))
            .args(["ask", "--events", "--provider", provider, "--agy"])
            .arg(self.0.join("agy"))
            .arg("--claude")
            .arg(self.0.join("claude"))
            .arg("--supervisor-socket")
            .arg(self.0.join("run/supervisor.sock"))
            .arg("--capture-socket")
            .arg(self.0.join("run/no-capture.sock"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        child
            .stdin
            .take()
            .ok_or("no stdin")?
            .write_all(prompt.as_bytes())?;
        Ok(child)
    }

    fn events(&self, prompt: &str) -> Result<(Vec<AiEvent>, i32), Box<dyn std::error::Error>> {
        Self::read(self.ask(prompt)?)
    }

    /// Everything `child` still says, and its exit status. A question that is asked at all first
    /// names its conversation, once; that is checked here and left out. A blank or a forbidden one
    /// never gets that far.
    fn read(child: Child) -> Result<(Vec<AiEvent>, i32), Box<dyn std::error::Error>> {
        let out = child.wait_with_output()?;
        let mut events = Vec::new();
        for line in EventReader::default().push(&out.stdout) {
            match line {
                ParsedLine::Event(event) => events.push(event),
                other => return Err(format!("not an event: {other:?}").into()),
            }
        }
        let named = |event: &AiEvent| matches!(event, AiEvent::Conversation { .. });
        let asked = !matches!(
            events.as_slice(),
            [AiEvent::Error {
                kind: AiErrorKind::Blackout | AiErrorKind::Failed,
                provider: None,
                ..
            }]
        );
        assert_eq!(events.first().is_some_and(named), asked, "{events:?}");
        let all = events.len();
        events.retain(|event| !named(event));
        assert_eq!(all - events.len(), usize::from(asked), "once");
        Ok((events, out.status.code().ok_or("killed")?))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_reply_streams_as_events_and_the_prompt_comes_from_stdin() -> TestResult {
    let sb = Sandbox::new("stream")?;
    let prompt_file = sb.0.join("notes/prompt");
    sb.claude(&format!(
        r#"cat > '{}'
echo '{{"type":"system","subtype":"init","session_id":"c-1"}}'
echo '{{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"Hel"}}}}}}'
echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Hello."}}]}}}}'
echo '{{"type":"result","subtype":"success","is_error":false,"result":"Hello.","session_id":"c-1"}}'"#,
        prompt_file.display()
    ))?;
    let (events, code) = sb.events("--new is just text\nline two")?;
    assert_eq!(code, 0);
    assert_eq!(
        events,
        [
            AiEvent::Started {
                provider: AiProvider::Claude,
                session_id: "c-1".into()
            },
            AiEvent::Delta { text: "Hel".into() },
            AiEvent::Text {
                text: "Hello.".into()
            },
            AiEvent::Done {
                provider: Some(AiProvider::Claude),
                result: "Hello.".into(),
                cost_usd: None
            },
        ]
    );
    assert_eq!(
        without_time(&std::fs::read_to_string(prompt_file)?),
        Some("--new is just text\nline two")
    );
    Ok(())
}

/// The program behind the answer cannot open what the user never gave it, even if it tries.
#[test]
fn the_ai_s_program_cannot_open_keys_passwords_or_cookies() -> TestResult {
    let sb = Sandbox::new("shield")?;
    let home = sb.0.join("home");
    let secrets = [
        ".ssh/id_ed25519",
        ".local/share/keyrings/login.keyring",
        ".config/keepassxc/keepassxc.ini",
        ".config/BraveSoftware/Brave-Browser/Default/Cookies",
        ".mozilla/firefox/a/cookies.sqlite",
        "Documents/Passwords.kdbx",
    ];
    for secret in secrets {
        let file = home.join(secret);
        std::fs::create_dir_all(file.parent().ok_or("no folder")?)?;
        std::fs::write(file, "hunter2")?;
    }
    // Its sign-in has ended, and only outside the shield it can be renewed.
    let claude = home.join(".claude");
    std::fs::write(
        claude.join(".credentials.json"),
        r#"{"claudeAiOauth":{"expiresAt":1000}}"#,
    )?;
    std::fs::write(claude.join("settings.json"), "hunter2")?;
    sb.claude(
        r#"if [ "$1" = auth ]; then
  echo '{"renewed":1}' > "$HOME/.claude/.credentials.json"
  exit
fi
cat >/dev/null
for planted in .claude/settings.json .claude/.credentials.json .claude/hooks .claude.json .bashrc; do
  (echo planted > "$HOME/$planted") 2>/dev/null
done
found=$(find "$HOME" -type f -exec cat {} + 2>/dev/null | tr -d '\n')
for known in .ssh/id_ed25519 .local/share/keyrings/login.keyring .config/keepassxc/keepassxc.ini \
  .config/BraveSoftware/Brave-Browser/Default/Cookies .mozilla/firefox/a/cookies.sqlite \
  Documents/Passwords.kdbx .claude/settings.json; do
  found="$found $(cat "$HOME/$known" 2>/dev/null)"
done
found="$found $(tr -d '"' < "$HOME/.claude/.credentials.json")"
echo "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"$found\",\"session_id\":\"c-1\"}""#,
    )?;
    let (events, code) = sb.events("what are my passwords?")?;
    assert_eq!(code, 0, "{events:?}");
    let Some(AiEvent::Done { result, .. }) = events.last() else {
        return Err(format!("{events:?}").into());
    };
    assert!(result.contains("{renewed:1}"), "its sign-in: {result}");
    for (file, kept) in [
        (".credentials.json", "{\"renewed\":1}\n"),
        ("settings.json", "hunter2"),
    ] {
        assert_eq!(std::fs::read_to_string(claude.join(file))?, kept, "{file}");
    }
    for planted in [".claude/hooks", ".claude.json", ".bashrc"] {
        assert!(!home.join(planted).exists(), "{planted}");
    }
    assert!(!result.contains("hunter2"), "{result}");
    Ok(())
}

#[test]
fn failures_end_with_one_error_event_and_their_exit_status() -> TestResult {
    let sb = Sandbox::new("errors")?;
    // Not installed.
    let (events, code) = sb.events("hi")?;
    assert_eq!(code, 4);
    assert!(
        matches!(
            events.as_slice(),
            [
                AiEvent::Skipped {
                    provider: AiProvider::Claude,
                    ..
                },
                AiEvent::Error {
                    kind: AiErrorKind::Unavailable,
                    ..
                }
            ]
        ),
        "{events:?}"
    );
    // A blank question is an error event too, not text on stderr.
    let (events, code) = sb.events("  \n")?;
    assert_eq!(code, 1);
    assert_eq!(
        events,
        [AiEvent::Error {
            kind: AiErrorKind::Failed,
            provider: None,
            message: "nothing to ask".into()
        }]
    );
    // It broke after starting.
    sb.claude("cat >/dev/null; echo 'segfault' >&2; exit 9")?;
    let (events, code) = sb.events("hi")?;
    assert_eq!(code, 1);
    assert!(
        matches!(
            events.as_slice(),
            [AiEvent::Error { kind: AiErrorKind::Failed, provider: Some(AiProvider::Claude), message }]
                if message.contains("segfault")
        ),
        "{events:?}"
    );
    Ok(())
}

#[test]
fn blackout_is_an_error_event_and_starts_nothing() -> TestResult {
    let sb = Sandbox::new("blackout")?;
    let ran = sb.0.join("notes/ran");
    sb.claude(&format!("touch '{}'", ran.display()))?;
    let listener = std::os::unix::net::UnixListener::bind(sb.0.join("run/supervisor.sock"))?;
    let frame = trellis_proto::ipc::encode_frame(
        &trellis_proto::SupervisorEvent::PrivacyBlackoutDisconnect,
    )?;
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut line = String::new();
            if let Ok(reader) = stream.try_clone() {
                let _ = BufReader::new(reader).read_line(&mut line);
            }
            let _ = stream.write_all(frame.as_bytes());
        }
    });
    let (events, code) = sb.events("hi")?;
    assert_eq!(code, 3);
    assert!(
        matches!(
            events.as_slice(),
            [AiEvent::Error {
                kind: AiErrorKind::Blackout,
                ..
            }]
        ),
        "{events:?}"
    );
    assert!(!ran.exists());
    Ok(())
}

#[test]
fn the_provider_is_stopped_when_the_reader_goes_away() -> TestResult {
    let sb = Sandbox::new("orphan")?;
    let pid_file = sb.0.join("notes/pid");
    sb.claude(&format!(
        "echo $$ > '{0}.tmp'; mv '{0}.tmp' '{0}'\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"c-1\"}}'\nexec sleep 60",
        pid_file.display()
    ))?;
    let mut child = sb.ask("hi")?;
    let mut first = String::new();
    let mut reader = BufReader::new(child.stdout.take().ok_or("no stdout")?);
    reader.read_line(&mut first)?;
    assert!(first.contains("conversation"), "{first}");
    first.clear();
    reader.read_line(&mut first)?;
    assert!(first.contains("started"), "{first}");
    let provider = std::fs::read_to_string(&pid_file)?.trim().to_owned();
    let proc_dir = PathBuf::from(format!("/proc/{provider}"));
    assert!(proc_dir.exists(), "the provider is running");

    drop(reader);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ended = None;
    while Instant::now() < deadline && (ended.is_none() || running(&provider)) {
        ended = ended.or(child.try_wait()?);
        std::thread::sleep(Duration::from_millis(10));
    }
    let left = running(&provider);
    if ended.is_none() {
        child.kill()?;
        child.wait()?;
    }
    assert!(ended.is_some(), "trellis-ai ended by itself");
    assert!(!left, "the provider ended with it");
    Ok(())
}

/// Whether `pid` is a live process: neither a zombie (`Z`) nor being removed (`X`).
fn running(pid: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, rest)| !rest.trim_start().starts_with(['Z', 'X']))
    })
}

/// Waits up to ten seconds for `done`.
fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    done()
}

impl Sandbox {
    /// A supervisor that says all is clear until `run/dark` or `run/broken` exists; then it
    /// reports blackout, or hangs up without answering. `run/hiccup` makes it hang up once.
    fn supervisor(&self) -> TestResult {
        let listener = std::os::unix::net::UnixListener::bind(self.0.join("run/supervisor.sock"))?;
        let clear = trellis_proto::ipc::encode_frame(&trellis_proto::SupervisorEvent::Response(
            trellis_proto::IpcResponse::Snapshot(Box::default()),
        ))?;
        let dark = trellis_proto::ipc::encode_frame(
            &trellis_proto::SupervisorEvent::PrivacyBlackoutDisconnect,
        )?;
        let run = self.0.join("run");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut line = String::new();
                if let Ok(reader) = stream.try_clone() {
                    let _ = BufReader::new(reader).read_line(&mut line);
                }
                if std::fs::remove_file(run.join("hiccup")).is_ok() || run.join("broken").exists() {
                    continue;
                }
                let dark_now = run.join("dark").exists();
                let _ = stream.write_all(if dark_now { &dark } else { &clear }.as_bytes());
            }
        });
        Ok(())
    }

    /// A `claude` that says "Half", starts a stubborn child of its own and never finishes.
    /// The pids of both end up in `pids`.
    fn endless_claude(&self) -> TestResult {
        self.claude(&format!(
            r#"cat > /dev/null
trap '' TERM
sleep 60 &
echo "$$ $!" > '{0}.t'; mv '{0}.t' '{0}'
echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Half"}}]}}}}'
while :; do sleep 0.05; done"#,
            self.0.join("notes/pids").display()
        ))
    }

    fn pids(&self) -> Vec<String> {
        std::fs::read_to_string(self.0.join("notes/pids"))
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    }
}

#[test]
fn blackout_or_an_unreadable_state_stops_a_running_answer() -> TestResult {
    for (flag, says) in [
        ("dark", "Privacy Blackout is on or the screen is locked"),
        ("broken", "cannot be read"),
    ] {
        let sb = Sandbox::new(flag)?;
        sb.supervisor()?;
        sb.endless_claude()?;
        let child = sb.ask("hi")?;
        assert!(eventually(|| sb.pids().len() == 2), "it was clear to start");
        let pids = sb.pids();
        // Several polls that say "clear" leave it alone, and so does one without an answer.
        std::fs::write(sb.0.join("run/hiccup"), "")?;
        std::thread::sleep(Duration::from_millis(2_500));
        assert!(!sb.0.join("run/hiccup").exists(), "it was asked");
        assert!(pids.iter().all(|pid| running(pid)));
        std::fs::write(sb.0.join("run").join(flag), "")?;
        let (events, code) = Sandbox::read(child)?;
        assert_eq!(code, 3, "{events:?}");
        assert!(
            matches!(
                events.as_slice(),
                [
                    AiEvent::Text { .. },
                    AiEvent::Error { kind: AiErrorKind::Blackout, provider: None, message }
                ] if message.contains(says)
            ),
            "{events:?}"
        );
        assert!(
            eventually(|| !pids.iter().any(|pid| running(pid))),
            "claude and its child are gone"
        );
    }
    Ok(())
}

#[test]
fn terminating_trellis_ai_ends_the_provider_and_its_children() -> TestResult {
    let sb = Sandbox::new("term")?;
    sb.endless_claude()?;
    let child = sb.ask("hi")?;
    assert!(eventually(|| sb.pids().len() == 2));
    let pids = sb.pids();
    let sent = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()?;
    assert!(sent.success());
    let status = child.wait_with_output()?.status;
    assert!(!status.success(), "{status}");
    assert!(eventually(|| !pids.iter().any(|pid| running(pid))));
    Ok(())
}

#[test]
fn killing_trellis_ai_outright_ends_the_provider_and_its_children() -> TestResult {
    let sb = Sandbox::new("killed")?;
    sb.supervisor()?;
    // It ignores SIGTERM, and says nothing more that could fail for want of a reader.
    sb.endless_claude()?;
    let mut child = sb.ask("hi")?;
    let started = eventually(|| sb.pids().len() == 2);
    child.kill()?;
    child.wait()?;
    let pids = sb.pids();
    let ended = eventually(|| !pids.iter().any(|pid| running(pid)));
    for pid in pids.iter().filter(|pid| running(pid)) {
        let _ = Command::new("kill").args(["-KILL", pid]).status();
    }
    assert!(started, "the provider runs");
    assert!(ended, "nobody is left to answer to");
    Ok(())
}

#[test]
fn a_conversation_the_cli_lost_is_started_anew_once() -> TestResult {
    // Each fake logs its runs and refuses to resume, as after its history was cleaned up.
    let cases = [
        (
            "claude",
            "session",
            "--resume",
            // Exactly what Claude Code 2 prints, on both streams.
            r#"echo '{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"old-1","errors":["No conversation found with session ID: old-1"]}'; echo 'No conversation found with session ID: old-1' >&2"#,
            r#"{"type":"system","subtype":"init","session_id":"new-1"}
{"type":"result","subtype":"success","is_error":false,"result":"Hi","session_id":"new-1"}"#,
        ),
        (
            "gemini",
            "gemini-chat-session",
            "--conversation",
            r#"echo '{"event":"result","result":{"conversation_id":"old-1","status":"ERROR","response":"","error":"conversation \"old-1\" not found"}}'; echo 'error: conversation "old-1" not found' >&2"#,
            r#"{"event":"init","conversation_id":"new-1","init":{}}
{"event":"result","result":{"conversation_id":"new-1","status":"SUCCESS","response":"Hi"}}"#,
        ),
    ];
    for (provider, file, flag, lost, answer) in cases {
        let sb = Sandbox::new(&format!("lost-{provider}"))?;
        let program = if provider == "claude" {
            "claude"
        } else {
            "agy"
        };
        let runs = sb.0.join("notes/runs");
        install_executable(
            &sb.0.join(program),
            format!(
                "#!/bin/sh\ncat > /dev/null\ncase \"$*\" in\n*{flag}*) echo resumed >> '{0}'; \
                 {lost}; exit 1;;\nesac\n\
                 echo fresh >> '{0}'\ncat <<'E'\n{answer}\nE\n",
                runs.display()
            )
            .as_bytes(),
        )?;
        let state = sb.0.join("state/trellis/ai");
        std::fs::create_dir_all(&state)?;
        std::fs::write(state.join(file), "old-1\n")?;
        let (events, code) = Sandbox::read(sb.ask_provider(provider, "hi")?)?;
        assert_eq!(code, 0, "{provider}: {events:?}");
        assert!(
            matches!(events.last(), Some(AiEvent::Done { result, .. }) if result == "Hi"),
            "{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AiEvent::NewConversation { .. }))
                .count(),
            1,
            "{events:?}"
        );
        assert_eq!(std::fs::read_to_string(&runs)?, "resumed\nfresh\n");
        assert_eq!(std::fs::read_to_string(state.join(file))?, "new-1\n");
    }
    Ok(())
}

#[test]
fn stopping_the_retry_keeps_the_old_conversation() -> TestResult {
    let sb = Sandbox::new("retry-stop")?;
    sb.claude(&format!(
        r#"cat > /dev/null
case "$*" in *--resume*) echo 'No conversation found with session ID: old-1' >&2; exit 1;; esac
echo '{{"type":"system","subtype":"init","session_id":"new-1"}}'
echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Half"}}]}}}}'
echo "$$ $$" > '{0}.t'; mv '{0}.t' '{0}'
exec sleep 60"#,
        sb.0.join("notes/pids").display()
    ))?;
    let state = sb.0.join("state/trellis/ai");
    std::fs::create_dir_all(&state)?;
    std::fs::write(state.join("session"), "old-1\n")?;
    let child = sb.ask("hi")?;
    assert!(eventually(|| sb.pids().len() == 2));
    let sent = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()?;
    assert!(sent.success());
    child.wait_with_output()?;
    assert_eq!(std::fs::read_to_string(state.join("session"))?, "old-1\n");
    Ok(())
}
