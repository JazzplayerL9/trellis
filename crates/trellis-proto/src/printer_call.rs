//! What a workshop chat wants a 3D printer to do, and a person decides about.
//!
//! Every one of these acts on the real world: something heats up, moves, or a print is started
//! or lost. So each needs its own yes, and the card says in plain words what will happen, with
//! the numbers. There is no act for a line of G-code or a macro: nobody could tell from a card
//! what those do.
//!
//! The printer is named as the user named it in `printers.toml`. Its address and key are on no
//! card and in no log. Names that come from the printer (files, commands) are shown only if they
//! are plain ASCII; otherwise the call is refused or, where the name is only for information,
//! the card says that it cannot be shown.
//!
//! What a card says about a print file is what Trellis found by reading it, with the bounds of
//! that: the file asks for a temperature, a macro of the printer can ask for more. What only a
//! comment in the file says is marked as that.
//!
//! # Research
//! See `docs/research/workshop-printers.md`.

use std::fmt::Write as _;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::confirm::CardText;
use crate::workshop_call::{FileContent, is_exact, is_inside, is_sha256};

/// Most macros of the printer in one file: as many as fit on a card with a call of each.
pub const MAX_OWN_COMMANDS: usize = 6;
/// Longest name of one of them.
pub const MAX_COMMAND_NAME: usize = 40;
/// Longest call of one, in characters; a file with a longer one is refused.
pub const MAX_FIRST_CALL: usize = 120;
/// Most different arguments of one macro over all its calls.
pub const MAX_ARGUMENTS: usize = 40;
/// Characters on the card for the calls of all macros together. Names are always whole.
const ALL_CALLS: usize = 160;

/// What is known about where a print file comes from. That there is no record proves nothing: the
/// printer may have rewritten the file, and the notes are about one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The AI wrote exactly this content.
    Written,
    /// There is no record of that, but it is in the printer's folder for what the AI copies there.
    Stored,
    /// There is no record that the AI wrote it.
    NoRecord,
}

impl Origin {
    const fn words(self) -> &'static str {
        match self {
            Self::Written => "written by the AI",
            Self::Stored => "no record that the AI wrote it, but in the AI's folder",
            Self::NoRecord => "no record that the AI wrote it",
        }
    }
}

/// A macro of the printer in a print file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MacroCalls {
    /// Its name, in capitals.
    pub name: String,
    /// The first call as it is in the file, from the name on, without a comment and with one space
    /// for any run of spaces and tabs. Backslashes are doubled. At most [`MAX_FIRST_CALL`]
    /// characters.
    pub first: String,
    /// How often it is called.
    pub times: u32,
    /// The arguments that are not the same in all calls.
    pub differing: Vec<Differing>,
    /// Calls are written differently, but with the same arguments.
    pub respelled: bool,
}

/// An argument of a macro that is not the same in all calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Differing {
    /// Its name, in capitals.
    pub name: String,
    /// The smallest and the largest value, if all are plain numbers.
    pub range: Option<[String; 2]>,
    /// Not every call has it.
    pub sometimes: bool,
}

impl Differing {
    fn is_valid(&self) -> bool {
        let plain = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
        let number = |text: &String| {
            (1..=MAX_FIRST_CALL).contains(&text.len())
                && text
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-'))
        };
        (1..=MAX_FIRST_CALL).contains(&self.name.len())
            && self.name.bytes().all(plain)
            && self.range.iter().flatten().all(number)
    }

    /// How it differs. Only the name if its values cannot be summed up.
    fn words(&self) -> String {
        let name = &self.name;
        let or_none = if self.sometimes { " or none" } else { "" };
        match &self.range {
            Some([low, high]) if low == high => format!("{name} {low}{or_none}"),
            Some([low, high]) => format!("{name} from {low} to {high}{or_none}"),
            None => name.clone(),
        }
    }
}

impl MacroCalls {
    fn is_valid(&self) -> bool {
        let plain = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
        let begins = self.first.get(..self.name.len());
        (1..=MAX_COMMAND_NAME).contains(&self.name.len())
            && self.name.bytes().all(plain)
            && self.first.len() <= MAX_FIRST_CALL
            && begins.is_some_and(|begins| begins.eq_ignore_ascii_case(&self.name))
            && self.first.bytes().all(|b| matches!(b, b' '..=b'~'))
            && self.differing.len() <= MAX_ARGUMENTS
            && self.differing.iter().all(Differing::is_valid)
            && self.times > u32::from(self.respelled || !self.differing.is_empty())
    }

    /// How later calls differ from the first, for the end of the row. A call cannot look like
    /// this, because a semicolon starts a comment.
    fn differ(&self) -> String {
        if !self.differing.is_empty() {
            let all: Vec<String> = self.differing.iter().map(Differing::words).collect();
            format!("; later calls differ: {}", all.join(", "))
        } else if self.respelled {
            "; later calls differ in spelling only".to_owned()
        } else {
            String::new()
        }
    }

    /// The row on the card, with at most `most` characters of the first call. How others differ is
    /// never cut.
    fn row(&self, most: usize) -> String {
        let most = most.max(self.name.len());
        let shown: String = self.first.chars().take(most).collect();
        let cut = self.first.len().saturating_sub(shown.len());
        let mut row = format!("{}x {shown}", self.times);
        if cut > 0 {
            let _ = write!(row, "... +{cut}");
        }
        row + &self.differ()
    }
}

/// What a print file does, as far as reading it tells.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrintFile {
    /// Highest nozzle temperature it asks for, in degrees Celsius.
    pub nozzle: Option<u16>,
    /// Highest bed temperature.
    pub bed: Option<u16>,
    /// Macros of the printer in it.
    pub own_commands: Vec<MacroCalls>,
    /// The printer could not be asked whether it has these macros.
    #[serde(default)]
    pub unchecked: bool,
}

/// A part of a printer that heats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Heater {
    /// Where the plastic comes out.
    Nozzle,
    /// The plate.
    Bed,
}

/// Whether `name` can be used and shown as a file on a printer: exact, inside its folder, and
/// nothing that ends a quoted text, because Moonraker puts it into a command in quotes.
#[must_use]
pub fn is_file_name(name: &str) -> bool {
    is_exact(name) && is_inside(name) && !name.contains(['"', '\'', '\\'])
}

/// A direction and an axis: tenths of a millimetre on X, Y and Z.
pub type Tenths = [i32; 3];

/// What the printer would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PrinterAct {
    /// Store a file of the project. Starts nothing.
    Upload {
        /// The file.
        content: FileContent,
        /// Its name on the printer.
        to: String,
        /// The size of the file with that name on the printer, if there is one.
        replaces: Option<u64>,
        /// What it would do when printed.
        does: PrintFile,
        /// What is known about where it comes from.
        origin: Origin,
    },
    /// Print a file that is on the printer.
    Print {
        /// Its name there.
        file: String,
        /// The file, as it was read from the printer.
        content: FileContent,
        /// What it does.
        does: PrintFile,
        /// What is known about where it comes from.
        origin: Origin,
        /// How long it takes, as a comment in it says.
        minutes: Option<u32>,
    },
    /// Pause the print.
    Pause {
        /// What is printing, if the name can be shown.
        job: Option<String>,
    },
    /// Go on with a paused print.
    Resume {
        /// What was printing.
        job: Option<String>,
    },
    /// End the print for good.
    Cancel {
        /// What is printing.
        job: Option<String>,
    },
    /// Heat something, or let it cool with 0.
    Heat {
        /// What.
        heater: Heater,
        /// To how many degrees Celsius.
        celsius: u16,
        /// How warm it is now.
        now: u16,
    },
    /// Move the print head.
    Move {
        /// How far.
        by: Tenths,
        /// Where it is then.
        to: Tenths,
    },
    /// Move to the ends of these axes to find out where they are.
    Home {
        /// X, Y and Z.
        axes: [bool; 3],
    },
    /// Stop at once, once more. The first time nobody is asked.
    Stop,
    /// Restart the printer's firmware, after an emergency stop for example.
    Restart,
}

/// One act of one printer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrinterCall {
    /// The name the user gave it.
    pub printer: String,
    /// What it would do.
    pub act: PrinterAct,
}

const AXES: [&str; 3] = ["X", "Y", "Z"];

/// `tenths` of a millimetre as millimetres.
fn millimetres(tenths: i32) -> String {
    let sign = if tenths < 0 { "-" } else { "" };
    let size = tenths.unsigned_abs();
    match (size / 10, size % 10) {
        (whole, 0) => format!("{sign}{whole} mm"),
        (whole, part) => format!("{sign}{whole}.{part} mm"),
    }
}

impl PrintFile {
    fn is_valid(&self) -> bool {
        self.own_commands.len() <= MAX_OWN_COMMANDS
            && self.own_commands.iter().all(MacroCalls::is_valid)
    }

    fn describe(&self, origin: Origin, minutes: Option<u32>, card: &mut CardText) {
        let mut written = origin.words().to_owned();
        if let Some(minutes) = minutes {
            let (hours, minutes) = (minutes / 60, minutes % 60);
            // Whoever made the file can write anything into its comments.
            let _ = write!(written, "; a comment says {hours} h {minutes} min");
        }
        card.facts.push(("Where it comes from", written));
        let degrees = |most: Option<u16>| most.map_or_else(|| "?".to_owned(), |c| format!("{c} C"));
        let heat = match (self.nozzle, self.bed) {
            (None, None) => "not said in the file".to_owned(),
            (nozzle, bed) => format!("nozzle {}, bed {}", degrees(nozzle), degrees(bed)),
        };
        card.facts.push(("The file itself asks for at most", heat));
        if self.own_commands.is_empty() {
            return;
        }
        let mut label = if self.unchecked {
            "Macros, unchecked as the firmware is off: how often, first call"
        } else {
            "Macros of the printer: how often, and the first call"
        };
        // What short calls leave is for the long ones.
        let all = |most: usize| -> usize {
            let calls = self.own_commands.iter();
            calls
                .map(|own| own.first.len().min(most).saturating_add(own.differ().len()))
                .sum()
        };
        let each = (0..=MAX_FIRST_CALL).rev();
        let each = each
            .into_iter()
            .find(|most| all(*most) <= ALL_CALLS)
            .unwrap_or(0);
        for own in &self.own_commands {
            // Without a label a fact belongs to the one above it.
            card.facts.push((std::mem::take(&mut label), own.row(each)));
        }
        card.warnings.push(
            "Its macros run with values from the file and can move, heat or switch whatever the \
             printer's owner wrote them to.",
        );
    }
}

impl PrinterCall {
    /// The project file it takes, if it takes one.
    #[must_use]
    pub const fn takes_file(&self) -> bool {
        matches!(self.act, PrinterAct::Upload { .. })
    }

    /// Checks that it can be shown as exactly what it is.
    ///
    /// # Errors
    /// A sentence for the model.
    pub fn validate(&self) -> Result<(), &'static str> {
        const NAME: &str = "The card can only show names of plain letters, digits and signs \
                            (ASCII), up to 200, so this was refused. The user can do it on the \
                            printer's own page.";
        if !is_exact(&self.printer) {
            return Err(NAME);
        }
        let (name, content, does) = match &self.act {
            PrinterAct::Upload {
                content, to, does, ..
            } => (Some(to), Some(content), Some(does)),
            PrinterAct::Print {
                file,
                content,
                does,
                ..
            } => (Some(file), Some(content), Some(does)),
            PrinterAct::Pause { job } | PrinterAct::Resume { job } | PrinterAct::Cancel { job } => {
                (job.as_ref(), None, None)
            }
            PrinterAct::Move { by, .. } if *by == [0; 3] => return Err("That moves nothing."),
            PrinterAct::Home { axes } if *axes == [false; 3] => return Err("Name an axis."),
            _ => (None, None, None),
        };
        if name.is_some_and(|name| !is_file_name(name)) {
            return Err(NAME);
        }
        if content.is_some_and(|content| !is_sha256(&content.sha256)) {
            return Err("A checksum is missing.");
        }
        if does.is_some_and(|does| !does.is_valid()) {
            return Err("What the file does cannot be shown.");
        }
        if matches!(&self.act, PrinterAct::Print { does, .. } if does.unchecked) {
            return Err("The printer could not be asked for its macros.");
        }
        Ok(())
    }

    /// The question and the word on the button.
    pub(crate) const fn question(&self) -> (&'static str, &'static str) {
        match &self.act {
            PrinterAct::Upload { .. } => ("Copy this file to a printer?", "Copy"),
            PrinterAct::Print { .. } => ("Start this print now?", "Print"),
            PrinterAct::Pause { .. } => ("Pause the print?", "Pause"),
            PrinterAct::Resume { .. } => ("Go on with the paused print?", "Resume"),
            PrinterAct::Cancel { .. } => ("End this print for good?", "End print"),
            PrinterAct::Heat {
                heater: Heater::Nozzle,
                celsius: 1..,
                ..
            } => ("Heat the nozzle of this printer?", "Heat"),
            PrinterAct::Heat {
                heater: Heater::Bed,
                celsius: 1..,
                ..
            } => ("Heat the bed of this printer?", "Heat"),
            PrinterAct::Heat {
                heater: Heater::Nozzle,
                ..
            } => ("Turn the nozzle's heater off?", "Turn off"),
            PrinterAct::Heat {
                heater: Heater::Bed,
                ..
            } => ("Turn the bed's heater off?", "Turn off"),
            PrinterAct::Move { .. } => ("Move this printer?", "Move"),
            PrinterAct::Home { .. } => ("Home this printer?", "Home"),
            PrinterAct::Stop => ("Stop this printer at once?", "Stop"),
            PrinterAct::Restart => ("Restart this printer's firmware?", "Restart"),
        }
    }

    /// Adds what will happen to `card`, whose details are the project file for an upload.
    pub(crate) fn describe(&self, card: &mut CardText) {
        match &self.act {
            PrinterAct::Upload { .. } => {}
            PrinterAct::Print { file, .. } => card.details.clone_from(file),
            _ => card.details.clone_from(&self.printer),
        }
        card.facts.push(("Printer", self.printer.clone()));
        match &self.act {
            PrinterAct::Upload {
                content,
                to,
                replaces,
                does,
                origin,
            } => {
                card.facts.push(("Name on the printer", to.clone()));
                card.facts.push(("Content", content.describe()));
                if let Some(old) = replaces {
                    let old = format!("a file of {old} bytes, which is lost");
                    card.facts.push(("Replaces there", old));
                }
                does.describe(*origin, None, card);
                card.warnings
                    .push("This only stores the file. Printing it asks again.");
            }
            PrinterAct::Print {
                does,
                minutes,
                origin,
                ..
            } => {
                does.describe(*origin, *minutes, card);
                card.warnings.push(
                    "It heats and moves by itself until it is done. Look that the bed is empty, \
                     and stay near. Trellis did not check its moves.",
                );
            }
            PrinterAct::Pause { job } => {
                describe_job(job.as_deref(), card);
                card.warnings
                    .push("The head moves aside, and heaters may stay on.");
            }
            PrinterAct::Resume { job } => {
                describe_job(job.as_deref(), card);
                card.warnings
                    .push("The printer heats up again if it cooled, and moves by itself.");
            }
            PrinterAct::Cancel { job } => {
                describe_job(job.as_deref(), card);
                card.warnings
                    .push("The print cannot be continued afterwards. The head moves aside.");
            }
            PrinterAct::Heat { celsius, now, .. } => {
                card.facts.push(("Now", format!("{now} C")));
                card.facts.push(("Then", format!("{celsius} C")));
                if *celsius > 0 {
                    card.warnings.push(
                        "It is hot enough to burn, and stays so until it is turned off or the \
                         printer does that itself after a while.",
                    );
                }
            }
            PrinterAct::Move { by, to } => describe_move(by, to, card),
            PrinterAct::Home { axes } => {
                let names = AXES.iter().zip(axes).filter(|(_, wanted)| **wanted);
                let names: Vec<&str> = names.map(|(name, _)| *name).collect();
                card.facts.push(("Axes", names.join(", ")));
                card.warnings.push(
                    "The head moves to the ends of these axes, across the whole printer. Look \
                     that nothing is in the way.",
                );
            }
            PrinterAct::Stop => card.warnings.push(
                "The AI stopped it once already since your last message. Motors and heaters go off \
                 at once, and a print is lost.",
            ),
            PrinterAct::Restart => card
                .warnings
                .push("The printer can heat and move again afterwards. Look first why it stopped."),
        }
    }
}

fn describe_job(job: Option<&str>, card: &mut CardText) {
    let job = job.unwrap_or("a file whose name cannot be shown here");
    card.facts.push(("Print", job.to_owned()));
}

fn describe_move(by: &Tenths, to: &Tenths, card: &mut CardText) {
    const LABELS: [&str; 3] = [
        "Left or right (X)",
        "Front or back (Y)",
        "Nozzle and bed (Z)",
    ];
    for (axis, ((label, by), to)) in LABELS.iter().zip(by).zip(to).enumerate() {
        if *by == 0 {
            continue;
        }
        let size = millimetres(by.abs());
        let mut text = match (axis, *by > 0) {
            (2, true) => format!("{size} further apart"),
            (2, false) => format!("{size} closer together"),
            (_, true) => format!("{size} towards higher numbers"),
            (_, false) => format!("{size} towards lower numbers"),
        };
        let _ = write!(text, ", to {}", millimetres(*to));
        card.facts.push((label, text));
    }
    card.warnings
        .push("Look that nothing is in the way of the head.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workshop_call::{WorkshopCall, WorkshopStep};

    fn content() -> FileContent {
        FileContent {
            bytes: 9,
            sha256: "ab".repeat(32),
        }
    }

    fn call(act: PrinterAct) -> WorkshopCall {
        let printer = PrinterCall {
            printer: "voron-a".to_owned(),
            act,
        };
        WorkshopCall {
            project: "/home/me/lamp".to_owned(),
            path: if printer.takes_file() { "a.gcode" } else { "" }.to_owned(),
            step: WorkshopStep::Printer(printer),
            digest: "0".repeat(64),
        }
    }

    fn calls(name: &str, first: &str) -> MacroCalls {
        MacroCalls {
            name: name.to_owned(),
            first: first.to_owned(),
            times: 1,
            differing: Vec::new(),
            respelled: false,
        }
    }

    fn print(file: &str, own: &[&str]) -> PrinterAct {
        PrinterAct::Print {
            file: file.to_owned(),
            content: content(),
            does: PrintFile {
                nozzle: Some(245),
                bed: None,
                own_commands: own.iter().map(|&name| calls(name, name)).collect(),
                unchecked: false,
            },
            origin: Origin::Written,
            minutes: Some(135),
        }
    }

    #[test]
    fn each_card_names_the_printer_and_says_what_happens() {
        let job = || Some("lamp.gcode".to_owned());
        let heat = |heater, celsius| PrinterAct::Heat {
            heater,
            celsius,
            now: 21,
        };
        let upload = PrinterAct::Upload {
            content: content(),
            to: "trellis/a.gcode".to_owned(),
            replaces: Some(7),
            does: PrintFile::default(),
            origin: Origin::NoRecord,
        };
        for (act, title, said) in [
            (
                upload,
                "Copy this file to a printer?",
                "a file of 7 bytes, which is lost",
            ),
            (PrinterAct::Stop, "Stop this printer at once?", "voron-a"),
            (
                PrinterAct::Pause { job: job() },
                "Pause the print?",
                "lamp.gcode",
            ),
            (
                PrinterAct::Resume { job: job() },
                "Go on with the paused print?",
                "lamp.gcode",
            ),
            (
                PrinterAct::Cancel { job: None },
                "End this print for good?",
                "a file whose name cannot be shown here",
            ),
            (
                heat(Heater::Nozzle, 200),
                "Heat the nozzle of this printer?",
                "200 C",
            ),
            (
                heat(Heater::Bed, 60),
                "Heat the bed of this printer?",
                "60 C",
            ),
            (
                heat(Heater::Nozzle, 0),
                "Turn the nozzle's heater off?",
                "0 C",
            ),
            (heat(Heater::Bed, 0), "Turn the bed's heater off?", "0 C"),
            (
                PrinterAct::Move {
                    by: [0, 0, -15],
                    to: [0, 0, 185],
                },
                "Move this printer?",
                "1.5 mm closer together, to 18.5 mm",
            ),
            (
                PrinterAct::Move {
                    by: [100, 0, 0],
                    to: [600, 0, 185],
                },
                "Move this printer?",
                "10 mm towards higher numbers, to 60 mm",
            ),
            (
                PrinterAct::Home {
                    axes: [true, true, false],
                },
                "Home this printer?",
                "X, Y",
            ),
            (
                PrinterAct::Restart,
                "Restart this printer's firmware?",
                "voron-a",
            ),
        ] {
            let call = call(act);
            assert_eq!(call.validate(), Ok(()));
            let card = call.card_text();
            assert_eq!(card.title, title);
            assert!(card.is_plain(), "{card:?}");
            assert_eq!(card.chat, None, "there is no standing yes for a printer");
            let has = |text: &str| card.facts.iter().any(|(_, fact)| fact == text);
            assert!(has("voron-a") && has(said), "{title}: {card:?}");
        }
    }

    #[test]
    fn a_print_card_says_what_is_known_and_how() {
        for wanted in [
            "nozzle 245 C, bed ?",
            "written by the AI; a comment says 2 h 15 min",
        ] {
            let card = call(print("lamp.gcode", &[])).card_text();
            assert_eq!(card.title, "Start this print now?");
            let said = card.facts.iter().any(|(_, fact)| fact == wanted);
            assert!(said, "{wanted}: {card:?}");
        }
    }

    /// The printer may have rewritten the file, so no record proves nothing.
    #[test]
    fn no_card_says_that_the_ai_did_not_write_a_file() {
        for (from, wanted) in [
            (
                Origin::Stored,
                "no record that the AI wrote it, but in the AI's folder;",
            ),
            (Origin::NoRecord, "no record that the AI wrote it;"),
        ] {
            let mut act = print("lamp.gcode", &[]);
            if let PrinterAct::Print { origin, .. } = &mut act {
                *origin = from;
            }
            let card = call(act).card_text();
            let said = card.facts.iter().any(|(_, fact)| fact.starts_with(wanted));
            assert!(said && card.is_plain(), "{card:?}");
        }
    }

    #[test]
    fn a_card_shows_a_call_of_each_macro_and_what_macros_can_do() {
        let rows = |own: Vec<MacroCalls>| {
            let mut act = print("lamp.gcode", &[]);
            if let PrinterAct::Print { does, .. } = &mut act {
                does.own_commands = own;
            }
            let call = call(act);
            assert_eq!(call.validate(), Ok(()));
            let card = call.card_text();
            assert!(card.is_plain() && card.warnings.concat().contains("switch whatever"));
            let facts = card.facts.into_iter();
            let mut own = facts.skip_while(|(label, _)| !label.starts_with("Macros"));
            let first = own.next().map(|(_, row)| row);
            // The others have no label, so they belong to it.
            let more = own.take_while(|(label, _)| label.is_empty());
            first
                .into_iter()
                .chain(more.map(|(_, row)| row))
                .collect::<Vec<_>>()
        };
        let long = format!("purge_line {}", "x".repeat(MAX_FIRST_CALL - 11));
        let purge = MacroCalls {
            times: 3,
            ..calls("PURGE_LINE", &long)
        };
        let start = calls("PRINT_START", "PRINT_START BED=60 \\\\ EXTRUDER=210");
        assert_eq!(
            rows(vec![start.clone(), purge.clone()]),
            [format!("1x {}", start.first), format!("3x {long}")]
        );
        // More of them leave less room for each.
        let many = rows(vec![purge; MAX_OWN_COMMANDS]);
        let each = ALL_CALLS / MAX_OWN_COMMANDS;
        let cut = MAX_FIRST_CALL - each;
        let row = format!("3x {}... +{cut}", long.get(..each).unwrap_or_default());
        assert_eq!(many, vec![row; MAX_OWN_COMMANDS]);
        let without = call(print("a", &[])).card_text().warnings.concat();
        assert!(!without.contains("macros"), "{without}");
    }

    #[test]
    fn calls_that_differ_never_look_alike() {
        let differ = |name: &str, range: Option<[&str; 2]>, sometimes| Differing {
            name: name.to_owned(),
            range: range.map(|range| range.map(str::to_owned)),
            sometimes,
        };
        let mut own = MacroCalls {
            times: 240,
            differing: vec![differ("Z_ADJUST", Some(["-2", "0"]), false)],
            ..calls("SET_Z", "SET_Z Z_ADJUST=0")
        };
        let row = "240x SET_Z Z_ADJUST=0; later calls differ: Z_ADJUST from -2 to 0";
        assert_eq!(own.row(120), row);
        // However little room there is.
        assert!(
            own.row(0)
                .ends_with("later calls differ: Z_ADJUST from -2 to 0")
        );
        own.differing = vec![
            differ("S", Some(["5", "5"]), true),
            differ("T", Some(["1", "2"]), true),
            differ("MSG", None, false),
        ];
        assert!(
            own.row(120)
                .ends_with("differ: S 5 or none, T from 1 to 2 or none, MSG")
        );
        assert!(own.is_valid());
        own.times = 1;
        assert!(!own.is_valid(), "one call cannot differ");
        own.times = 2;
        for odd in [
            differ("a b", None, false),
            differ("A", Some(["1", "2, B"]), false),
        ] {
            own.differing = vec![odd];
            assert!(!own.is_valid(), "{own:?}");
        }
        (own.differing, own.respelled) = (Vec::new(), true);
        assert!(
            own.row(120)
                .ends_with("; later calls differ in spelling only")
        );
    }

    #[test]
    fn heating_and_printing_warn_and_turning_off_does_not() {
        let warnings = |act| call(act).card_text().warnings;
        let heat = |celsius| PrinterAct::Heat {
            heater: Heater::Bed,
            celsius,
            now: 21,
        };
        assert!(warnings(heat(60)).concat().contains("burn"));
        assert_eq!(warnings(heat(0)), Vec::<&str>::new());
        assert!(
            warnings(print("a", &[]))
                .concat()
                .contains("did not check its moves")
        );
    }

    #[test]
    fn what_cannot_be_shown_is_refused() {
        assert_eq!(
            call(print("cube v2.gcode", &["PRINT_START"])).validate(),
            Ok(())
        );
        for file in [
            "",
            "../a",
            "/a",
            "gr\u{fc}n.gcode",
            "a\u{202e}b",
            "a\nb",
            "a     b",
            "a\" X=1.gcode",
            "it's.gcode",
            "a\\b",
        ] {
            assert!(call(print(file, &[])).validate().is_err(), "{file:?}");
        }
        for own in ["", "print_start", "A B", &"A".repeat(MAX_COMMAND_NAME + 1)] {
            assert!(call(print("a", &[own])).validate().is_err(), "{own:?}");
        }
        for odd in [
            calls("PRINT_START", "SOMETHING_ELSE"),
            calls("PRINT_START", "PRINT_START A=\u{202e}"),
            calls("PRINT_START", "PRINT_START\tA=1"),
            calls("A", &"A".repeat(MAX_FIRST_CALL + 1)),
            MacroCalls {
                times: 0,
                ..calls("A", "A")
            },
        ] {
            let mut act = print("a", &[]);
            if let PrinterAct::Print { does, .. } = &mut act {
                does.own_commands = vec![odd.clone()];
            }
            assert!(call(act).validate().is_err(), "{odd:?}");
        }
        assert!(
            call(print("a", &["A"; MAX_OWN_COMMANDS + 1]))
                .validate()
                .is_err()
        );
        // Printing needs the printer's word about the macros, storing does not.
        let mut unchecked = print("a", &["PRINT_START"]);
        if let PrinterAct::Print { does, .. } = &mut unchecked {
            does.unchecked = true;
        }
        assert!(call(unchecked).validate().is_err());
        let still = PrinterAct::Move {
            by: [0; 3],
            to: [0; 3],
        };
        assert!(call(still).validate().is_err());
        assert!(
            call(PrinterAct::Home { axes: [false; 3] })
                .validate()
                .is_err()
        );
        // An upload has a project file, everything else none.
        let mut with_file = call(PrinterAct::Restart);
        with_file.path = "a".to_owned();
        assert!(with_file.validate().is_err());
    }
}
