//! What the words after `trellis-conjure` mean.
//!
//! A wish is plain language, so it may begin with a word that is also a command: `list` alone
//! is the command, `list my open windows` is a wish. A command therefore only counts with
//! exactly the words it takes.

use crate::terminal::wrap_row;

/// Shown for `--help` and when nothing is asked. A row per line, for [`usage`] to wrap.
const USAGE: &str = "\
Conjure small live widgets onto the desktop.

  trellis-conjure WHAT YOU WANT   ask the desktop's AI for a widget, or to change one
  trellis-conjure --tools WHAT    the same, but in your tools only, not on the screen
  trellis-conjure list            what is on the screen, your other tools, what closed lately
  trellis-conjure show NAME       one widget's details and script
  trellis-conjure keep NAME       keep it in your tools; widgets are temporary until you do
  trellis-conjure close NAME      take it off the screen; one you kept stays in your tools
  trellis-conjure restore NAME    put it back on the screen

Quote a NAME of several words.
Right-click a widget for its menu, or press Super+Shift+D for all of them, with pictures.
Deleting one for good is done there.
Example: `trellis-conjure a battery widget with a countdown to 5 PM`";

/// Column at which the commands' descriptions begin.
const DESCRIPTIONS: usize = 34;

/// The help text, for a terminal of `width` columns if it goes to one.
#[must_use]
pub fn usage(width: Option<usize>) -> String {
    let row = |line: &str| {
        let hang = if line.starts_with(' ') {
            DESCRIPTIONS
        } else {
            0
        };
        wrap_row(line, hang, width)
    };
    USAGE.lines().map(row).collect::<Vec<_>>().join("\n")
}

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Print the [`usage`].
    Help,
    /// Ask the AI for this.
    Ask(String),
    /// Keep the widget of this name.
    Keep(String),
    /// Call this widget tool, with the name if there is one.
    Tool {
        /// The tool.
        tool: &'static str,
        /// The widget.
        name: Option<String>,
    },
}

/// The request `words` make.
///
/// # Errors
/// A sentence for an unknown option.
pub fn parse(words: &[String]) -> Result<Request, String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let tool = |tool, name: &str| {
        Ok(Request::Tool {
            tool,
            name: Some(name.to_owned()),
        })
    };
    match words.as_slice() {
        [] | ["help" | "-h" | "--help"] => Ok(Request::Help),
        ["list"] => Ok(Request::Tool {
            tool: "list_widgets",
            name: None,
        }),
        ["show", name] => tool("read_widget", name),
        ["close" | "remove" | "dismiss", name] => tool("remove_widget", name),
        ["restore", name] => tool("restore_widget", name),
        ["keep", name] => Ok(Request::Keep((*name).to_owned())),
        [command @ ("show" | "keep" | "close" | "remove" | "dismiss" | "restore")] => {
            Err(format!("{command} which widget? Try: trellis-conjure list"))
        }
        ["--tools"] => {
            Err("what do you want in your tools? Try: trellis-conjure --help".to_owned())
        }
        ["--tools", wish @ ..] => Ok(Request::Ask(format!(
            "{} (in my tools only, not on the screen)",
            wish.join(" ")
        ))),
        [first, ..] if first.starts_with('-') => Err(format!(
            "unknown option {first}; see trellis-conjure --help"
        )),
        wish => Ok(Request::Ask(wish.join(" "))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(line: &[&str]) -> Result<Request, String> {
        parse(&line.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn the_help_keeps_its_columns_on_a_narrow_terminal() {
        assert_eq!(usage(None), USAGE);
        assert_eq!(usage(Some(100)), USAGE);
        let narrow = usage(Some(64));
        assert!(narrow.lines().all(|l| l.len() <= 64 || l.starts_with('`')));
        let keep = "  trellis-conjure keep NAME       keep it in your tools; widgets\n\
                    \u{20}                                 are temporary until you do\n";
        assert!(narrow.contains(keep), "{narrow}");
        assert!(narrow.contains("`trellis-conjure a battery widget with a countdown to 5 PM`"));
    }

    #[test]
    fn commands_need_exactly_their_words_and_anything_else_is_a_wish() {
        let tool = |tool, name: Option<&str>| {
            Ok(Request::Tool {
                tool,
                name: name.map(str::to_owned),
            })
        };
        assert_eq!(of(&[]), Ok(Request::Help));
        assert_eq!(of(&["list"]), tool("list_widgets", None));
        assert_eq!(of(&["show", "Tea"]), tool("read_widget", Some("Tea")));
        for word in ["close", "remove", "dismiss"] {
            assert_eq!(of(&[word, "tea"]), tool("remove_widget", Some("tea")));
        }
        assert_eq!(of(&["restore", "tea"]), tool("restore_widget", Some("tea")));
        assert_eq!(of(&["keep", "tea"]), Ok(Request::Keep("tea".to_owned())));
        let wish = |text: &str| Ok(Request::Ask(text.to_owned()));
        assert_eq!(of(&["show", "me", "a", "clock"]), wish("show me a clock"));
        assert_eq!(of(&["list my windows"]), wish("list my windows"));
        assert!(of(&["keep"]).is_err() && of(&["close"]).is_err());
        assert_eq!(
            of(&["delete", "tea"]),
            wish("delete tea"),
            "no such command"
        );
        assert!(of(&["--lsit"]).is_err() && of(&["--tools"]).is_err());
        assert_eq!(
            of(&["--tools", "a", "timer"]),
            wish("a timer (in my tools only, not on the screen)")
        );
    }
}
