//! A new terminal for a command the user approved in the chat panel.
//!
//! The terminal is backed by `shpool` like every other one, so it survives a reload. What it
//! runs is a fixed script ([`SCRIPT`]) that gets the user's shell and the command as
//! arguments: the command is never pasted into another command line, and it is never typed into
//! a terminal that is already open, which may be an `ssh` session or a password prompt.
//!
//! # Never twice
//! A reload attaches to the `shpool` session, or reopens a plain terminal in the folder; the
//! command is in neither. Applications, unlike terminals, are started again with their
//! arguments, so the compositor remembers these terminals by process: a program in one can
//! change the window's application id.
//!
//! # Research
//! - **POSIX `sh -c`**: operands after the script become `$0`, `$1`, …, so no quoting is needed.
//! - **`shpool attach --cmd`** splits its value with the `shell-words` crate (POSIX quoting),
//!   which [`quoted`] is the inverse of.
//! - **bash, zsh and fish job control**, tried in a pseudo-terminal: an interactive shell given
//!   `-c` takes the terminal for its own process group. bash and fish give it back when they
//!   exit, zsh does not and the shell after it is cut off, so only the first two get `-i` (and
//!   with it the user's aliases).

use std::path::Path;

use trellis_proto::terminal_command::TerminalCommand;

use super::HeadlessWaylandServer;

/// Runs `$2` in shell `$0` with options `$1`, then leaves the shell open. The trap keeps this
/// script alive when Ctrl+C ends the command; commands do not inherit it.
const SCRIPT: &str = r#"trap : INT; "$0" "$1" "$2"; exec "$0" -i"#;

/// Terminals that run one process per window, with the option before a command.
const TERMINALS: &[(&str, &str)] = &[("foot", "-e"), ("kitty", "--"), ("alacritty", "-e")];

/// `word` quoted for a POSIX shell.
fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The arguments that make terminal `bin` run `command` in `shell`, inside shpool session
/// `session` (with the command that attaches to one) if given. `None` for a terminal this is not known to work with.
fn terminal_args(
    bin: &str,
    session: Option<(Vec<String>, &str)>,
    shell: &str,
    command: &str,
) -> Option<Vec<String>> {
    let name = Path::new(bin).file_name()?.to_str()?;
    let (_, run) = TERMINALS.iter().find(|(known, _)| *known == name)?;
    let options = match Path::new(shell).file_name()?.to_str()? {
        "bash" | "fish" => "-ic",
        _ => "-c",
    };
    let script = ["/bin/sh", "-c", SCRIPT, shell, options, command];
    let mut args = vec![(*run).to_owned()];
    if let Some((attach, session)) = session {
        let script = script.map(quoted).join(" ");
        args.extend(attach);
        args.extend(["-f", "--dir", ".", "--cmd", &script, session].map(str::to_owned));
    } else {
        args.extend(script.map(str::to_owned));
    }
    Some(args)
}

/// The user's shell, or `/bin/sh` if `$SHELL` is not a program.
fn user_shell() -> String {
    use std::os::unix::fs::PermissionsExt as _;
    std::env::var("SHELL")
        .ok()
        .filter(|shell| {
            shell.starts_with('/')
                && std::fs::metadata(shell)
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .unwrap_or_else(|| "/bin/sh".to_owned())
}

impl HeadlessWaylandServer {
    /// Uses `terminal` (a path ending in the name of a known one) and `shell` for approved
    /// commands instead of the user's own. For tests.
    pub fn set_command_programs(&mut self, terminal: String, shell: String) {
        self.command_programs = Some((terminal, shell));
    }

    /// Opens a new terminal that runs `what` and stays open. Returns its process id.
    ///
    /// The caller has checked that it may ([`crate::ai_actions`]).
    pub(crate) fn spawn_command_terminal(&mut self, what: &TerminalCommand) -> Option<u32> {
        if self.spawns_frozen {
            return None;
        }
        let (terminals, shell) = match self.command_programs.clone() {
            Some((terminal, shell)) => (vec![terminal], shell),
            None => (
                std::env::var("TERMINAL")
                    .into_iter()
                    .chain(TERMINALS.iter().map(|(name, _)| (*name).to_owned()))
                    .collect(),
                user_shell(),
            ),
        };
        let session = self
            .terminal_persistence
            .then(crate::persistence::new_session_name);
        for bin in terminals {
            let kept = session.as_deref().map(|name| (self.attach_command(), name));
            let Some(args) = terminal_args(&bin, kept, &shell, &what.command) else {
                continue;
            };
            let mut cmd = self.terminal_command(&bin);
            cmd.args(args).current_dir(&what.dir);
            match cmd.spawn() {
                Ok(child) => {
                    let pid = child.id();
                    // The command itself is in the supervisor's log only.
                    tracing::info!(terminal = %bin, pid, "opened a terminal for an approved command");
                    if let Some(session) = session {
                        self.terminal_sessions.insert(pid, session);
                    }
                    self.command_terminals.insert(pid);
                    self.spawned_children.push(child);
                    return Some(pid);
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    tracing::warn!(terminal = %bin, error = %err, "failed to launch terminal candidate");
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const HOSTILE: &str = r#"printf '<%s>' "a  b" 'it'"'"'s' \$x "`echo y`"; echo "$(( 1 + 1 ))""#;
    const PRINTS: &str = "<a  b><it's><$x><y>2\n";

    #[test]
    fn the_command_stays_one_argument() -> TestResult {
        let args = terminal_args("/usr/bin/foot", None, "/usr/bin/bash", HOSTILE)
            .ok_or("foot is known")?;
        assert_eq!(
            args,
            [
                "-e",
                "/bin/sh",
                "-c",
                SCRIPT,
                "/usr/bin/bash",
                "-ic",
                HOSTILE
            ]
        );
        let attach = vec!["shpool".to_owned(), "attach".to_owned()];
        let kept = Some((attach, "trellis-1"));
        let args = terminal_args("kitty", kept, "/bin/zsh", HOSTILE).ok_or("kitty")?;
        let [
            "--",
            "shpool",
            "attach",
            "-f",
            "--dir",
            ".",
            "--cmd",
            line,
            "trellis-1",
        ] = args.iter().map(String::as_str).collect::<Vec<_>>()[..]
        else {
            return Err(format!("{args:?}").into());
        };
        // Splitting it as a shell does gives the same words back.
        let split = Command::new("/bin/sh")
            .args(["-c", &format!("printf '%s\\n' {line}")])
            .output()?;
        assert_eq!(
            String::from_utf8(split.stdout)?,
            format!("/bin/sh\n-c\n{SCRIPT}\n/bin/zsh\n-c\n{HOSTILE}\n")
        );
        for unknown in ["gnome-terminal", "konsole", "", "foot; id"] {
            assert_eq!(terminal_args(unknown, None, "/bin/sh", "ls"), None);
        }
        Ok(())
    }

    #[test]
    fn the_shell_stays_open_after_the_command() -> TestResult {
        let mut shell = Command::new("/bin/sh")
            .args(["-c", SCRIPT, "/bin/sh", "-c", HOSTILE])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = shell.stdin.take().ok_or("no stdin")?;
        std::io::Write::write_all(&mut stdin, b"echo still here\n")?;
        drop(stdin);
        let out = shell.wait_with_output()?;
        assert_eq!(
            String::from_utf8(out.stdout)?,
            format!("{PRINTS}still here\n")
        );
        Ok(())
    }
}
