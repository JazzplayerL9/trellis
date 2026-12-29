//! What Trellis tells `shpool` when it opens a terminal: the session's environment.
//!
//! A shell in a `shpool` session is started by its daemon with an almost empty environment. It
//! did not know the session bus, nor that this is a Wayland session. Programs started there ran
//! in X11 mode, and a browser of the Chromium family could not reach the password store: it
//! then **deletes every cookie it cannot decrypt**, so clicking a link in a terminal signed
//! the user out everywhere.
//!
//! `shpool` forwards the variables named in `forward_env` of its settings. Trellis does not
//! write to the user's file. It gives `shpool attach` a file of its own instead: the user's
//! settings, with [`FORWARDED`] added. It is written anew for every terminal, so it follows
//! changes, and it is private, as the user's `env` may hold secrets.
//!
//! A shell that is running already keeps the environment it was started with.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-27
//! **shpool** 0.11.8 (Apache-2.0, `libshpool/src/config.rs`, `attach.rs`, `daemonize.rs`,
//! `daemon/server.rs`; behaviour only): `--config-file` replaces `/etc/shpool/config.toml` and
//! the user's file, of which the latter wins, key by key at the top level; the client reads
//! `forward_env`, a list adds to the defaults, `true` forwards everything and `false` nothing;
//! a daemon the client starts gets the same file and watches it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use toml::{Table, Value};
use tracing::warn;

/// The variables a terminal needs to know which session it is in, and `COLORTERM`.
///
/// The terminal sets `COLORTERM`: `ls` does not know `TERM=foot` and prints no color without
/// it. `shpool` itself adds `TERM`, `DISPLAY`, `LANG` and `SSH_AUTH_SOCK`, and sets
/// `XDG_RUNTIME_DIR`.
pub const FORWARDED: [&str; 16] = [
    "COLORTERM",
    "DBUS_SESSION_BUS_ADDRESS",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "DESKTOP_SESSION",
    "XDG_CONFIG_DIRS",
    "QT_QPA_PLATFORM",
    "QT_QPA_PLATFORMTHEME",
    "QT_WAYLAND_RECONNECT",
    "GDK_BACKEND",
    "SDL_VIDEODRIVER",
    "MOZ_ENABLE_WAYLAND",
    "ELECTRON_OZONE_PLATFORM_HINT",
];

/// The start of a command that attaches to a session: `shpool --config-file FILE attach`, or
/// without the file if it cannot be made. `runtime_dir` is the session's `$XDG_RUNTIME_DIR`.
#[must_use]
pub fn attach_command(runtime_dir: &Path) -> Vec<String> {
    attach_command_with(runtime_dir, &config_files())
}

fn attach_command_with(runtime_dir: &Path, files: &[PathBuf]) -> Vec<String> {
    let mut command = vec!["shpool".to_owned()];
    match write_config(runtime_dir, files) {
        Ok(file) => command.extend(["--config-file".to_owned(), file]),
        // shpool then reads the user's own file and reports what is wrong with it.
        Err(err) => warn!(error = %err, "terminals do not get the session's environment"),
    }
    command.push("attach".to_owned());
    command
}

/// Whether `args` run `shpool attach`, with or without a settings file.
#[must_use]
pub fn is_attach(args: &[&str]) -> bool {
    args.iter()
        .position(|arg| *arg == "shpool")
        .and_then(|at| args.get(at + 1..))
        .is_some_and(|rest| matches!(rest, ["attach", ..] | ["--config-file", _, "attach", ..]))
}

/// The files shpool reads by itself, the one that wins last.
fn config_files() -> Vec<PathBuf> {
    let home = |home: OsString| PathBuf::from(home).join(".config");
    // Without the final S: that is how shpool spells it.
    let user = std::env::var_os("XDG_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(home));
    std::iter::once(PathBuf::from("/etc"))
        .chain(user)
        .map(|dir| dir.join("shpool/config.toml"))
        .collect()
}

/// Writes the settings for `shpool attach` and returns the file's path.
fn write_config(runtime_dir: &Path, files: &[PathBuf]) -> std::io::Result<String> {
    let mut settings = Table::new();
    for file in files {
        match std::fs::read_to_string(file) {
            Ok(text) => settings.extend(
                text.parse::<Table>()
                    .map_err(|err| std::io::Error::other(format!("{}: {err}", file.display())))?,
            ),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    add_forwarded(&mut settings);
    let file = runtime_dir.join("trellis").join("shpool.toml");
    let path = file
        .to_str()
        .ok_or_else(|| std::io::Error::other("the runtime directory is not UTF-8"))?;
    let text = toml::to_string(&settings).map_err(std::io::Error::other)?;
    trellis_proto::runtime_paths::write_private_atomic(&file, text.as_bytes())?;
    Ok(path.to_owned())
}

/// Adds [`FORWARDED`] to the user's list. `true` forwards them anyway; `false` is the user's
/// explicit choice, and stays.
fn add_forwarded(settings: &mut Table) {
    let forwarded = settings
        .entry("forward_env")
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Value::Array(names) = forwarded {
        for name in FORWARDED {
            if !names.iter().any(|known| known.as_str() == Some(name)) {
                names.push(Value::from(name));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A folder with a system and a user file of these contents, and what was made of them.
    fn made_from(name: &str, system: &str, user: &str) -> std::io::Result<(Vec<String>, String)> {
        let dir =
            std::env::temp_dir().join(format!("trellis-shpool-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let files = [
            dir.join("system.toml"),
            dir.join("user.toml"),
            dir.join("none"),
        ];
        std::fs::write(dir.join("system.toml"), system)?;
        std::fs::write(dir.join("user.toml"), user)?;
        let command = attach_command_with(&dir, &files);
        let text = std::fs::read_to_string(dir.join("trellis/shpool.toml")).unwrap_or_default();
        std::fs::remove_dir_all(&dir)?;
        Ok((command, text))
    }

    fn forwarded(text: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let settings: Table = text.parse()?;
        let list = settings.get("forward_env").and_then(Value::as_array);
        let names = list.ok_or("no list")?.iter().filter_map(Value::as_str);
        Ok(names.map(str::to_owned).collect())
    }

    #[test]
    fn terminals_get_the_session_and_the_users_settings() -> TestResult {
        let (command, text) = made_from(
            "both",
            "prompt_prefix = \"system\"\nmotd = \"never\"\n",
            "prompt_prefix = \"\"\nforward_env = [\"MINE\", \"WAYLAND_DISPLAY\"]\n[env]\nA = \"b\"\n",
        )?;
        let [shpool, option, file, attach] = &command[..] else {
            return Err(format!("{command:?}").into());
        };
        assert_eq!(
            [shpool, option, attach],
            ["shpool", "--config-file", "attach"]
        );
        assert!(file.ends_with("/trellis/shpool.toml"));
        let settings: Table = text.parse()?;
        let get = |key: &str| settings.get(key).and_then(Value::as_str);
        assert_eq!(get("prompt_prefix"), Some(""), "the user's file wins");
        assert_eq!(get("motd"), Some("never"), "the system's is kept");
        assert!(settings.get("env").is_some_and(Value::is_table));
        let names = forwarded(&text)?;
        assert_eq!(names.len(), FORWARDED.len() + 1, "none twice: {names:?}");
        assert!(names.iter().any(|name| name == "MINE"));
        Ok(())
    }

    #[test]
    fn without_settings_the_session_is_forwarded() -> TestResult {
        assert_eq!(forwarded(&made_from("empty", "", "")?.1)?, FORWARDED);
        Ok(())
    }

    #[test]
    fn a_yes_or_no_of_the_user_stays() -> TestResult {
        for choice in ["true", "false"] {
            let line = format!("forward_env = {choice}\n");
            assert_eq!(made_from(choice, "", &line)?.1, line);
        }
        Ok(())
    }

    #[test]
    fn broken_settings_are_left_to_shpool() -> TestResult {
        let (command, text) = made_from("broken", "", "prompt_prefix = \n")?;
        assert_eq!(command, ["shpool", "attach"]);
        assert_eq!(text, "");
        Ok(())
    }

    #[test]
    fn attaching_is_recognized_with_and_without_a_file() {
        assert!(is_attach(&["foot", "-e", "shpool", "attach", "-f", "x"]));
        assert!(is_attach(&[
            "foot",
            "-e",
            "shpool",
            "--config-file",
            "f",
            "attach",
            "x"
        ]));
        for other in [
            &["foot", "-e", "shpool", "list"][..],
            &["foot", "-e", "shpool", "--config-file", "attach"],
            &["foot", "attach", "shpool"],
            &["foot", "-e", "tmux", "attach"],
            &["shpool"],
            &[],
        ] {
            assert!(!is_attach(other), "{other:?}");
        }
    }
}
