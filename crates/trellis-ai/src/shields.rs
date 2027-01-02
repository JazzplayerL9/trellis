//! What each of the AI's programs can reach on this computer ([`trellis_sandbox::shield`]).
//!
//! What the AI may do is decided by its tools and the user's answers. This is the wall behind
//! that: if a tool, a provider's program or a page that talked the model into something goes
//! wrong, keys, password stores and the cookies of browsers still cannot be opened, nor can the
//! sockets through which other programs would do it (the session bus, key agents, terminals).
//!
//! | program | its own | sockets |
//! |---|---|---|
//! | Claude Code | its conversations here; reads its sign-in and `~/.claude.json` | the desktop tools' |
//! | Claude Code in a workshop chat | the same | that of its server |
//! | Claude Code, searching the web | the same | none |
//! | agy | `~/.gemini`; reads its workspace | the desktop tools', for web lookups |
//! | the local model's desktop tools | – | the desktop tools' |
//!
//! Each has a folder of its own for temporary files in place of `/tmp`. The desktop tools also get
//! the user's widgets and fonts. None can read the folder with the conversations of the others, and
//! nothing that looks like a password or a key is left in their environment.
//! The server of a workshop chat is not shielded, as it starts the user's own programs, such as
//! CAD: [`crate::outside`].
//!
//! # What follows from that
//! - **Claude Code sees its sign-in and the conversations of this folder, not the rest of
//!   `~/.claude`**: neither the user's other conversations nor the settings and hooks there, which
//!   the user's own Claude Code would follow.
//! - **It may change neither its sign-in nor `~/.claude.json`.** The sign-in is renewed before,
//!   outside the shield ([`crate::claude_sign_in`]). Into the other it would write without its
//!   lock, as the user's own Claude Code may be doing as well. It works without.
//! - **No right may be given on the home folder itself**, not even to make folders for locks: the
//!   right to make and remove folders is one to rename them, and `~/.ssh` under a harmless name
//!   would be granted at the next start.
//! - **agy cannot ask the password store.** If its sign-in is there, it is not signed in here.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use trellis_proto::claude_cli::{config_dir, conversations_dir};
use trellis_proto::runtime_paths::runtime_base_dir;
use trellis_proto::xdg::{BaseDir, base_dir, trellis_path};
use trellis_sandbox::shield::{Held, Shield};

use crate::claude_sign_in::{self, SignIn};
use crate::provider::DesktopServer;

/// Where temporary files go, for the usual name and Claude Code's own.
const TEMPORARY: [&str; 2] = ["TMPDIR", "CLAUDE_CODE_TMPDIR"];

/// The arguments of the desktop server that name a socket.
const SOCKET_ARGS: [&str; 2] = ["--supervisor-socket", "--capture-socket"];

/// Places in the home folder where tools that manage versions put programs.
const VERSION_MANAGERS: [&str; 7] = [
    ".nvm",
    ".volta",
    ".asdf",
    ".local/share/mise",
    ".local/share/fnm",
    ".local/share/claude",
    ".nix-profile",
];

/// A shield, and where the program behind it keeps temporary files, which go with this.
#[derive(Debug)]
pub struct AiShield {
    shield: Shield,
    temporary: PathBuf,
    /// Folders it may write in, made if they are not there: what does not exist cannot be
    /// granted.
    own: Vec<PathBuf>,
    sign_in: Option<SignIn>,
}

impl AiShield {
    /// For `program`, with its temporary files in `temporary`, a folder for nothing else.
    fn new(program: &Path, temporary: PathBuf) -> Self {
        // Without a name for it a program asks the list of users, and finds that closed.
        let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
        let home = home.map_or_else(|| PathBuf::from("/nonexistent"), PathBuf::from);
        let mut all = Self {
            shield: Shield {
                run: VERSION_MANAGERS.map(|place| home.join(place)).into(),
                home,
                ..Shield::default()
            },
            own: vec![temporary.clone()],
            temporary,
            sign_in: None,
        };
        all.may_run(program);
        all
    }

    /// For Claude Code working in `cwd`, with the `desktop` tools if it has them.
    #[must_use]
    pub fn claude(
        program: &Path,
        cwd: &Path,
        temporary: PathBuf,
        desktop: Option<&DesktopServer>,
    ) -> Self {
        let mut all = Self::new(program, temporary);
        if let Some(config) = config_dir(|name| std::env::var_os(name)) {
            // Claude Code names the folder after the real place, which has to be there for that.
            let _ = std::fs::create_dir_all(cwd);
            let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
            let kept = conversations_dir(&config, &cwd.to_string_lossy());
            all.own.push(kept);
            let file = config.join(claude_sign_in::FILE);
            all.shield.read.push(file.clone());
            all.sign_in = Some(SignIn {
                claude: program.to_path_buf(),
                file,
            });
        }
        all.shield.read.push(all.shield.home.join(".claude.json"));
        if let Some(desktop) = desktop {
            all.add_desktop(desktop);
        }
        all
    }

    /// The same, and it may start `relay` and connect to `socket` with it.
    #[must_use]
    pub fn with_relay(mut self, relay: &Path, socket: &Path) -> Self {
        self.may_run(relay);
        self.shield.sockets.push(socket.to_path_buf());
        self
    }

    /// For `agy`, which works in `workspace`, with its `web` server and that one's arguments.
    #[must_use]
    pub fn gemini(
        program: &Path,
        temporary: PathBuf,
        workspace: &Path,
        web: Option<(&Path, &[String])>,
    ) -> Self {
        let mut all = Self::new(program, temporary);
        all.own.push(all.shield.home.join(".gemini"));
        all.shield.read.push(workspace.to_path_buf());
        if let Some((server, args)) = web {
            all.may_run(server);
            all.shield.sockets.extend(sockets_in(args));
        }
        all
    }

    /// For the `desktop` tools on their own.
    #[must_use]
    pub fn tools(desktop: &DesktopServer, temporary: PathBuf) -> Self {
        let mut all = Self::new(&desktop.program, temporary);
        all.add_desktop(desktop);
        all
    }

    /// Lets it run `program` and what is next to it. Only the program itself, if it is in a
    /// place like the home folder.
    fn may_run(&mut self, program: &Path) {
        for file in files_of(program) {
            let folder = folder_of(&file).filter(|dir| !self.shield.opens_private(dir));
            let place = folder.map_or_else(|| file.clone(), Path::to_path_buf);
            self.shield.run.push(place);
        }
    }

    fn add_desktop(&mut self, desktop: &DesktopServer) {
        self.may_run(&desktop.program);
        let shield = &mut self.shield;
        shield.sockets.extend(sockets_in(&desktop.args));
        // The widgets: where they are kept, tried out and drawn.
        self.own.extend(
            [
                base_dir(BaseDir::Data).map(|dir| dir.join("trellis")),
                trellis_path(BaseDir::Config, "sprouts"),
                trellis_path(BaseDir::State, "sandboxes"),
            ]
            .into_iter()
            .flatten(),
        );
        let fonts = [
            base_dir(BaseDir::Data).map(|dir| dir.join("fonts")),
            base_dir(BaseDir::Config).map(|dir| dir.join("fontconfig")),
            Some(shield.home.join(".fonts")),
            Some(shield.home.join(".cache/fontconfig")),
        ];
        shield.read.extend(fonts.into_iter().flatten());
        if let Ok(runtime) = runtime_base_dir() {
            // Its list of tools, and which widgets are on the screen.
            shield.read.push(runtime.join("trellis"));
            let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_default();
            let display = Path::new(&display).file_name().unwrap_or_default();
            for kind in ["lock", "hidden"] {
                let mut name = display.to_os_string();
                name.push(format!(".widgets.{kind}"));
                shield.write.push(runtime.join(name));
            }
        }
    }

    /// What to set in the environment of the program.
    pub fn env(&self) -> impl Iterator<Item = (&'static OsStr, OsString)> {
        TEMPORARY
            .map(|name| (OsStr::new(name), self.temporary.clone().into_os_string()))
            .into_iter()
    }

    /// Starts a program with `start`, shielded.
    ///
    /// # Errors
    /// That of `start`, or why there can be no shield; then it was not called.
    pub fn start<T: Send>(&self, start: impl FnOnce() -> io::Result<T> + Send) -> io::Result<T> {
        // What a run that was killed has left.
        self.forget_temporary();
        if let Some(sign_in) = &self.sign_in {
            sign_in.renew_if_needed();
        }
        let mut shield = self.shield.clone();
        shield.write.extend(self.own.iter().cloned());
        shield.validate().map_err(io::Error::other)?;
        for own in &self.own {
            std::fs::create_dir_all(own)?;
        }
        let (started, held) = shield.start(start).map_err(io::Error::other)?;
        if held == Held::Files {
            tracing::warn!(
                "this kernel is older than Linux 7.1: the AI's programs cannot open private \
                 files, but nothing keeps them from other programs' sockets"
            );
        }
        started
    }

    fn forget_temporary(&self) {
        let _ = std::fs::remove_dir_all(&self.temporary);
    }
}

impl Drop for AiShield {
    fn drop(&mut self) {
        self.forget_temporary();
    }
}

/// The names in this process's environment that the AI's programs do not get.
#[must_use]
pub fn secrets_in_environment() -> Vec<OsString> {
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| is_secret(&name.to_string_lossy()))
        .collect()
}

/// Whether the variable `name` leads to a password or key that is not the AI services' own.
fn is_secret(name: &str) -> bool {
    const THEIRS: [&str; 5] = ["ANTHROPIC_", "CLAUDE_", "GEMINI_", "GOOGLE_", "AWS_"];
    const PARTS: [&str; 10] = [
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "PASSPHRASE",
        "_KEY",
        "_AUTH",
        "_PAT",
        "DATABASE_URL",
        "CREDENTIAL",
    ];
    const AGENTS: [&str; 5] = [
        "SSH_AUTH_SOCK",
        "GPG_AGENT_INFO",
        "DBUS_SESSION_BUS_ADDRESS",
        "KEYRING_CONTROL",
        "KUBECONFIG",
    ];
    let name = name.to_ascii_uppercase();
    AGENTS.contains(&name.as_str())
        || (PARTS.iter().any(|part| name.contains(part))
            && !THEIRS.iter().any(|theirs| name.starts_with(theirs)))
}

/// The sockets that the arguments of the desktop server name.
fn sockets_in(args: &[String]) -> impl Iterator<Item = PathBuf> {
    args.iter()
        .zip(args.iter().skip(1))
        .filter(|(name, _)| SOCKET_ARGS.contains(&name.as_str()))
        .map(|(_, socket)| socket.into())
}

/// Where the parts of the program `file` are: its folder, or for one from `npm` the folder with
/// all packages.
fn folder_of(file: &Path) -> Option<&Path> {
    let packages = |dir: &&Path| dir.file_name() == Some(OsStr::new("node_modules"));
    file.ancestors().find(packages).or_else(|| file.parent())
}

/// The file that `program` is, and the one a link there leads to.
fn files_of(program: &Path) -> Vec<PathBuf> {
    let found = if program.components().count() > 1 {
        Some(program.to_path_buf())
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .map(|dir| dir.join(program))
            .find(|file| file.is_file())
    };
    let real = found.as_ref().and_then(|file| file.canonicalize().ok());
    [found, real]
        .into_iter()
        .flatten()
        .filter(|file| file.is_absolute())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_of_others_are_left_out_of_the_environment() {
        for name in [
            "GITHUB_TOKEN",
            "gh_token",
            "DB_PASSWORD",
            "OPENAI_API_KEY",
            "KUBECONFIG",
            "GITHUB_PAT",
            "SSH_AUTH_SOCK",
            "DBUS_SESSION_BUS_ADDRESS",
        ] {
            assert!(is_secret(name), "{name}");
        }
        for name in [
            "PATH",
            "HOME",
            "ANTHROPIC_API_KEY",
            "LANG",
            "XDG_RUNTIME_DIR",
        ] {
            assert!(!is_secret(name), "{name}");
        }
    }

    #[test]
    fn a_program_may_run_what_belongs_to_it() {
        for (file, folder) in [
            ("/home/a/.local/bin/claude", "/home/a/.local/bin"),
            (
                "/home/a/.npm/lib/node_modules/@anthropic-ai/claude-code/cli.js",
                "/home/a/.npm/lib/node_modules",
            ),
        ] {
            assert_eq!(folder_of(Path::new(file)), Some(Path::new(folder)));
        }
        // Next to the keys, only the program itself.
        let mut shield = AiShield::new(Path::new("/usr/bin/true"), "/nonexistent/tmp".into());
        shield.shield.home = "/nonexistent/home".into();
        shield.may_run(Path::new("/nonexistent/home/claude"));
        let last = shield.shield.run.last();
        assert_eq!(last, Some(&PathBuf::from("/nonexistent/home/claude")));
    }
}
