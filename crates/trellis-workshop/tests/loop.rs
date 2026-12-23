//! The whole co-developer loop, end to end, through the real `trellis-workshop` binary.
//!
//! A throwaway git repository holds a "game" whose binary lives in its `target/` directory, and
//! that binary is running. A fake supervisor reports its window (with the process id), and a fake
//! `claude` edits, commits and reports. Nothing touches the real home directory, session or
//! Claude Code.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use trellis_proto::state::{Rect, WindowSummary};
use trellis_proto::{IpcResponse, StateSnapshot, SupervisorEvent};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Fixture {
    root: PathBuf,
    home: PathBuf,
    repo: PathBuf,
    socket: PathBuf,
    claude_log: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!(
            "trellis-workshop-loop-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let home = root.join("home");
        let repo = home.join("Projects/game");
        std::fs::create_dir_all(repo.join("target/debug"))?;
        std::fs::create_dir_all(home.join(".config/trellis"))?;
        let fx = Self {
            socket: root.join("supervisor.sock"),
            claude_log: root.join("claude-argv.log"),
            root,
            home,
            repo,
        };
        std::fs::write(fx.repo.join("README.md"), "game\n")?;
        std::fs::write(fx.repo.join(".gitignore"), "target/\n")?;
        fx.git(&fx.repo, &["init", "-q", "-b", "main"])?;
        fx.git(&fx.repo, &["add", "."])?;
        fx.git(&fx.repo, &["commit", "-q", "-m", "init"])?;
        Ok(fx)
    }

    fn env(&self) -> Vec<(&'static str, PathBuf)> {
        vec![
            ("HOME", self.home.clone()),
            ("XDG_STATE_HOME", self.home.join(".local/state")),
            ("XDG_CONFIG_HOME", self.home.join(".config")),
            // Pictures: a private runtime directory with no capture socket, so `note` can never
            // reach the live desktop's compositor.
            ("XDG_RUNTIME_DIR", self.root.join("run")),
            (
                "WAYLAND_DISPLAY",
                PathBuf::from("wayland-workshop-loop-none"),
            ),
            ("GIT_CONFIG_GLOBAL", PathBuf::from("/dev/null")),
            ("GIT_CONFIG_NOSYSTEM", PathBuf::from("1")),
            ("GIT_AUTHOR_NAME", PathBuf::from("Workshop Test")),
            (
                "GIT_AUTHOR_EMAIL",
                PathBuf::from("workshop@example.invalid"),
            ),
            ("GIT_COMMITTER_NAME", PathBuf::from("Workshop Test")),
            (
                "GIT_COMMITTER_EMAIL",
                PathBuf::from("workshop@example.invalid"),
            ),
        ]
    }

    fn git(&self, dir: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .envs(self.env())
            .output()?;
        if !out.status.success() {
            return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// Installs the fake `claude` (once per fixture, race-free through
    /// `trellis_test_support::install_executable`) and sets what it does next: `behavior` is a
    /// shell snippet it sources. JSON replies use `printf '%s\n'`, never `echo`, because `dash`'s
    /// `echo` turns `\n` inside the JSON into a real newline.
    fn fake_claude(&self, behavior: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let path = self.root.join("claude");
        let behavior_file = self.root.join("claude-behavior.sh");
        std::fs::write(&behavior_file, behavior)?;
        if !path.exists() {
            let script = format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncat > brief.txt\n. '{behavior}'\n",
                log = self.claude_log.display(),
                behavior = behavior_file.display(),
            );
            trellis_test_support::install_executable(&path, script.as_bytes())?;
            std::fs::write(
                self.home.join(".config/trellis/workshop.toml"),
                format!(
                    "[worker]\ncommand = {}\nnotify = false\ntimeout_minutes = 1\n",
                    toml::Value::String(path.display().to_string())
                ),
            )?;
        }
        Ok(path)
    }

    async fn workshop(
        &self,
        args: &[&str],
    ) -> Result<std::process::Output, Box<dyn std::error::Error>> {
        Ok(tokio::time::timeout(
            Duration::from_secs(60),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_trellis-workshop"))
                .arg("--supervisor-socket")
                .arg(&self.socket)
                .args(args)
                .envs(self.env())
                .env("RUST_LOG", "warn")
                .stdin(Stdio::null())
                .output(),
        )
        .await??)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A fake supervisor: every query gets a snapshot with one window owned by `pid`, or a
/// blackout snapshot while `dark` is set.
fn fake_supervisor(
    socket: &Path,
    pid: u32,
    dark: Arc<AtomicBool>,
) -> Result<tokio::task::JoinHandle<()>, Box<dyn std::error::Error>> {
    let listener = tokio::net::UnixListener::bind(socket)?;
    Ok(tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let dark = dark.clone();
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut lines = BufReader::new(read_half).lines();
                if let Ok(Some(_)) = lines.next_line().await {
                    let mut snapshot = StateSnapshot::default();
                    snapshot.privacy.active = dark.load(Ordering::SeqCst);
                    snapshot.wm.windows = vec![WindowSummary {
                        id: 7,
                        app_id: "game".into(),
                        title: "My Game".into(),
                        output: "HEADLESS-0".into(),
                        tag_mask: 1,
                        floating: false,
                        fullscreen: true,
                        urgent: false,
                        geometry: Rect::default(),
                        pid: Some(pid),
                    }];
                    snapshot.wm.focused_window_id = Some(7);
                    let event =
                        SupervisorEvent::Response(IpcResponse::Snapshot(Box::new(snapshot)));
                    if let Ok(frame) = trellis_proto::ipc::encode_frame(&event) {
                        let _ = write_half.write_all(frame.as_bytes()).await;
                    }
                }
            });
        }
    }))
}

/// Starts the "game": a copy of `sleep` inside the repository's `target/debug`.
fn start_game(fx: &Fixture) -> Result<std::process::Child, Box<dyn std::error::Error>> {
    let game = fx.repo.join("target/debug/game");
    trellis_test_support::install_file(Path::new("/bin/sleep"), &game)?;
    Ok(std::process::Command::new(&game)
        .arg("120")
        .current_dir(&fx.home)
        .spawn()?)
}

struct Killer(std::process::Child);
impl Drop for Killer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const FIX: &str = r#"echo 'gravity = 9.0' > physics.txt
git add physics.txt && git commit -q -m 'Lower jump gravity'
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"Lowered gravity.\nWORKSHOP: fixed - lowered jump gravity","session_id":"s"}'"#;

#[tokio::test]
async fn a_remark_becomes_a_commit_on_the_workshop_branch_and_the_users_checkout_is_untouched()
-> TestResult {
    let fx = Fixture::new("fix")?;
    let game = Killer(start_game(&fx)?);
    let _supervisor = fake_supervisor(&fx.socket, game.0.id(), Arc::new(AtomicBool::new(false)))?;
    fx.fake_claude(FIX)?;
    let head_before = fx.git(&fx.repo, &["rev-parse", "HEAD"])?;

    // The note finds the project from the running binary, not from any title.
    let note = fx
        .workshop(&["note", "--", "the", "jump", "feels", "floaty"])
        .await?;
    assert!(
        note.status.success(),
        "{}",
        String::from_utf8_lossy(&note.stderr)
    );
    let said = String::from_utf8_lossy(&note.stdout);
    assert!(
        said.contains("Projects/game") && said.contains("Executable"),
        "{said}"
    );
    // Without a capture socket the note is filed with words only, and says so after the
    // first line (which the popup reads).
    let lines: Vec<&str> = said.lines().collect();
    assert!(
        lines.first().is_some_and(|l| l.starts_with("queued for ")),
        "{said}"
    );
    assert!(
        lines.get(1).is_some_and(|l| l.starts_with("no picture: ")),
        "{said}"
    );

    let run = fx.workshop(&["run", "--once"]).await?;
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );

    let status = String::from_utf8_lossy(&fx.workshop(&["status"]).await?.stdout).into_owned();
    assert!(status.contains("0 queued"), "{status}");
    assert!(
        status.contains("fixed") && status.contains("lowered jump gravity"),
        "{status}"
    );

    // The fix is on the workshop branch...
    let branch = fx.git(
        &fx.repo,
        &[
            "branch",
            "--list",
            "workshop/*",
            "--format=%(refname:short)",
        ],
    )?;
    assert!(branch.starts_with("workshop/"), "{branch}");
    assert_eq!(
        fx.git(&fx.repo, &["log", "-1", "--format=%s", &branch])?,
        "Lower jump gravity"
    );
    // ...and the user's checkout did not move or change.
    assert_eq!(fx.git(&fx.repo, &["rev-parse", "HEAD"])?, head_before);
    assert_eq!(
        fx.git(&fx.repo, &["rev-parse", "--abbrev-ref", "HEAD"])?,
        "main"
    );
    assert!(!fx.repo.join("physics.txt").exists());

    // The worker got the remark, quoted, with its window.
    let worktree = fx.home.join(".local/state/trellis/workshop/projects");
    let brief = std::fs::read_dir(&worktree)?
        .filter_map(Result::ok)
        .map(|e| e.path().join("worktree/brief.txt"))
        .find(|p| p.exists())
        .ok_or("no brief")?;
    let brief = std::fs::read_to_string(brief)?;
    assert!(brief.contains("> the jump feels floaty"), "{brief}");
    assert!(brief.contains("[window: \"My Game\" (game)]"), "{brief}");

    // A second remark resumes the same session instead of starting a new one.
    fx.fake_claude(r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"WORKSHOP: no-change - already fine","session_id":"s"}'"#)?;
    assert!(
        fx.workshop(&["note", "--", "music", "too", "loud"])
            .await?
            .status
            .success()
    );
    assert!(fx.workshop(&["run", "--once"]).await?.status.success());
    let argv = std::fs::read_to_string(&fx.claude_log)?;
    let lines: Vec<&str> = argv.lines().collect();
    assert_eq!(lines.len(), 2, "{argv}");
    let id_of = |line: &str, flag: &str| {
        line.split_whitespace()
            .skip_while(|w| *w != flag)
            .nth(1)
            .map(str::to_owned)
    };
    let first = lines
        .first()
        .and_then(|l| id_of(l, "--session-id"))
        .ok_or("no --session-id")?;
    let second = lines
        .get(1)
        .and_then(|l| id_of(l, "--resume"))
        .ok_or("no --resume")?;
    assert_eq!(first, second);
    let status = String::from_utf8_lossy(&fx.workshop(&["status"]).await?.stdout).into_owned();
    assert!(
        status.contains("no_change") || status.contains("nochange"),
        "{status}"
    );
    Ok(())
}

#[tokio::test]
async fn privacy_blackout_stops_capture_and_a_running_batch() -> TestResult {
    let fx = Fixture::new("blackout")?;
    let game = Killer(start_game(&fx)?);
    let dark = Arc::new(AtomicBool::new(true));
    let _supervisor = fake_supervisor(&fx.socket, game.0.id(), dark.clone())?;

    // Nothing is captured during blackout.
    let refused = fx.workshop(&["note", "--", "secret", "remark"]).await?;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("Privacy Blackout is active"));
    assert!(
        !fx.home
            .join(".local/state/trellis/workshop/projects")
            .exists()
    );

    // Capture once blackout is off, then start a slow worker and turn blackout back on.
    dark.store(false, Ordering::SeqCst);
    assert!(
        fx.workshop(&["note", "--", "jump", "floaty"])
            .await?
            .status
            .success()
    );
    fx.fake_claude("sleep 30\necho never")?;
    let flip = {
        let dark = dark.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            dark.store(true, Ordering::SeqCst);
        })
    };
    let started = std::time::Instant::now();
    let run = fx.workshop(&["run", "--once"]).await?;
    flip.await?;
    assert!(
        started.elapsed() < Duration::from_secs(25),
        "the worker was not stopped"
    );
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    // The remark is still queued for later, not marked failed.
    dark.store(false, Ordering::SeqCst);
    let status = String::from_utf8_lossy(&fx.workshop(&["status"]).await?.stdout).into_owned();
    assert!(status.contains("1 queued"), "{status}");
    assert!(!status.contains("failed"), "{status}");
    Ok(())
}

#[tokio::test]
async fn an_unknown_applications_remark_waits_unsorted_until_assigned() -> TestResult {
    let fx = Fixture::new("learn")?;
    // A process whose binary, directory and files say nothing about any project.
    let stranger = Killer(
        std::process::Command::new("/bin/sleep")
            .arg("120")
            .current_dir("/")
            .spawn()?,
    );
    let _supervisor = fake_supervisor(
        &fx.socket,
        stranger.0.id(),
        Arc::new(AtomicBool::new(false)),
    )?;
    let out = |o: &std::process::Output| String::from_utf8_lossy(&o.stdout).into_owned();
    let repo = fx.repo.display().to_string();

    // 1. Nothing identifies the project: the remark is kept, not refused or guessed.
    let unknown = fx.workshop(&["note", "--", "bass", "is", "muddy"]).await?;
    assert!(
        unknown.status.success(),
        "{}",
        String::from_utf8_lossy(&unknown.stderr)
    );
    assert!(
        out(&unknown).contains("kept as unsorted"),
        "{}",
        out(&unknown)
    );
    let status = out(&fx.workshop(&["status"]).await?);
    assert!(
        status.contains("unsorted  1 remark(s)") && status.contains("bass is muddy"),
        "{status}"
    );

    // 2. Assigning files it without teaching the application anything.
    let filed = fx.workshop(&["assign", &repo]).await?;
    assert!(
        filed.status.success(),
        "{}",
        String::from_utf8_lossy(&filed.stderr)
    );
    assert!(out(&filed).contains("filed 1 remark(s)"), "{}", out(&filed));
    let status = out(&fx.workshop(&["status"]).await?);
    assert!(!status.contains("unsorted"), "{status}");
    assert!(
        status.contains("1 queued") && status.contains("bass is muddy"),
        "{status}"
    );
    let again = fx.workshop(&["note", "--", "kick", "too", "loud"]).await?;
    assert!(out(&again).contains("kept as unsorted"), "{}", out(&again));

    // 3. `--remember` teaches it; unknown ids are refused.
    let bogus = fx.workshop(&["assign", &repo, "no-such-id"]).await?;
    assert!(!bogus.status.success());
    let remembered = fx.workshop(&["assign", "--remember", &repo]).await?;
    assert!(
        remembered.status.success(),
        "{}",
        String::from_utf8_lossy(&remembered.stderr)
    );
    let learned = fx
        .workshop(&["note", "--", "vocals", "too", "quiet"])
        .await?;
    assert!(out(&learned).contains("Learned"), "{}", out(&learned));

    // 4. Naming the project on a note still works and still teaches.
    let named = fx
        .workshop(&["note", "--project", &repo, "--", "hats", "are", "harsh"])
        .await?;
    assert!(
        named.status.success(),
        "{}",
        String::from_utf8_lossy(&named.stderr)
    );
    assert!(out(&named).contains("Explicit"), "{}", out(&named));
    Ok(())
}
