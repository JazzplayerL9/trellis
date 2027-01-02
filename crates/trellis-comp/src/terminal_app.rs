//! Runs a terminal program picked in the launcher (`Terminal=true`, such as `btop`) so that it
//! survives a reload: `trellis-comp --run-in-terminal --title=NAME -- PROGRAM [ARGS...]`.
//!
//! The program runs in a `shpool` session of its own, shown by `foot`, exactly like the shells
//! behind `Super+Enter` ([`crate::persistence`]). `j4-dmenu-desktop` and the older
//! `trellis-shell --launcher`, and the AI's `launch_app` ([`crate::ai_actions`]), start terminal
//! programs through this command, which replaces itself with `foot -e shpool attach --cmd PROGRAM SESSION`.
//!
//! The compositor did not start that `foot` itself, so it recognizes the session from the
//! process's command line ([`session_of_terminal`]) once the window appears. From then on it is
//! a terminal like any other: closing the window ends the session, a reload reattaches it, and
//! `[session] keep_terminals_on_logout` covers it. When the program exits, `shpool attach`
//! exits with it, and so does `foot`.
//!
//! ## No shell, no injection
//! `shpool attach --cmd` takes one string, which shpool 0.11 (checked against 0.11.8) splits
//! with the `shell-words` crate and executes without a shell. [`quote_word`] puts every
//! argument in single quotes, where nothing but the closing quote is special. shpool also
//! replaces `{variables}` in that string, even inside quotes, so a command containing a brace
//! cannot be passed on unchanged: it runs directly in `foot`, without a session (and a reload
//! then asks before ending it, see [`crate::reload_guard`]).

use std::ffi::OsString;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::Command;

use trellis_proto::terminals::{self, Look, Terminal};

use crate::persistence::{
    find_in_path, is_trellis_session_name, new_session_name, shpool_available,
};

/// The first argument that selects this mode of `trellis-comp`.
pub const RUN_IN_TERMINAL_FLAG: &str = "--run-in-terminal";

/// The program whose [`RUN_IN_TERMINAL_FLAG`] mode this is.
pub const RUNNER_PROGRAM: &str = "trellis-comp";

/// Environment variable telling `trellis-shell --launcher` to start terminal programs through
/// the program it names, called as [`RUNNER_PROGRAM`] is.
pub const RUNNER_ENV: &str = "TRELLIS_TERMINAL_RUNNER";

/// Quotes `word` for shpool's `--cmd` (POSIX single quotes: everything inside is literal, and
/// a single quote becomes `'\''`).
#[must_use]
pub fn quote_word(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// `command` as one string for `shpool attach --cmd`, or `None` if shpool could not get it
/// unchanged: it has a brace (shpool's template syntax), a NUL, or is not UTF-8 or empty.
#[must_use]
pub fn shpool_command(command: &[OsString]) -> Option<String> {
    let words: Option<Vec<String>> = command
        .iter()
        .map(|w| {
            w.to_str()
                .filter(|w| !w.contains(['{', '}', '\0']))
                .map(quote_word)
        })
        .collect();
    words.filter(|w| !w.is_empty()).map(|w| w.join(" "))
}

/// The arguments for `terminal` that show `command` under `title`: in shpool session `session` (with
/// [`crate::shpool_config::attach_command`]), or
/// directly if there is none or shpool cannot be given the command.
#[must_use]
pub fn terminal_args(
    terminal: &Terminal,
    title: &str,
    command: &[OsString],
    session: Option<(Vec<String>, &str)>,
) -> Vec<OsString> {
    let look = Look {
        title: Some(title),
        ..Look::default()
    };
    let args = terminal.run_args(look).into_iter();
    let mut args: Vec<OsString> = args.map(OsString::from).collect();
    match session.zip(shpool_command(command)) {
        Some(((attach, session), cmd)) => {
            args.extend(attach.into_iter().map(OsString::from));
            args.extend(["-f", "--dir", ".", "--cmd", &cmd, session].map(OsString::from));
        }
        None => args.extend(command.iter().cloned()),
    }
    args
}

/// Splits what follows [`RUN_IN_TERMINAL_FLAG`] into the title and the command.
fn parse_args(args: Vec<OsString>) -> Option<(String, Vec<OsString>)> {
    let mut args = args.into_iter();
    let title = args.next()?.to_str()?.strip_prefix("--title=")?.to_owned();
    (args.next()? == "--").then_some(())?;
    let command: Vec<OsString> = args.collect();
    (!command.is_empty()).then_some((title, command))
}

/// See [`crate::shpool_config::attach_command`]; without a runtime directory, plain `shpool`.
fn attach_command() -> Vec<String> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(plain_attach, |dir| {
            crate::shpool_config::attach_command(Path::new(&dir))
        })
}

fn plain_attach() -> Vec<String> {
    ["shpool", "attach"].map(str::to_owned).to_vec()
}

/// Replaces this process with a terminal running the command in `args` (what follows
/// [`RUN_IN_TERMINAL_FLAG`]). Only returns on failure.
#[must_use]
pub fn exec(args: Vec<OsString>) -> std::io::Error {
    let Some((title, mut command)) = parse_args(args) else {
        return std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "usage: trellis-comp --run-in-terminal --title=NAME -- PROGRAM [ARGS...]",
        );
    };
    // The shpool daemon would look the program up in its own `PATH`, which may differ.
    if let Some(program) = command.first_mut()
        && let Some(found) = program.to_str().and_then(find_in_path)
    {
        *program = found.into();
    }
    let terminal = terminals::usual();
    // One that ends at once would end the session with it.
    let sessions = terminal.has_own_process() && shpool_available();
    let session = sessions.then(new_session_name);
    let session = session.as_deref().map(|name| (attach_command(), name));
    Command::new(terminal.program())
        .args(terminal_args(&terminal, &title, &command, session))
        .exec()
}

/// The Trellis shpool session a terminal shows, from its `/proc/PID/cmdline` contents: a known
/// terminal running `shpool attach ... SESSION`. Never one of the user's own sessions.
#[must_use]
pub fn session_of_terminal(cmdline: &[u8]) -> Option<String> {
    let args: Option<Vec<&str>> = cmdline
        .strip_suffix(b"\0")?
        .split(|b| *b == 0)
        .map(|a| std::str::from_utf8(a).ok())
        .collect();
    let args = args?;
    let attaches = crate::shpool_config::is_attach(&args);
    let terminal = args
        .first()
        .is_some_and(|t| Terminal::new(*t).has_own_process());
    args.last()
        .filter(|name| terminal && attaches && is_trellis_session_name(name))
        .map(|name| (*name).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn os(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn hostile_arguments_reach_the_program_unchanged() -> TestResult {
        let words = [
            "prog",
            "a b",
            "$(touch /x)",
            "; rm -rf ~",
            "it's",
            "'",
            "\\",
            "",
            "`id`",
            "new\nline",
            "--cmd",
            "#c",
        ];
        let line = shpool_command(&os(&words)).ok_or("refused")?;
        // `sh` splits this subset (single quotes, `\'`) just as shpool does, and would run
        // anything that escaped the quotes.
        let out = Command::new("/bin/sh")
            .args(["-c", &format!("printf '%s\\0' {line}")])
            .output()?;
        let got: Vec<&str> = std::str::from_utf8(&out.stdout)?
            .strip_suffix('\0')
            .ok_or("no output")?
            .split('\0')
            .collect();
        assert_eq!(got, words);
        Ok(())
    }

    #[test]
    fn a_command_shpool_would_change_runs_without_a_session() {
        let foot = Terminal::new("foot");
        for bad in ["{workspace}", "a{", "}"] {
            assert_eq!(shpool_command(&os(&["prog", bad])), None);
            assert_eq!(
                terminal_args(
                    &foot,
                    "T",
                    &os(&["prog", bad]),
                    Some((plain_attach(), "trellis-1-2-3"))
                ),
                os(&["-T", "T", "-e", "prog", bad])
            );
        }
        assert_eq!(shpool_command(&[]), None);
        assert_eq!(
            terminal_args(&foot, "T", &os(&["btop"]), None),
            os(&["-T", "T", "-e", "btop"])
        );
    }

    #[test]
    fn the_session_is_recognized_from_the_terminals_command_line() {
        let attach = ["shpool", "--config-file", "/f", "attach"];
        let attach = attach.map(str::to_owned).to_vec();
        let mut argv = os(&["/usr/bin/foot"]);
        argv.extend(terminal_args(
            &Terminal::new("foot"),
            "--Odd",
            &os(&["btop", "x y"]),
            Some((attach, "trellis-1-2-3")),
        ));
        let cmdline = |argv: &[OsString]| {
            argv.iter()
                .flat_map(|a| a.as_encoded_bytes().iter().copied().chain([0]))
                .collect::<Vec<u8>>()
        };
        assert_eq!(
            session_of_terminal(&cmdline(&argv)).as_deref(),
            Some("trellis-1-2-3")
        );
        for other in [
            &["foot"][..],
            &["foot", "-e", "btop"],
            &["foot", "-e", "shpool", "attach", "mine"],
            &["foot", "-e", "echo", "trellis-1-2-3"],
            &["editor", "shpool", "attach", "trellis-1-2-3"],
        ] {
            assert_eq!(session_of_terminal(&cmdline(&os(other))), None, "{other:?}");
        }
        assert_eq!(session_of_terminal(b""), None);
    }

    #[test]
    fn the_command_line_is_parsed_strictly() {
        assert_eq!(
            parse_args(os(&["--title=--Odd", "--", "p", "--", "-x"])),
            Some(("--Odd".to_owned(), os(&["p", "--", "-x"])))
        );
        for bad in [&["--title=T"][..], &["--title=T", "--"], &["T", "--", "p"]] {
            assert_eq!(parse_args(os(bad)), None);
        }
    }
}
