//! Which conversation `trellis-ai ask` goes on with, end to end with a fake `claude` that notes
//! which session it was told to resume. Isolated like `events_e2e.rs`: a cleared environment, a
//! temporary home, and sockets that don't exist.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_proto::ai_conversation::{Kept, LAST_USED_FILE};
use trellis_proto::ai_events::{AiEvent, ParsedLine, parse_line};
use trellis_test_support::{NOTES, install_executable, notes_folder};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const HOUR: u64 = 3_600;

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir =
            std::env::temp_dir().join(format!("trellis-ai-idle-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["home", "config/trellis", "state", "run"] {
            std::fs::create_dir_all(dir.join(sub))?;
        }
        notes_folder(&dir)?;
        let at = dir.join(NOTES);
        let at = at.display();
        // A new session gets the number of the question as its id; "slow" waits for `go`, but not
        // for ever: nobody may be left to say it.
        let script = format!(
            r#"#!/bin/sh
cd '{at}'
echo $$ >> pids
q=$(cat)
id=; while [ $# -gt 0 ]; do [ "$1" = --resume ] && id=$2; shift; done
echo "${{id:-new}}" >> resumed
[ -n "$id" ] || id=c-$(wc -l < resumed)
echo "{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"$id\"}}"
case "$q" in *slow*) echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Well"}}]}}}}'
  : > started; n=0; while [ ! -e go ] && [ $n -lt 3000 ]; do sleep 0.02; n=$((n+1)); done;; esac
echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Yes."}}]}}}}'
echo "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"Yes.\",\"session_id\":\"$id\"}}"
"#
        );
        install_executable(&dir.join("claude"), script.as_bytes())?;
        Ok(Self(dir))
    }

    fn state(&self) -> PathBuf {
        self.0.join("state/trellis/ai")
    }

    fn start(&self, args: &[&str], question: &str) -> Result<Child, Box<dyn std::error::Error>> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_trellis-ai"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.0.join("home"))
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("XDG_RUNTIME_DIR", self.0.join("run"))
            .args(["ask", "--provider", "claude", "--claude"])
            .arg(self.0.join("claude"))
            .arg("--supervisor-socket")
            .arg(self.0.join("run/no-supervisor.sock"))
            .arg("--capture-socket")
            .arg(self.0.join("run/no-capture.sock"))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .ok_or("no stdin")?
            .write_all(question.as_bytes())?;
        Ok(child)
    }

    fn ask(&self, args: &[&str]) -> Result<Output, Box<dyn std::error::Error>> {
        Ok(self.start(args, "well?")?.wait_with_output()?)
    }

    /// Asks, and returns which session went on: `new` for none.
    fn went_on(&self, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        let out = self.ask(args)?;
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{args:?}: {said}");
        let all = std::fs::read_to_string(self.0.join("notes/resumed"))?;
        Ok(all.lines().last().unwrap_or_default().to_owned())
    }

    /// The stand-ins that still run. A pid may be somebody else's by now.
    fn left(&self) -> Vec<String> {
        let program = self.0.join("claude").display().to_string();
        let ours = |pid: &&str| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|line| String::from_utf8_lossy(&line).contains(&program))
        };
        let pids = std::fs::read_to_string(self.0.join("notes/pids")).unwrap_or_default();
        pids.lines().filter(ours).map(str::to_owned).collect()
    }

    /// As if the last question had been `secs` seconds ago.
    fn age(&self, secs: u64) -> TestResult {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let file = self.state().join(LAST_USED_FILE);
        Ok(std::fs::write(file, format!("{}\n", now - secs))?)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        for pid in self.left() {
            let _ = Command::new("kill").args(["-KILL", &pid]).status();
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn after_a_while_a_terminal_question_is_a_new_conversation_and_says_so() -> TestResult {
    let sb = Sandbox::new("terminal")?;
    assert_eq!(sb.went_on(&[])?, "new");
    sb.age(29 * 60)?;
    assert_eq!(sb.went_on(&[])?, "c-1");
    sb.age(31 * 60)?;
    let out = sb.ask(&[])?;
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        said.contains("30 idle minutes") && said.contains("--previous"),
        "{said}"
    );
    assert_eq!(sb.went_on(&[])?, "c-3", "the new one goes on");
    assert_eq!(sb.went_on(&["--previous"])?, "c-1");
    assert_eq!(sb.went_on(&[])?, "c-1", "and stays the current one");
    assert_eq!(sb.went_on(&["--previous"])?, "c-3");
    sb.age(2 * HOUR)?;
    assert_eq!(sb.went_on(&["--continue"])?, "c-3");

    // The setting; 0 is never.
    let config = sb.0.join("config/trellis/trellis.toml");
    std::fs::write(&config, "[ai]\nidle_minutes = 0\n")?;
    sb.age(200 * HOUR)?;
    assert_eq!(sb.went_on(&[])?, "c-3");
    std::fs::write(&config, "[ai]\nidle_minutes = 2\n")?;
    sb.age(150)?;
    assert_eq!(sb.went_on(&[])?, "new");
    Ok(())
}

/// The first event is the number of the conversation, the same as in the folder.
#[test]
fn a_reader_of_events_learns_which_one_it_is() -> TestResult {
    let sb = Sandbox::new("number")?;
    let mut seen = Vec::new();
    for how in ["--new", "--continue", "--fresh", "--previous"] {
        let out = sb.ask(&["--events", how])?;
        let text = String::from_utf8(out.stdout)?;
        let first = text.lines().next().and_then(parse_line);
        let Some(ParsedLine::Event(AiEvent::Conversation { id })) = first else {
            return Err(format!("{how}: {text}").into());
        };
        assert_eq!(Kept::read(&sb.state()).current_id, Some(id), "{how}");
        seen.push(id);
    }
    let [new, same, fresh, back] = seen[..] else {
        return Err("four".into());
    };
    assert_eq!((same, back), (new, new));
    assert_ne!(fresh, new);
    Ok(())
}

#[test]
fn a_reader_of_events_can_say_which_and_too_old_is_gone() -> TestResult {
    let sb = Sandbox::new("events")?;
    assert_eq!(sb.went_on(&["--events"])?, "new");
    sb.age(5 * HOUR)?;
    assert_eq!(sb.went_on(&["--events", "--continue"])?, "c-1");
    sb.age(5 * HOUR)?;
    assert_eq!(sb.went_on(&["--events", "--fresh"])?, "new");
    assert_eq!(sb.went_on(&["--events", "--previous"])?, "c-1");
    let kept = Kept::read(&sb.state());
    assert!(kept.current.is_some() && kept.previous.is_some());
    // Over a day after it ended it is neither continued nor kept.
    sb.age(25 * HOUR)?;
    assert_eq!(sb.went_on(&[])?, "new");
    assert_eq!(sb.went_on(&["--previous"])?, "c-3", "that one was newer");
    // Forgotten means both.
    assert_eq!(sb.went_on(&["--new"])?, "new");
    let out = sb.ask(&["--previous"])?;
    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(said.contains("no earlier conversation"), "{said}");
    assert!(!sb.ask(&["--new", "--continue"])?.status.success());
    Ok(())
}

#[test]
fn an_answer_under_way_keeps_its_conversation() -> TestResult {
    let sb = Sandbox::new("busy")?;
    assert_eq!(sb.went_on(&[])?, "new");
    let mut slow = sb.start(&["--events"], "slow")?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !sb.0.join("notes/started").exists() {
        assert!(Instant::now() < deadline, "it never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    sb.age(2 * HOUR)?;
    for how in ["--fresh", "--new"] {
        let out = sb.ask(&[how])?;
        assert!(!out.status.success());
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(said.contains("still being answered"), "{how}: {said}");
    }
    assert_eq!(sb.went_on(&[])?, "c-1", "in use is not idle");
    sb.age(2 * HOUR)?;
    std::fs::write(sb.0.join("notes/go"), "")?;
    assert!(slow.wait()?.success());
    assert_eq!(sb.went_on(&[])?, "c-1", "its end counts, not its beginning");
    // Stopped a moment later, without a chance to clean up, it does not stand in the way.
    std::fs::remove_file(sb.0.join("notes/go"))?;
    std::fs::remove_file(sb.0.join("notes/started"))?;
    let mut slow = sb.start(&["--events"], "slow")?;
    while !sb.0.join("notes/started").exists() {
        assert!(Instant::now() < deadline + Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    let stopping = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        slow.kill().and_then(|()| slow.wait())
    });
    assert_eq!(sb.went_on(&["--fresh"])?, "new");
    assert!(stopping.join().is_ok_and(|ended| ended.is_ok()));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !sb.left().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(sb.left(), Vec::<String>::new(), "nothing is left running");
    Ok(())
}

/// While the AI is paused no question is asked, so no conversation is put away or fetched back.
#[test]
fn blackout_moves_nothing() -> TestResult {
    let sb = Sandbox::new("dark")?;
    assert_eq!(sb.went_on(&[])?, "new");
    assert_eq!(sb.went_on(&["--fresh"])?, "new");
    sb.age(2 * HOUR)?;
    let before = Kept::read(&sb.state());
    assert!(before.current.is_some() && before.previous.is_some());
    let socket = sb.0.join("run/no-supervisor.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket)?;
    let dark = trellis_proto::ipc::encode_frame(
        &trellis_proto::SupervisorEvent::PrivacyBlackoutDisconnect,
    )?;
    std::thread::spawn(move || {
        for mut peer in listener.incoming().flatten() {
            let mut line = String::new();
            if let Ok(reader) = peer.try_clone() {
                let _ = BufReader::new(reader).read_line(&mut line);
            }
            let _ = peer.write_all(dark.as_bytes());
        }
    });
    for args in [&[][..], &["--fresh"], &["--previous"], &["--continue"]] {
        assert_eq!(sb.ask(args)?.status.code(), Some(3), "{args:?}");
        assert_eq!(Kept::read(&sb.state()), before, "{args:?}");
    }
    std::fs::remove_file(socket)?;
    assert_eq!(sb.went_on(&["--previous"])?, "c-1");
    Ok(())
}
