//! Records the GIF at the top of the README: the AI making desktop widgets.
//!
//! `scripts/record-demo.sh` builds everything, runs this and makes the GIF. What happens in it is
//! in [`storyboard`].
//!
//! # What is real
//! Everything on the screen: Trellis's own programs from this source, `foot`, and the answers of
//! the real `claude`, signed in as usual. Only waiting is shown faster ([`reel`]). `--rehearse`
//! puts [`stand_in`] in place of `claude`, to try out a storyboard without asking anything.
//!
//! # What keeps it apart from your desktop
//! The program starts itself again with an empty environment, in a new folder in `/tmp` that has
//! its own home, settings, state and sockets, and with D-Bus addresses that lead nowhere. So the
//! recording cannot reach your session, and nothing of yours can be in the picture or in what
//! the AI is told. The one exception: `claude` is started with your real `HOME`, because that is
//! where its login is. `trellis-ai` keeps your Claude settings, files and memory out of it, as
//! always. Claude Code saves its transcript in your `~/.claude/projects`, under the name of the
//! folder in `/tmp`.

mod desk;
mod reel;
mod stand_in;
mod storyboard;

use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use clap::Parser;
use trellis_test_support::install_executable;

use desk::{Desk, quoted};

/// Any error, for a program that only has to say what went wrong.
type AnyError = Box<dyn std::error::Error>;

/// The settings of the recorded desktop. The terminal floats, so that it leaves room for widgets.
const SETTINGS: &str = r#"[ai]
providers = ["claude"]

[ai.voice]
enabled = false

[[rules]]
name = "terminal"
app_id_regex = "^foot$"
floating = true
"#;

/// A terminal that shows no user, host or folder names, and says none in its title.
const TERMINAL: &str = "\
shell=/bin/bash
title=Terminal
locked-title=yes
font=monospace:pixelsize=14
pad=12x10

[colors-dark]
background=1c201d
foreground=e6ebe4
regular2=7ea87b
";
const PROMPT: &str = r"PROMPT_COMMAND=
HISTFILE=
PS1='\[\e[32m\]>\[\e[0m\] '
";

/// Records the demo of the README.
#[derive(Debug, Parser)]
struct Cli {
    /// Where the pictures and their list go. The folder must not exist.
    #[arg(long, default_value = "target/readme-demo")]
    out: PathBuf,
    /// Trellis's programs (default: the build folder this program is in).
    #[arg(long)]
    programs: Option<PathBuf>,
    /// Use a stand-in for the AI.
    #[arg(long)]
    rehearse: bool,
    /// Set when it has started itself in the folder of the recorded desktop.
    #[arg(long, hide = true)]
    inside: Option<PathBuf>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.split_first() {
        Some((first, rest)) if first == "stand-in" => stand_in::answer(rest),
        _ => run(&Cli::parse()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "readme_demo: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> Result<(), AnyError> {
    let me = std::env::current_exe()?;
    // target/debug/examples/readme_demo
    let built = me
        .parent()
        .and_then(Path::parent)
        .ok_or("no build folder")?;
    let programs = cli.programs.as_deref().unwrap_or(built).canonicalize()?;
    if let Some(dir) = &cli.inside {
        let mut desk = Desk::start(dir, &programs, &cli.out)?;
        storyboard::play(&mut desk)?;
        let summary = desk.reel.finish()?;
        write!(std::io::stdout(), "{summary}")?;
        return Ok(());
    }

    std::fs::create_dir_all(&cli.out)?;
    let out = cli.out.canonicalize()?;
    if out.join("raw").exists() {
        return Err(format!("{} already has a recording", out.display()).into());
    }
    let dir = PathBuf::from(format!("/tmp/trellis-demo-{}", std::process::id()));
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let played = furnish(&dir, &programs, &me, cli.rehearse).and_then(|()| {
        let status = Command::new(&me)
            .args(["--inside".as_ref(), dir.as_os_str()])
            .args(["--out".as_ref(), out.as_os_str()])
            .args(["--programs".as_ref(), programs.as_os_str()])
            .env_clear()
            .envs(environment(&dir))
            .current_dir(dir.join("home"))
            .status()?;
        status
            .success()
            .then_some(())
            .ok_or_else(|| "no recording".into())
    });
    // What the AI wrote, to compare with the picture.
    let _ = std::fs::copy(dir.join("data/trellis/tools.db"), out.join("tools.db"));
    let _ = std::fs::remove_dir_all(&dir);
    played
}

/// Everything the recorded desktop's programs find in their environment.
fn environment(dir: &Path) -> Vec<(&'static str, String)> {
    let at = |name: &str| dir.join(name).display().to_string();
    let nowhere = format!("unix:path={}", at("no-bus"));
    vec![
        ("HOME", at("home")),
        ("PATH", format!("{}:/usr/bin:/bin", at("bin"))),
        ("XDG_RUNTIME_DIR", at("run")),
        ("XDG_CONFIG_HOME", at("config")),
        ("XDG_STATE_HOME", at("state")),
        ("XDG_DATA_HOME", at("data")),
        ("XDG_CACHE_HOME", at("cache")),
        ("DBUS_SESSION_BUS_ADDRESS", nowhere.clone()),
        ("DBUS_SYSTEM_BUS_ADDRESS", nowhere),
        ("LANG", "C.UTF-8".to_owned()),
        ("TZ", "UTC".to_owned()),
        ("RUST_LOG", "warn".to_owned()),
    ]
}

/// Fills `dir`: folders, settings, the note in the terminal, and the programs on its `PATH`.
fn furnish(dir: &Path, programs: &Path, me: &Path, rehearse: bool) -> Result<(), AnyError> {
    for name in [
        "home",
        "bin",
        "run",
        "config/trellis",
        "config/foot",
        "state",
        "data",
        "cache",
    ] {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir.join(name))?;
    }
    std::fs::write(dir.join("config/trellis/trellis.toml"), SETTINGS)?;
    std::fs::write(dir.join("config/foot/foot.ini"), TERMINAL)?;
    std::fs::write(dir.join("home/.bashrc"), PROMPT)?;
    let (note, text) = storyboard::NOTE;
    std::fs::write(dir.join("home").join(note), text)?;
    symlink(
        programs.join("trellis-conjure"),
        dir.join("bin/trellis-conjure"),
    )?;

    let claude = if rehearse {
        format!("exec {} stand-in \"$@\"", quoted(me))
    } else {
        let home = std::env::var_os("HOME").ok_or("no HOME")?;
        let path = std::env::var_os("PATH").unwrap_or_default();
        let claude = std::env::split_paths(&path)
            .map(|folder| folder.join("claude"))
            .find(|program| program.is_file())
            .ok_or("claude is not installed")?;
        format!(
            "HOME={} exec {} \"$@\"",
            quoted(Path::new(&home)),
            quoted(&claude)
        )
    };
    let script = format!("#!/bin/sh\n{claude}\n");
    install_executable(&dir.join("bin/claude"), script.as_bytes())?;
    Ok(())
}
