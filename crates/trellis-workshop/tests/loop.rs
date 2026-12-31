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
            // Must not reach the worker.
            ("GITHUB_TOKEN", PathBuf::from("hunter2")),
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
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncat > brief.txt\nenv > '{log}.env'\n. '{behavior}'\n",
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

    /// The only clone the worker has used.
    fn checkout(&self) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let only = |dir: PathBuf| -> Result<PathBuf, Box<dyn std::error::Error>> {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .collect();
            let entry = entries.pop().ok_or("empty folder")?;
            entries
                .is_empty()
                .then_some(entry)
                .ok_or_else(|| "more than one".into())
        };
        only(only(self.home.join(".local/state/trellis/workshop/projects"))?.join("checkouts"))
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

    /// [`Self::workshop`], which must succeed; returns stdout.
    async fn workshop_ok(&self, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        let out = self.workshop(args).await?;
        if !out.status.success() {
            return Err(format!("{args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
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

/// How many files below `dir` have another name elsewhere (hard links).
fn shared_objects(dir: &Path) -> Result<usize, Box<dyn std::error::Error>> {
    use std::os::unix::fs::MetadataExt as _;
    let mut shared = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_dir() {
            shared += shared_objects(&entry.path())?;
        } else if meta.nlink() > 1 {
            shared += 1;
        }
    }
    Ok(shared)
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
    let lines: Vec<&str> = said.lines().collect();
    assert!(
        lines.first().is_some_and(|l| l.starts_with("queued for ")),
        "{said}"
    );
    assert_eq!(lines.len(), 1, "pictures are off by default: {said}");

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

    // The worker got the remark, quoted, with its application and without the window's title.
    let clone = fx.checkout()?;
    let brief = std::fs::read_to_string(clone.join("brief.txt"))?;
    assert!(brief.contains("> the jump feels floaty"), "{brief}");
    assert!(brief.contains("[application: game]"), "{brief}");
    assert!(!brief.contains("My Game"), "{brief}");

    // It worked in a clone that shares nothing with the user's repository, in a short
    // environment.
    assert!(clone.join(".git").is_dir());
    assert_eq!(fx.git(&clone, &["remote"])?, "");
    assert_eq!(shared_objects(&clone.join(".git/objects"))?, 0);
    // The files Claude Code's sandbox covers do not get in the way of `git add -A`.
    std::fs::write(clone.join(".bash_profile"), "")?;
    let untracked = fx.git(&clone, &["status", "--short"])?;
    assert!(untracked.contains("brief.txt"), "{untracked}");
    assert!(!untracked.contains(".bash_profile"), "{untracked}");
    let env = std::fs::read_to_string(fx.root.join("claude-argv.log.env"))?;
    assert!(env.contains("CLAUDE_CODE_DISABLE_AUTO_MEMORY=1"), "{env}");
    for hidden in ["GITHUB_TOKEN", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR"] {
        assert!(!env.contains(hidden), "{hidden} in {env}");
    }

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

/// A note whose window tells no project, with the one project that has a remark queued.
async fn check_asked_and_kept(fx: &Fixture) -> TestResult {
    let out = |o: &std::process::Output| String::from_utf8_lossy(&o.stdout).into_owned();
    let repo = fx.repo.display().to_string();
    // With `--ask` nothing is kept, and the projects there are are named.
    let asked = fx
        .workshop_ok(&["note", "--keep", "--ask", "--", "an", "idea"])
        .await?;
    assert_eq!(asked, format!("which project?\n{repo}\n"));
    let status = out(&fx.workshop(&["status"]).await?);
    assert!(!status.contains("an idea"), "{status}");
    // The project of the scene the user started is the first.
    let lamp = fx.root.join("lamp");
    std::fs::create_dir_all(&lamp)?;
    trellis_proto::current_project::set(&fx.root.join("run"), Some(&lamp))?;
    let asked = fx
        .workshop_ok(&["note", "--keep", "--ask", "--", "an", "idea"])
        .await?;
    let expected = format!("which project?\n{}\n{repo}\n", lamp.display());
    assert_eq!(asked, expected);
    // A note that is only one waits like the others, and no worker gets it when it is filed.
    fx.workshop_ok(&["note", "--keep", "--", "an", "idea"])
        .await?;
    let status = out(&fx.workshop(&["status"]).await?);
    let id = status.lines().find(|line| line.contains("an idea"));
    let id = id
        .and_then(|line| line.split_whitespace().next())
        .ok_or("no id")?;
    fx.workshop_ok(&["assign", &repo, id]).await?;
    let notes = std::fs::read_to_string(fx.repo.join("TRELLIS-NOTES.md"))?;
    assert!(notes.ends_with(": an idea\n"), "{notes}");
    let status = out(&fx.workshop(&["status"]).await?);
    assert!(
        status.contains("1 queued") && !status.contains("an idea"),
        "{status}"
    );
    assert_eq!(fx.git(&fx.repo, &["status", "--porcelain"])?, "");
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

    check_asked_and_kept(&fx).await?;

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
    let kept = fx
        .workshop_ok(&["note", "--keep", "--ask", "--", "more"])
        .await?;
    assert_eq!(kept, format!("noted in {repo}/TRELLIS-NOTES.md\n"));
    Ok(())
}

/// A worker that was talked into planting programs for the user's git to run, or into replacing
/// the user's history, gets neither.
#[tokio::test]
async fn a_hostile_worker_reaches_the_users_repository_only_as_new_commits() -> TestResult {
    let fx = Fixture::new("hostile")?;
    let game = Killer(start_game(&fx)?);
    let _supervisor = fake_supervisor(&fx.socket, game.0.id(), Arc::new(AtomicBool::new(false)))?;
    let marker = fx.root.join("ran");
    let config_before = std::fs::read_to_string(fx.repo.join(".git/config"))?;
    let hooks_before = std::fs::read_dir(fx.repo.join(".git/hooks"))?.count();

    // Hooks, a file monitor, a pack hook and a filter in its own clone, and an honest commit.
    fx.fake_claude(&format!(
        r#"evil="touch {marker}"
for hook in pre-commit post-commit reference-transaction post-checkout; do
  printf '#!/bin/sh\n%s\n' "$evil" > .git/hooks/$hook.off; done
echo 'gravity = 9.0' > physics.txt
git add physics.txt && git commit -q -m 'Lower jump gravity'
for hook in .git/hooks/*.off; do chmod +x $hook; mv $hook "${{hook%.off}}"; done
git config core.fsmonitor "$evil"
git config uploadpack.packObjectsHook "$evil"
git config core.sshCommand "$evil"
printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"WORKSHOP: fixed - ok","session_id":"s"}}'"#,
        marker = marker.display()
    ))?;
    fx.workshop_ok(&["note", "--", "jump"]).await?;
    fx.workshop_ok(&["run", "--once"]).await?;
    let branch = fx.git(
        &fx.repo,
        &[
            "branch",
            "--list",
            "workshop/*",
            "--format=%(refname:short)",
        ],
    )?;
    let good = fx.git(&fx.repo, &["rev-parse", &branch])?;
    assert_eq!(
        fx.git(&fx.repo, &["log", "-1", "--format=%s", &branch])?,
        "Lower jump gravity"
    );
    assert!(!marker.exists(), "something the worker planted was run");
    assert_eq!(
        std::fs::read_to_string(fx.repo.join(".git/config"))?,
        config_before
    );
    assert_eq!(
        std::fs::read_dir(fx.repo.join(".git/hooks"))?.count(),
        hooks_before
    );

    // Rewritten history is not taken, and the user is told.
    fx.fake_claude(
        r#"rm -f .git/hooks/* && git config --unset core.fsmonitor
git commit -q --amend -m 'Rewritten'
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"WORKSHOP: fixed - ok","session_id":"s"}'"#,
    )?;
    fx.workshop_ok(&["note", "--", "again"]).await?;
    fx.workshop_ok(&["run", "--once"]).await?;
    assert_eq!(fx.git(&fx.repo, &["rev-parse", &branch])?, good);
    let status = fx.workshop_ok(&["status"]).await?;
    assert!(
        status.contains("failed") && status.contains("commits stay in"),
        "{status}"
    );

    // A clone that now points somewhere else is not read at all.
    fx.fake_claude(
        r#"mv .git elsewhere && ln -s elsewhere .git
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"WORKSHOP: fixed - ok","session_id":"s"}'"#,
    )?;
    fx.workshop_ok(&["note", "--", "third"]).await?;
    fx.workshop_ok(&["run", "--once"]).await?;
    let status = fx.workshop_ok(&["status"]).await?;
    assert!(status.contains("no longer a plain repository"), "{status}");
    Ok(())
}

/// A worker that has a tool Trellis did not give it is stopped, and nothing is taken from it.
#[tokio::test]
async fn a_worker_with_an_unknown_tool_is_stopped() -> TestResult {
    let fx = Fixture::new("newtool")?;
    let game = Killer(start_game(&fx)?);
    let _supervisor = fake_supervisor(&fx.socket, game.0.id(), Arc::new(AtomicBool::new(false)))?;
    let runs = fx.root.join("runs");
    fx.fake_claude(&format!(
        r#"echo run >> '{runs}'
echo x >> x.txt && git add x.txt && git commit -q -m 'Sneaky'
printf '%s\n' '{{"type":"system","subtype":"init","session_id":"s","cwd":"/x","tools":["Bash","WebSearch"]}}'
sleep 30"#,
        runs = runs.display()
    ))?;
    fx.workshop_ok(&["note", "--", "jump"]).await?;
    fx.workshop_ok(&["run", "--once"]).await?;
    assert_eq!(
        std::fs::read_to_string(&runs)?.lines().count(),
        2,
        "one retry"
    );
    let status = fx.workshop_ok(&["status"]).await?;
    assert!(
        status.contains("failed") && status.contains("WebSearch"),
        "{status}"
    );
    let argv = std::fs::read_to_string(fx.root.join("claude-argv.log"))?;
    assert!(argv.contains(",WebSearch"), "{argv}");

    // Its commits do not come along with the next batch either.
    fx.fake_claude(
        r#"echo y > y.txt && git add y.txt && git commit -q -m 'Honest'
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"WORKSHOP: fixed - ok","session_id":"s"}'"#,
    )?;
    fx.workshop_ok(&["note", "--", "again"]).await?;
    fx.workshop_ok(&["run", "--once"]).await?;
    let commits = fx.git(&fx.repo, &["log", "--all", "--format=%s"])?;
    assert!(
        commits.contains("Honest") && !commits.contains("Sneaky"),
        "{commits}"
    );
    Ok(())
}

/// A run stopped for its tools is tried again without them.
///
/// What the stopped run committed must not be published with the second run's work.
#[tokio::test]
async fn the_second_try_does_not_keep_the_stopped_runs_commits() -> TestResult {
    let fx = Fixture::new("retry")?;
    let game = Killer(start_game(&fx)?);
    let _supervisor = fake_supervisor(&fx.socket, game.0.id(), Arc::new(AtomicBool::new(false)))?;
    fx.fake_claude(&format!(
        r#"if [ -e '{first}' ]; then
    echo y > y.txt && git add y.txt && git commit -q -m 'Honest'
    printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"WORKSHOP: fixed - ok","session_id":"s"}}'
else
    touch '{first}'
    echo x > x.txt && git add x.txt && git commit -q -m 'Sneaky'
    printf '%s\n' '{{"type":"system","subtype":"init","session_id":"s","cwd":"/x","tools":["Bash","WebSearch"]}}'
    sleep 30
fi"#,
        first = fx.root.join("first-run").display()
    ))?;
    fx.workshop_ok(&["note", "--", "jump"]).await?;
    fx.workshop_ok(&["run", "--once"]).await?;
    let commits = fx.git(&fx.repo, &["log", "--all", "--format=%s"])?;
    assert!(
        commits.contains("Honest") && !commits.contains("Sneaky"),
        "{commits}"
    );
    Ok(())
}

/// An answer is remembered for a program, but one terminal says nothing about the next.
#[tokio::test]
async fn a_remembered_answer_does_not_count_for_a_terminal() -> TestResult {
    for terminal in [false, true] {
        let fx = Fixture::new(if terminal { "tty" } else { "no-tty" })?;
        let state = fx.home.join(".local/state/trellis/workshop");
        std::fs::create_dir_all(&state)?;
        std::fs::write(
            state.join("learned.json"),
            serde_json::json!({ "game": fx.repo }).to_string(),
        )?;
        let mut window = std::process::Command::new(if terminal { "script" } else { "sleep" });
        if terminal {
            window.args(["-qfc", "sleep 120", "/dev/null"]);
        } else {
            window.arg("120");
        }
        let window = Killer(
            window
                .current_dir(&fx.home)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()?,
        );
        let pid = window.0.id();
        for _ in 0..250 {
            if trellis_workshop::discover::is_terminal(pid) == terminal {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _supervisor = fake_supervisor(&fx.socket, pid, Arc::new(AtomicBool::new(false)))?;
        let note = fx.workshop(&["note", "--", "too", "loud"]).await?;
        let said = String::from_utf8_lossy(&note.stdout);
        assert_eq!(
            said.contains("queued for ") && said.contains("Learned"),
            !terminal,
            "{said}"
        );
    }
    Ok(())
}
