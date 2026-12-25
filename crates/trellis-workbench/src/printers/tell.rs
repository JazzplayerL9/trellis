//! Telling the user about an emergency stop, whatever the AI says or does not say.
//!
//! A desktop notification in Trellis's own words, made by the gateway. A [`Notice`] is made
//! before the stop is sent and says how it went when it is dropped. So it also comes when the
//! chat is ended halfway, and then says that nobody knows. The chat panel has a line of its own
//! for every such call.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// How an emergency stop went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// The printer confirmed it.
    Yes,
    /// It was stopped before, so nothing was sent.
    Already,
    /// It is not known.
    Unknown,
    /// Nothing was sent, or the printer refused.
    No,
}

/// Shows notifications.
#[derive(Debug, Clone, Default)]
pub struct Teller {
    program: Option<PathBuf>,
}

impl Teller {
    /// One that shows them with `program`, which takes what `notify-send` takes. Without it
    /// nothing is shown.
    #[must_use]
    pub const fn new(program: Option<PathBuf>) -> Self {
        Self { program }
    }

    /// The notice about a stop of `printer`, as named in `printers.toml`. Until it is told
    /// otherwise, nothing was sent.
    #[must_use]
    pub fn about(&self, printer: &str) -> Notice {
        Notice {
            program: self.program.clone(),
            printer: printer.to_owned(),
            stopped: Stopped::No,
        }
    }
}

/// Tells the user how a stop went when it is dropped.
#[derive(Debug)]
pub struct Notice {
    program: Option<PathBuf>,
    printer: String,
    /// How it went.
    pub stopped: Stopped,
}

impl Drop for Notice {
    fn drop(&mut self) {
        let Some(program) = &self.program else { return };
        let (summary, body) = words(&self.printer, self.stopped);
        if let Err(error) = show(program, &summary, body) {
            tracing::error!(%error, "cannot tell the user about an emergency stop");
        }
    }
}

fn words(printer: &str, stopped: Stopped) -> (String, &'static str) {
    match stopped {
        Stopped::Yes => (
            format!("The AI stopped {printer}"),
            "An emergency stop: motors and heaters are off, and a print is lost.",
        ),
        Stopped::Already => (
            format!("{printer} is stopped"),
            "The AI asked for an emergency stop, but the printer had stopped before.",
        ),
        Stopped::Unknown => (
            format!("Look at {printer} now"),
            "The AI asked for an emergency stop, and it is not known whether it worked. If there \
             is danger, switch the printer off.",
        ),
        Stopped::No => (
            format!("{printer} was not stopped"),
            "The AI asked for an emergency stop, but it was not done. If there is danger, switch \
             the printer off.",
        ),
    }
}

fn show(program: &Path, summary: &str, body: &str) -> std::io::Result<()> {
    let mut child = Command::new(program)
        .args(["--app-name=Trellis", "--urgency=critical", "--"])
        .args([summary, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Only so that it is not left behind as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}
