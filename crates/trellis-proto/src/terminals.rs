//! The terminals Trellis knows how to start, and which one it uses.
//!
//! The user's `$TERMINAL` comes first, then the first one of [`KNOWN`] that is installed. Not
//! every system has every terminal: Red Hat Enterprise Linux has no `foot`.
//!
//! # Research (Rule #0)
//! There is no standard yet: `xdg-terminal-exec` is a proposal. i3's `i3-sensible-terminal`
//! (BSD-3-Clause, behaviour only) goes by `$TERMINAL` and then by a list, as here. KDE has a
//! setting, sway a variable in its configuration.

use crate::programs::is_installed;

/// How one terminal is told what to do.
#[derive(Debug, PartialEq, Eq)]
struct Kind {
    name: &'static str,
    /// Comes before everything else.
    first: &'static [&'static str],
    /// Before the application id of its window.
    app_id: Option<&'static str>,
    /// Before the title of its window.
    title: Option<&'static str>,
    /// Before the command it runs.
    run: &'static str,
    /// It is one process per window, and that process stays while the window is open.
    own_process: bool,
}

/// From the one Trellis is made with to the ones that can do less.
const KNOWN: [Kind; 5] = [
    Kind {
        name: "foot",
        first: &[],
        app_id: Some("-a"),
        title: Some("-T"),
        run: "-e",
        own_process: true,
    },
    Kind {
        name: "kitty",
        first: &[],
        app_id: Some("--class"),
        title: Some("--title"),
        run: "--",
        own_process: true,
    },
    Kind {
        name: "alacritty",
        first: &[],
        app_id: Some("--class"),
        title: Some("--title"),
        run: "-e",
        own_process: true,
    },
    Kind {
        name: "konsole",
        first: &[],
        app_id: None,
        title: None,
        run: "-e",
        own_process: false,
    },
    Kind {
        name: "wezterm",
        first: &["start"],
        app_id: Some("--class"),
        title: None,
        run: "--",
        own_process: false,
    },
];

/// Most terminals take `-e`.
const OTHER: Kind = Kind {
    name: "",
    first: &[],
    app_id: None,
    title: None,
    run: "-e",
    own_process: false,
};

/// What a terminal window should be like, as far as the terminal can do it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Look<'a> {
    /// The application id of its window.
    pub app_id: Option<&'a str>,
    /// Its title.
    pub title: Option<&'a str>,
    /// Its size in pixels.
    pub size: Option<(u32, u32)>,
}

/// A terminal program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    program: String,
    kind: &'static Kind,
}

impl Terminal {
    /// The terminal `program`, a name or a path.
    #[must_use]
    pub fn new(program: impl Into<String>) -> Self {
        let program = program.into();
        let name = program.rsplit('/').next().unwrap_or_default();
        let kind = KNOWN.iter().find(|kind| kind.name == name);
        Self {
            kind: kind.unwrap_or(&OTHER),
            program,
        }
    }

    /// What to run.
    #[must_use]
    pub fn program(&self) -> &str {
        &self.program
    }

    /// Whether it is known how it takes a command.
    #[must_use]
    pub fn is_known(&self) -> bool {
        *self.kind != OTHER
    }

    /// Whether each window is a process of its own that stays as long as the window. Others
    /// hand the window to another process and end at once.
    #[must_use]
    pub const fn has_own_process(&self) -> bool {
        self.kind.own_process
    }

    /// The arguments for a window that is like `look`. What to run in it comes after them.
    #[must_use]
    pub fn run_args(&self, look: Look<'_>) -> Vec<String> {
        let mut args: Vec<String> = self.kind.first.iter().map(|&arg| arg.to_owned()).collect();
        let id = self.kind.app_id.zip(look.app_id);
        let title = self.kind.title.zip(look.title);
        for (option, value) in id.into_iter().chain(title) {
            args.push(option.to_owned());
            args.push(value.to_owned());
        }
        match (self.kind.name, look.size) {
            ("foot", Some((width, height))) => {
                args.extend(["-w".to_owned(), format!("{width}x{height}")]);
            }
            ("kitty", Some((width, height))) => args.extend([
                "-o".to_owned(),
                "remember_window_size=no".to_owned(),
                "-o".to_owned(),
                format!("initial_window_width={width}"),
                "-o".to_owned(),
                format!("initial_window_height={height}"),
            ]),
            _ => {}
        }
        args.push(self.kind.run.to_owned());
        args
    }

    /// The whole command line that runs `command` in a window that is like `look`.
    #[must_use]
    pub fn command(
        &self,
        look: Look<'_>,
        command: impl IntoIterator<Item = String>,
    ) -> Vec<String> {
        let mut line = vec![self.program.clone()];
        line.extend(self.run_args(look));
        line.extend(command);
        line
    }
}

/// The terminals to try, `chosen` (the user's `$TERMINAL`) first.
#[must_use]
pub fn candidates(chosen: Option<String>) -> Vec<Terminal> {
    let chosen = chosen.filter(|program| !program.trim().is_empty());
    let known = KNOWN.iter().map(|kind| kind.name.to_owned());
    chosen.into_iter().chain(known).map(Terminal::new).collect()
}

/// The first of the [`candidates`] that `installed` says is there.
#[must_use]
pub fn first_installed(
    chosen: Option<String>,
    installed: impl Fn(&str) -> bool,
) -> Option<Terminal> {
    candidates(chosen)
        .into_iter()
        .find(|terminal| installed(terminal.program()))
}

/// The terminal to use in this process' environment; `foot` if none is there, so that a message
/// can name one.
#[must_use]
pub fn usual() -> Terminal {
    first_installed(std::env::var("TERMINAL").ok(), is_installed)
        .unwrap_or_else(|| Terminal::new("foot"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOK: Look<'_> = Look {
        app_id: Some("id"),
        title: Some("A title"),
        size: Some((680, 440)),
    };

    fn line(program: &str, look: Look<'_>) -> String {
        Terminal::new(program)
            .command(look, ["btop".to_owned()])
            .join(" ")
    }

    #[test]
    fn each_terminal_is_told_in_its_own_words() {
        assert_eq!(
            line("foot", LOOK),
            "foot -a id -T A title -w 680x440 -e btop"
        );
        assert_eq!(
            line("/usr/bin/kitty", LOOK),
            "/usr/bin/kitty --class id --title A title -o remember_window_size=no \
             -o initial_window_width=680 -o initial_window_height=440 -- btop"
        );
        assert_eq!(
            line("alacritty", LOOK),
            "alacritty --class id --title A title -e btop"
        );
        assert_eq!(line("wezterm", LOOK), "wezterm start --class id -- btop");
        for other in ["konsole", "xterm"] {
            assert_eq!(line(other, LOOK), format!("{other} -e btop"));
        }
        assert_eq!(line("foot", Look::default()), "foot -e btop");
    }

    #[test]
    fn the_users_choice_comes_first_if_it_is_there() {
        let first = |chosen: Option<&str>, there: &[&str]| {
            first_installed(chosen.map(str::to_owned), |name| there.contains(&name))
                .map(|terminal| terminal.program)
        };
        assert_eq!(first(None, &["kitty", "foot"]).as_deref(), Some("foot"));
        assert_eq!(first(None, &["konsole", "kitty"]).as_deref(), Some("kitty"));
        let chosen = first(Some("xterm"), &["xterm", "foot"]);
        assert_eq!(chosen.as_deref(), Some("xterm"));
        for missing in ["xterm", " ", ""] {
            assert_eq!(first(Some(missing), &["foot"]).as_deref(), Some("foot"));
        }
        assert_eq!(first(None, &[]), None);
    }

    #[test]
    fn only_some_stay_with_their_window() {
        let own = |name: &str| Terminal::new(name).has_own_process();
        assert!(own("foot") && own("/opt/kitty") && own("alacritty"));
        assert!(!own("konsole") && !own("wezterm") && !own("xterm"));
        assert!(Terminal::new("konsole").is_known() && !Terminal::new("xterm").is_known());
    }
}
