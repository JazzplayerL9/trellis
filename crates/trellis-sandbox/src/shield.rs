//! A looser boundary for programs of somebody else that have to work on the user's own account.
//!
//! [`crate::SandboxPolicy`] is for helpers that need nothing of the user's. An AI program such as
//! Claude Code needs its own sign-in, the network, and a place to write. What it must never reach
//! is everything else in the home folder: keys, password stores, the cookies of browsers. So this
//! also allows and does not forbid: what is not named here cannot be opened, whatever is added to
//! a home folder later.
//!
//! There are two walls. The first is the kernel's (Landlock): only what was granted can be opened,
//! by the real file, so links do not help. The second is [`PRIVATE`]: a grant that would open one
//! of those places is an error, so a wrong setting cannot make a hole.
//!
//! # Only what is started, not who starts it
//! Landlock binds the thread that asks for it, and every process that thread starts, for good.
//! [`Shield::start`] does that in a thread of its own, which ends right after. The caller stays as
//! it was, and no launcher has to be installed.
//!
//! # Older kernels
//! Before Linux 7.1 (Landlock 9) the sockets of other programs are not held ([`Held::Files`]), and
//! through the session bus a program could have another one do what it may not. That is less than
//! this is for, and better than nothing, so it is allowed and the caller is told. Without Landlock
//! nothing is started.
//!
//! # What it does not hold
//! The network, also to this computer itself; the command lines of other programs; what the granted
//! places contain.
//!
//! # Research
//! firejail's `disable-common.inc` and `disable-programs.inc` name the places to close and leave
//! the rest open (GPL-2.0; read for where programs keep secrets, no text taken). Flatpak gives a
//! program no home folder unless it asks for one, which holds for places nobody thought of. This
//! does as Flatpak, and uses such a list only to check the grants.

use std::os::fd::{AsFd as _, AsRawFd as _};
use std::path::{Component, Path, PathBuf};

use landlock::{
    ABI, Access, AccessFs, CompatLevel, Compatible, LandlockStatus, PathBeneath, PathFd, Ruleset,
    RulesetAttr, RulesetCreatedAttr, RulesetStatus, Scope, path_beneath_rules,
};

use crate::SandboxError;
use crate::enforce::TARGET_ABI;

/// Places below the home folder that no grant may open, contain or lie in.
pub const PRIVATE: &[&str] = &[
    // Keys.
    ".ssh",
    ".gnupg",
    ".pki",
    ".age",
    ".minisign",
    ".cert",
    ".local/share/pki",
    ".config/sops",
    // Password stores.
    ".password-store",
    ".local/share/keyrings",
    ".local/share/kwalletd",
    ".config/keepassxc",
    ".cache/keepassxc",
    ".local/state/keepassxc",
    ".keepassxc",
    ".config/keepass",
    ".config/KeePass",
    ".config/Authenticator",
    ".local/share/plasma-vault",
    ".vaults",
    ".config/Bitwarden",
    ".config/1Password",
    ".config/op",
    // Browsers and mail.
    ".mozilla",
    ".config/mozilla",
    ".cache/mozilla",
    ".librewolf",
    ".config/librewolf",
    ".waterfox",
    ".floorp",
    ".config/epiphany",
    ".local/share/epiphany",
    ".config/falkon",
    ".local/share/falkon",
    ".config/qutebrowser",
    ".local/share/qutebrowser",
    ".cache/BraveSoftware",
    ".cache/chromium",
    ".cache/google-chrome",
    ".config/BraveSoftware",
    ".config/chromium",
    ".config/google-chrome",
    ".config/microsoft-edge",
    ".config/vivaldi",
    ".config/opera",
    ".thunderbird",
    ".local/share/evolution",
    ".config/evolution",
    ".config/Signal",
    ".var/app",
    // Saved sign-ins of command line programs.
    ".netrc",
    ".git-credentials",
    ".config/git/credentials",
    ".config/gh",
    ".config/glab-cli",
    ".config/rclone",
    ".config/gcloud",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".npmrc",
    ".pypirc",
    ".cargo/credentials.toml",
    // What was typed.
    ".bash_history",
    ".zsh_history",
    ".local/share/fish",
    ".python_history",
    // What the user allowed Trellis's AI.
    ".local/state/trellis/consent",
];

/// Read and run: where programs are installed.
const SYSTEM_RUN: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/opt",
    "/nix",
    "/gnu",
    "/home/linuxbrew/.linuxbrew",
];

/// Read: settings of the machine, what the kernel tells, and how names are looked up.
const SYSTEM_READ: &[&str] = &[
    "/etc",
    "/proc",
    "/sys",
    "/run/systemd/resolve",
    "/run/NetworkManager",
    "/run/resolvconf",
    "/run/current-system",
];

/// Read and write.
const DEVICES: &[&str] = &[
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
];

/// Sockets that look up names of computers.
const NAME_SOCKETS: &[&str] = &["/run/systemd/resolve", "/run/nscd"];

/// What the kernel holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// Files and sockets.
    Everything,
    /// Files only: the kernel is older.
    Files,
}

/// What a program may reach besides the system. Paths that do not exist are passed over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shield {
    /// The home folder, which decides where [`PRIVATE`] is.
    pub home: PathBuf,
    /// Read and run.
    pub run: Vec<PathBuf>,
    /// Read.
    pub read: Vec<PathBuf>,
    /// Read and write, but not run: else a program could make another one under any name.
    pub write: Vec<PathBuf>,
    /// Sockets to connect to, or folders of them.
    pub sockets: Vec<PathBuf>,
    /// Folders may be made in here and empty ones removed, which is how some programs lock. It lets
    /// nothing be read or written, so it may be the home folder.
    pub locks: Vec<PathBuf>,
}

/// A granted place, opened. The rule is made from the same opened file that was checked, so what
/// is put in its place meanwhile does not count.
struct Opened {
    file: PathFd,
    real: PathBuf,
}

impl Shield {
    /// Whether the grant `path` would open a private place, lie in one, or open all of the home
    /// folder. Both by name and by the real place.
    #[must_use]
    pub fn opens_private(&self, path: &Path) -> bool {
        let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let touches = |home: &Path, path: &Path| {
            home.starts_with(path)
                || PRIVATE.iter().any(|private| {
                    let private = home.join(private);
                    [private.clone(), real(&private)]
                        .iter()
                        .any(|private| private.starts_with(path) || path.starts_with(private))
                })
        };
        touches(&self.home, path) || touches(&real(&self.home), &real(path))
    }

    /// Opens and checks the granted `paths`.
    fn open(&self, paths: &[PathBuf]) -> Result<Vec<Opened>, SandboxError> {
        let refuse = |path: &Path, reason| SandboxError::PolicyRejected {
            path: path.to_path_buf(),
            reason,
        };
        let mut all = Vec::new();
        for path in paths {
            let plain = |part| !matches!(part, Component::ParentDir | Component::CurDir);
            if !path.is_absolute() || !path.components().all(plain) {
                return Err(refuse(path, "it is not a plain absolute path"));
            }
            if self.opens_private(path) {
                return Err(refuse(
                    path,
                    "it would open a private place of the home folder",
                ));
            }
            let Ok(file) = PathFd::new(path) else {
                continue;
            };
            let real = std::fs::read_link(format!("/proc/self/fd/{}", file.as_fd().as_raw_fd()))
                .map_err(|e| SandboxError::Landlock(e.to_string()))?;
            if self.opens_private(&real) {
                return Err(refuse(
                    path,
                    "it leads to a private place of the home folder",
                ));
            }
            all.push(Opened { file, real });
        }
        Ok(all)
    }

    /// Checks the grants, without a look at who may change them meanwhile ([`Self::start`] looks
    /// again).
    ///
    /// # Errors
    /// [`SandboxError::PolicyRejected`] for one that would open a private place, or that lies in
    /// a place that may be written: the program could replace it, and the next one started would
    /// be granted whatever it put there.
    pub fn validate(&self) -> Result<(), SandboxError> {
        let write = self.open(&self.write)?;
        let mut all = self.open(&self.run)?;
        all.extend(self.open(&self.read)?);
        all.extend(self.open(&self.sockets)?);
        for (at, place) in write.iter().enumerate() {
            let others = write.iter().enumerate().filter(|(other, _)| *other != at);
            let others = others.map(|(_, other)| other).chain(&all);
            for other in others {
                if other.real.starts_with(&place.real) {
                    return Err(SandboxError::PolicyRejected {
                        path: other.real.clone(),
                        reason: "it lies in a place that may be written",
                    });
                }
            }
        }
        Ok(())
    }

    /// Runs `start` in a thread that is shielded, and so are the processes it starts.
    ///
    /// # Errors
    /// A grant was refused, or the kernel cannot hold any of this. `start` was not called then.
    pub fn start<T: Send>(
        &self,
        start: impl FnOnce() -> T + Send,
    ) -> Result<(T, Held), SandboxError> {
        self.validate()?;
        std::thread::scope(|scope| {
            let thread = scope.spawn(|| self.restrict().map(|held| (start(), held)));
            thread
                .join()
                .unwrap_or_else(|_| Err(SandboxError::Landlock("the thread ended".to_owned())))
        })
    }

    /// Restricts the calling thread for good.
    fn restrict(&self) -> Result<Held, SandboxError> {
        let err = |e: &dyn std::fmt::Display| SandboxError::Landlock(e.to_string());
        let abi = TARGET_ABI;
        let files = AccessFs::from_all(abi);
        let read = AccessFs::ReadFile | AccessFs::ReadDir;
        let write = files & !AccessFs::ResolveUnix & !AccessFs::Execute;
        let system = |paths: &[&str]| paths.iter().map(PathBuf::from).collect::<Vec<_>>();
        let mut rules = Ruleset::default()
            .set_compatibility(CompatLevel::BestEffort)
            .handle_access(files)
            .map_err(|e| err(&e))?
            .scope(Scope::from_all(abi))
            .map_err(|e| err(&e))?
            .create()
            .map_err(|e| err(&e))?;
        for (ours, paths, rights) in [
            (SYSTEM_RUN, &self.run, read | AccessFs::Execute),
            (SYSTEM_READ, &self.read, read),
            (DEVICES, &self.write, write),
            (NAME_SOCKETS, &self.sockets, AccessFs::ResolveUnix.into()),
        ] {
            rules = rules
                .add_rules(path_beneath_rules(system(ours), rights))
                .map_err(|e| err(&e))?;
            for place in self.open(paths)? {
                let is_folder = place.real.is_dir();
                let rights = if is_folder {
                    rights
                } else {
                    rights & AccessFs::from_file(abi)
                };
                rules = rules
                    .add_rule(PathBeneath::new(place.file, rights))
                    .map_err(|e| err(&e))?;
            }
        }
        let locks = path_beneath_rules(&self.locks, AccessFs::MakeDir | AccessFs::RemoveDir);
        let status = rules
            .add_rules(locks)
            .map_err(|e| err(&e))?
            .restrict_self()
            .map_err(|e| err(&e))?;
        if status.ruleset == RulesetStatus::NotEnforced {
            return Err(SandboxError::Landlock(
                "this kernel has no Landlock, or it is switched off (the kernel parameter `lsm=`)"
                    .to_owned(),
            ));
        }
        Ok(match status.landlock {
            LandlockStatus::Available { effective_abi, .. } if effective_abi >= ABI::V9 => {
                Held::Everything
            }
            _ => Held::Files,
        })
    }
}
