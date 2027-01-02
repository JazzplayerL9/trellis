//! Terminal programs and reloads, end to end on an isolated headless server:
//! 1. a `Terminal=true` program picked in the launcher (the real `j4-dmenu-desktop` and
//!    `foot`, a stand-in `bemenu` and `shpool`) runs in a Trellis shpool session with its
//!    arguments intact, is saved for the reload, and ends with its window and vice versa;
//! 2. a program in a terminal without a session is reported before a reload and never run
//!    again by it;
//! 3. the `trellis-reload` script passes on the compositor's refusal.
//!
//! 1 and 2 are skipped where `foot` or `j4-dmenu-desktop` is not installed. Nothing here talks
//! to the host's `shpool`, Wayland socket or session bus.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use trellis_comp::HeadlessWaylandServer;
use trellis_comp::launcher::{Tools, has_option, plan_launcher};
use trellis_comp::reload::{take_reload_request, trigger_path};
use trellis_comp::reload_guard::{ReloadReply, ReloadRequest, write_reply};
use trellis_proto::TrellisConfig;
use trellis_proto::programs::program_on_path;
use trellis_proto::terminals::Terminal;
use trellis_test_support::{install_executable, install_file};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A private directory with a `bin` full of stand-ins, removed on drop.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> std::io::Result<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("trellis-{name}-{}-{n}", std::process::id()));
        for sub in ["bin", "home", "run", "data/applications"] {
            std::fs::create_dir_all(dir.join(sub))?;
        }
        trellis_proto::runtime_paths::ensure_private_dir(&dir.join("run"))?;
        Ok(Self(dir))
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn script(&self, name: &str, body: &str) -> std::io::Result<()> {
        let text = format!(
            "#!/bin/sh\n{}",
            body.replace("@DIR@", &self.0.to_string_lossy())
        );
        install_executable(&self.path("bin").join(name), text.as_bytes())
    }

    fn path_var(&self) -> String {
        format!("{}:/usr/bin:/bin", self.path("bin").display())
    }

    /// `argv` in a clean environment that only knows this sandbox and `server`.
    fn command(&self, argv: &[String], server: &HeadlessWaylandServer) -> Result<Command, String> {
        let (program, rest) = argv.split_first().ok_or("empty argv")?;
        let mut cmd = Command::new(program);
        cmd.args(rest)
            .env_clear()
            .env("PATH", self.path_var())
            .env("HOME", self.path("home"))
            .env("SHELL", "/bin/sh")
            .env("LANG", "C.UTF-8")
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_DATA_DIRS", self.path("none"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .env("WAYLAND_DISPLAY", server.socket_path())
            .stdin(Stdio::null());
        Ok(cmd)
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path(rel)).unwrap_or_default()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A child process ended on drop.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(
    server: &mut HeadlessWaylandServer,
    what: &str,
    mut done: impl FnMut(&HeadlessWaylandServer) -> bool,
) -> TestResult {
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        server.pump_once()?;
        if done(server) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(format!("timed out waiting for {what}").into())
}

#[allow(clippy::print_stderr, reason = "a skipped test must say so")]
fn missing(programs: &[&str]) -> bool {
    let path = std::env::var_os("PATH");
    let absent = programs
        .iter()
        .find(|p| !program_on_path(p, path.as_deref()));
    if let Some(program) = absent {
        eprintln!("skipped: `{program}` is not installed");
    }
    absent.is_some()
}

fn server(sandbox: &Sandbox) -> Result<HeadlessWaylandServer, Box<dyn std::error::Error>> {
    Ok(HeadlessWaylandServer::bind_in_dir(
        &sandbox.path("run"),
        "wayland-trellis-term-0",
        TrellisConfig::default(),
        1280,
        800,
    )?)
}

/// The launcher setup: an application `Odd` whose arguments would do damage in a shell.
fn install_launcher(sandbox: &Sandbox) -> TestResult {
    install_file(
        Path::new(env!("CARGO_BIN_EXE_trellis-comp")),
        &sandbox.path("bin/trellis-comp"),
    )?;
    sandbox.script("bemenu", "head -n 1\n")?;
    // As `trellis-shell --exec-app` does.
    sandbox.script("trellis-shell", "shift\nexec \"$@\"\n")?;
    // Splits `--cmd` like shpool: only quotes and backslashes are special in what it is given.
    sandbox.script(
        "shpool",
        concat!(
            "echo \"$*\" >> @DIR@/shpool.log\n",
            "[ \"$1\" = --config-file ] && shift 2\n",
            "[ \"$1\" = attach ] || exit 0\n",
            "while [ \"$1\" != --cmd ]; do shift; done\n",
            "eval \"set -- $2\"\n",
            "exec \"$@\"\n",
        ),
    )?;
    sandbox.script(
        "oddprog",
        concat!(
            "for a in \"$@\"; do printf '<%s>' \"$a\"; done > @DIR@/args.tmp\n",
            "mv @DIR@/args.tmp @DIR@/args\n",
            "while [ ! -e @DIR@/stop ]; do sleep 0.05; done\n",
        ),
    )?;
    std::fs::write(
        sandbox.path("data/applications/odd.desktop"),
        concat!(
            "[Desktop Entry]\nType=Application\nName=Odd\nTerminal=true\n",
            "Exec=oddprog \"a b\" \"\\\\$(touch pwned)\" \"; touch pwned\" \"it's\"\n",
        ),
    )?;
    Ok(())
}

/// Picks `Odd` in the launcher and returns the terminal's process and session.
fn launch_odd(
    sandbox: &Sandbox,
    server: &mut HeadlessWaylandServer,
) -> Result<(u32, String), Box<dyn std::error::Error>> {
    let path = sandbox.path_var();
    let tools = Tools {
        terminal: Terminal::new("foot"),
        on_path: &|p| program_on_path(p, Some(path.as_ref())),
        knows: &has_option,
    };
    let plan = plan_launcher(&TrellisConfig::default(), None, true, &tools);
    let mut child = Running(
        sandbox
            .command(&plan.argv, server)?
            .current_dir(sandbox.path("home"))
            .spawn()?,
    );
    wait_for(server, "the program's window", |s| {
        s.wm_state().windows.len() == 1 && s.terminal_session(child.0.id()).is_some()
    })?;
    let pid = child.0.id();
    let session = server.terminal_session(pid).ok_or("no session")?.to_owned();
    // Reaps it once it exits; every step from the launcher to `foot` was an `exec`.
    std::thread::spawn(move || {
        let _ = child.0.wait();
    });
    Ok((pid, session))
}

#[test]
fn a_launched_terminal_program_gets_a_session_that_ends_with_it() -> TestResult {
    if missing(&["foot", "j4-dmenu-desktop"]) {
        return Ok(());
    }
    let sandbox = Sandbox::new("term-app")?;
    install_launcher(&sandbox)?;
    let mut server = server(&sandbox)?;
    server.set_session_program(sandbox.path("bin/shpool"));

    let (_, session) = launch_odd(&sandbox, &mut server)?;
    wait_for(&mut server, "the program", |_| {
        sandbox.path("args").exists()
    })?;
    assert_eq!(
        sandbox.read("args"),
        "<a b><$(touch pwned)><; touch pwned><it's>"
    );
    assert!(!sandbox.path("home/pwned").exists());
    // The terminal knows its session, see `shpool_config`.
    assert!(
        sandbox
            .read("shpool.log")
            .contains("/run/trellis/shpool.toml attach ")
    );
    assert!(
        sandbox
            .read("run/trellis/shpool.toml")
            .contains("DBUS_SESSION_BUS_ADDRESS")
    );
    // A reload reattaches it, so nothing would be lost.
    assert_eq!(server.reload_losses(), Vec::<String>::new());
    let saved = server.build_reload_checkpoint();
    assert_eq!(
        saved
            .terminals
            .iter()
            .map(|t| t.session.as_deref())
            .collect::<Vec<_>>(),
        [Some(session.as_str())]
    );
    // With its title, which the program inside will not set again.
    let title = server.wm_state().windows.first().map(|w| w.title.clone());
    assert!(title.is_some());
    assert_eq!(
        saved.terminals.first().map(|t| t.title.clone()),
        title.map(Some)
    );
    assert_eq!(saved.apps, []);

    // The program exits: its window and session end.
    std::fs::write(sandbox.path("stop"), "")?;
    let killed = format!("kill {session}\n");
    wait_for(&mut server, "the end of the program", |s| {
        s.wm_state().windows.is_empty() && sandbox.read("shpool.log").contains(&killed)
    })?;

    // The user closes the window: the session ends too.
    std::fs::remove_file(sandbox.path("stop"))?;
    let (pid, second) = launch_odd(&sandbox, &mut server)?;
    assert_ne!(second, session);
    let window = server.wm_state().windows.first().map(|w| w.id);
    assert!(server.request_close(window.ok_or("no window")?));
    let killed = format!("kill {second}\n");
    wait_for(&mut server, "the closed terminal's session to end", |_| {
        sandbox.read("shpool.log").contains(&killed)
    })?;
    assert_eq!(server.terminal_session(pid), None);
    std::fs::write(sandbox.path("stop"), "")?;
    Ok(())
}

#[test]
fn a_program_without_a_session_is_reported_and_not_run_again() -> TestResult {
    if missing(&["foot"]) {
        return Ok(());
    }
    let sandbox = Sandbox::new("term-loss")?;
    let mut server = server(&sandbox)?;
    let argv = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    let shell = argv(&["foot", "sh"]);
    let _shell = Running(sandbox.command(&shell, &server)?.spawn()?);
    wait_for(&mut server, "the shell", |s| {
        s.wm_state().windows.len() == 1
    })?;
    assert_eq!(
        server.reload_losses(),
        Vec::<String>::new(),
        "an idle shell"
    );

    // With its own `app_id` it is not even recognizable as a terminal by that.
    let busy = argv(&["foot", "-a", "custom", "-e", "sleep", "60"]);
    let _busy = Running(sandbox.command(&busy, &server)?.spawn()?);
    wait_for(&mut server, "the program", |s| {
        s.wm_state().windows.len() == 2 && !s.reload_losses().is_empty()
    })?;
    assert_eq!(server.reload_losses(), ["sleep (in a terminal on tag 1)"]);
    let saved = server.build_reload_checkpoint();
    assert_eq!(saved.terminals.len(), 1);
    let relaunched: Vec<_> = saved.apps.iter().map(|a| a.argv.clone()).collect();
    assert_eq!(relaunched, [argv(&["foot"])], "without its command");
    Ok(())
}

/// Runs the script as after an upgrade, answering its request with `reply`.
fn run_reload_script(
    sandbox: &Sandbox,
    args: &[&str],
    reply: ReloadReply<'_>,
) -> Result<(ReloadRequest, std::process::Output), Box<dyn std::error::Error>> {
    let run = sandbox.path("run");
    let child = Command::new("/bin/sh")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../systemd/trellis-reload"
        ))
        .args(args)
        .env("PATH", sandbox.path_var())
        .env("XDG_RUNTIME_DIR", &run)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let end = Instant::now() + Duration::from_secs(10);
    let request = loop {
        if trigger_path(&run).exists()
            && let Some(request) = take_reload_request(&run)
        {
            break request;
        }
        if Instant::now() > end {
            return Err("the script requested nothing".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    write_reply(&run, reply)?;
    Ok((request, child.wait_with_output()?))
}

#[test]
fn the_reload_script_names_what_would_be_lost() -> TestResult {
    let sandbox = Sandbox::new("reload-script")?;
    // The running compositor's binary was replaced; never look at the host's processes.
    sandbox.script("pgrep", "echo 1\n")?;
    sandbox.script("readlink", "echo '/usr/bin/trellis-comp (deleted)'\n")?;
    sandbox.script("systemctl", "exit 1\n")?;

    let losses = ["btop (in a terminal on tag 2)".to_owned()];
    let (request, out) = run_reload_script(&sandbox, &[], ReloadReply::Refused(&losses))?;
    assert_eq!(request, ReloadRequest::Script { force: false });
    assert_eq!(out.status.code(), Some(3));
    let told = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(told.contains("  btop (in a terminal on tag 2)\n"), "{told}");
    assert!(told.contains("trellis-reload --force"), "{told}");

    let (request, out) = run_reload_script(&sandbox, &["--force"], ReloadReply::Reloading)?;
    assert_eq!(request, ReloadRequest::Script { force: true });
    assert!(out.status.success());

    let (_, out) = run_reload_script(&sandbox, &[], ReloadReply::Locked)?;
    assert_eq!(out.status.code(), Some(3));
    Ok(())
}
