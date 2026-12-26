//! Telling the user about an emergency stop, whatever the AI says or does not say.
//!
//! A desktop notification in Trellis's own words, made by the gateway. A [`Notice`] is made
//! before the stop is sent and says how it went when it is dropped. So it also comes when the
//! chat is ended halfway, and then says that nobody knows. The chat panel has a line of its own
//! for every such call.
//!
//! There is one notice for each printer and question, so that repeats cannot flood the screen.
//! Only if more happened than it said, such as a second try that worked, there is another. A restart
//! of the printer begins anew.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

/// How an emergency stop went, from the least that can have happened to the most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stopped {
    /// Nothing was sent, or the printer refused.
    No,
    /// It is not known.
    Unknown,
    /// A look showed that it is stopped, whatever stopped it.
    Found,
    /// The printer confirmed it.
    Yes,
}

/// What the user was told last about each printer.
type Told = Arc<Mutex<BTreeMap<String, Stopped>>>;

/// Shows notifications. One for each question.
#[derive(Debug, Clone, Default)]
pub struct Teller {
    program: Option<PathBuf>,
    told: Told,
}

impl Teller {
    /// One that shows them with `program`, which takes what `notify-send` takes. Without it
    /// nothing is shown.
    #[must_use]
    pub fn new(program: Option<PathBuf>) -> Self {
        Self {
            program,
            told: Told::default(),
        }
    }

    /// `printer` was started again, so a stop after that is news, however it goes.
    pub(crate) fn restarted(&self, printer: &str) {
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        told.remove(printer);
    }

    /// The notice about a stop of `printer`, as named in `printers.toml`. Until it is told
    /// otherwise, nothing was sent.
    #[must_use]
    pub fn about(&self, printer: &str) -> Notice {
        Notice {
            program: self.program.clone(),
            told: Arc::clone(&self.told),
            printer: printer.to_owned(),
            stopped: Stopped::No,
        }
    }
}

/// Tells the user how a stop went when it is dropped.
#[derive(Debug)]
pub struct Notice {
    program: Option<PathBuf>,
    told: Told,
    printer: String,
    /// How it went.
    pub stopped: Stopped,
}

impl Drop for Notice {
    fn drop(&mut self) {
        let Some(program) = &self.program else { return };
        let before = {
            let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
            let before = told.get(&self.printer).copied();
            told.insert(
                self.printer.clone(),
                before.max(Some(self.stopped)).unwrap_or(self.stopped),
            );
            before
        };
        if before.is_some_and(|before| before >= self.stopped) {
            return;
        }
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
        Stopped::Found => (
            format!("{printer} is stopped"),
            "The AI asked for an emergency stop. A look showed that motors and heaters are off.",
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
