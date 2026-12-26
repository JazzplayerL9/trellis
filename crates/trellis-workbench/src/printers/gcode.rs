//! Reading a print file (G-code) for what must not be in it.
//!
//! A print file is a program for the printer. Klipper runs the lines one by one, and besides
//! moving and heating they can switch pins, change the printer's config, put a button in its
//! web page or, with a common extension, run programs on the printer's computer. So this is an
//! allow list. A line may be
//! * a command in [`known`], with the arguments and values it has there: what a
//!   slicer writes for Klipper; or
//! * a macro that the printer itself says it has, whose name is shown on the card.
//!
//! Everything else refuses the file, and so do the names in the list of what is never sent, also
//! if the printer has a macro of that name. If the printer could not be asked for its macros, the
//! unknown names are given back as unchecked ([`PrintFile::unchecked`]); a print is only started
//! with a checked file.
//!
//! It splits a line as Klipper does (`klippy/gcode.py`): case does not matter, spaces are
//! optional (`m104s300`), and there may be a line number. Whatever Klipper or something on the
//! way might read differently is refused: control characters, letters outside ASCII, quotes in
//! known commands, a carriage return that does not end a line, also in a comment.
//!
//! Numbers of macros that look like temperatures by their name have to be plain numbers within
//! the limits. A height below zero is refused where it is certain or cannot be told.
//!
//! What it cannot tell: whether the moves make sense, and what a macro does, also with the
//! numbers it gets.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **Klipper** (GPL-3.0, documentation and behaviour only): *G-Codes*, *Command templates*.
//! * **`OrcaSlicer`** (AGPL-3.0, run as a program): what version 2.5.4 writes for a Klipper
//!   printer was looked at in files made from its own Voron profiles.

use trellis_proto::printer_call::{MAX_COMMAND_NAME, PrintFile};

use super::calls::Calls;
use super::config::PrinterLimits;
use super::known::{self, Takes, Value};

/// Longest command without its comment, in bytes. The outline of an object is one.
const MAX_COMMAND: usize = 16 * 1024;

/// Reads a print file piece by piece.
#[derive(Debug)]
pub struct Scanner {
    limits: PrinterLimits,
    /// The printer's macros, if it could be asked.
    macros: Option<Vec<String>>,
    found: PrintFile,
    calls: Calls,
    /// The command being read, without its comment.
    command: Vec<u8>,
    in_comment: bool,
    after_cr: bool,
    refused: Option<String>,
    commands: u64,
    /// Whether `Z` is a distance from where the head is.
    relative: bool,
    /// The height, if it is known.
    height: Option<f64>,
}

impl Scanner {
    /// One that holds the file to `limits` and to the printer's `macros`, in capitals.
    #[must_use]
    pub fn new(limits: PrinterLimits, macros: Option<Vec<String>>) -> Self {
        Self {
            limits,
            macros,
            found: PrintFile::default(),
            calls: Calls::default(),
            command: Vec::new(),
            in_comment: false,
            after_cr: false,
            refused: None,
            commands: 0,
            relative: false,
            height: None,
        }
    }

    /// Reads on.
    pub fn read(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while self.refused.is_none() && !rest.is_empty() {
            let end = rest.iter().position(|b| *b == b'\n');
            let (line, after) = rest.split_at(end.unwrap_or(rest.len()));
            self.returns(line);
            // In a comment too: what shows the file may take them for something else.
            let odd = |b: &u8| b.is_ascii_control() && !matches!(b, b'\t' | b'\r');
            if line.iter().any(odd) {
                self.refuse("there are control characters in it");
            }
            if !self.in_comment {
                let comment = line.iter().position(|b| *b == b';');
                self.in_comment = comment.is_some();
                let command = line.get(..comment.unwrap_or(line.len()));
                self.command.extend_from_slice(command.unwrap_or_default());
                if self.command.len() > MAX_COMMAND {
                    self.refuse("a command is too long");
                }
            }
            if end.is_some() && self.refused.is_none() {
                self.end_of_line();
            }
            // Without the end of the line itself.
            rest = after.get(1..).unwrap_or_default();
        }
    }

    /// Notices a carriage return in `line` that is not at its very end.
    fn returns(&mut self, line: &[u8]) {
        let Some((last, before)) = line.split_last() else {
            return;
        };
        if self.after_cr || before.contains(&b'\r') {
            self.refuse(LONE_CR);
        }
        self.after_cr = *last == b'\r';
    }

    fn refuse(&mut self, why: &str) {
        self.refused.get_or_insert_with(|| why.to_owned());
    }

    /// What the file does, or why it may not be stored or printed, in words for the model.
    ///
    /// # Errors
    /// The reason.
    pub fn finish(mut self) -> Result<PrintFile, String> {
        if self.after_cr {
            self.refuse(LONE_CR);
        }
        if self.refused.is_none() {
            self.end_of_line();
        }
        match self.refused {
            Some(why) => Err(why),
            None if self.commands == 0 => Err("there are no commands in it".to_owned()),
            None => {
                self.found.own_commands = self.calls.finish();
                Ok(self.found)
            }
        }
    }

    fn end_of_line(&mut self) {
        let line = std::mem::take(&mut self.command);
        self.in_comment = false;
        self.after_cr = false;
        if let Err(why) = self.command(line.trim_ascii()) {
            self.refused = Some(why);
        }
    }

    fn command(&mut self, line: &[u8]) -> Result<(), String> {
        if line.is_empty() {
            return Ok(());
        }
        self.commands = self.commands.saturating_add(1);
        // Only text for the display may have other letters. It cannot hide the command, which
        // is what comes first.
        let start = line.get(..4).unwrap_or_default();
        if start.eq_ignore_ascii_case(b"M117") && matches!(line.get(4), None | Some(b' ')) {
            if line.iter().any(u8::is_ascii_control) {
                return Err("there are control characters in it".to_owned());
            }
            return Ok(());
        }
        let plain = |b: &u8| b.is_ascii_graphic() || matches!(b, b' ' | b'\t');
        if !line.iter().all(plain) {
            return Err("there are characters in it that are not plain ASCII".to_owned());
        }
        let text = String::from_utf8_lossy(line).to_ascii_uppercase();
        let words = split(&text);
        let (name, letters) = named(&words);
        if name.is_empty() {
            return Err("there is something in it that is not a command".to_owned());
        }
        if known::NEVER.contains(&name.as_str()) {
            return Err(format!(
                "it has the command {name}, which Trellis never sends"
            ));
        }
        let pairs = pairs(&text, &name);
        self.temperatures(&name, letters, pairs.as_deref().unwrap_or_default())?;
        match known::takes(&name) {
            Some(Takes::Letters(may)) => arguments(&name, letters, may)?,
            Some(Takes::Pairs(may)) => {
                if text.contains(['"', '\'', '\\']) {
                    return Err(format!("{name} in it has quotes"));
                }
                arguments(&name, &pairs?, may)?;
            }
            None => self.own(&name, line, letters)?,
        }
        self.heights(&name, letters)
    }

    /// A command that is not a known one: a macro, or nothing Trellis lets through.
    fn own(&mut self, name: &str, line: &[u8], letters: &[Argument]) -> Result<(), String> {
        let plain = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
        if name.len() > MAX_COMMAND_NAME || !name.bytes().all(plain) {
            return Err("it has a command with a name that cannot be shown".to_owned());
        }
        match &self.macros {
            Some(macros) if !macros.iter().any(|known| known == name) => {
                return Err(format!(
                    "{name} in it is neither a command Trellis lets through nor a macro of this \
                     printer"
                ));
            }
            Some(_) => {}
            None => self.found.unchecked = true,
        }
        let call = visible(unnumbered(line));
        let begins = call.get(..name.len());
        // `M 600` is the same command, but is not what it looks like.
        if !begins.is_some_and(|begins| begins.eq_ignore_ascii_case(name)) {
            return Err(format!("{name} in it is not written plainly"));
        }
        if is_classic(name) {
            // What stands between the name and the first letter would be in no argument.
            let after = call.get(name.len()..).unwrap_or_default().trim_start();
            if !after.is_empty() && !after.starts_with(|c: char| c.is_ascii_alphabetic()) {
                return Err(format!("the arguments of {name} in it are not clear"));
            }
            return self.calls.add(name, &call, letters);
        }
        // As it is written: a macro sees small letters too.
        let given = pairs(&String::from_utf8_lossy(line), name)?;
        self.calls.add(name, &call, &given)
    }

    fn temperatures(
        &mut self,
        name: &str,
        letters: &[Argument],
        pairs: &[Argument],
    ) -> Result<(), String> {
        let of = |list: &[Argument], key: &str| -> Vec<String> {
            let list = list.iter().filter(|(name, _)| name == key);
            list.map(|(_, value)| value.clone()).collect()
        };
        let (values, bed) = match name {
            "M104" | "M109" => (of(letters, "S"), false),
            "M140" | "M190" | "M141" | "M191" => (of(letters, "S"), true),
            "SET_HEATER_TEMPERATURE" => match of(pairs, "HEATER").as_slice() {
                [heater] => (of(pairs, "TARGET"), !heater.starts_with("EXTRUDER")),
                _ => return Err("a heater in it is not named clearly".to_owned()),
            },
            _ if known::takes(name).is_some() => return Ok(()),
            // A macro: PRINT_START BED=100 EXTRUDER=240
            _ => {
                const HOT: [&str; 7] = [
                    "TEMP", "TARGET", "BED", "EXTRUDER", "HOTEND", "NOZZLE", "CHAMBER",
                ];
                let is = |key: &str, words: &[&str]| words.iter().any(|word| key.contains(word));
                // M600 EXTRUDER300
                let letters = if is_classic(name) { letters } else { &[] };
                let all = pairs.iter().chain(letters);
                let hot = all.filter(|(key, _)| is(key, &HOT));
                for (key, value) in hot {
                    self.heat(value, is(key, &["BED", "CHAMBER"]))?;
                }
                return Ok(());
            }
        };
        values.iter().try_for_each(|value| self.heat(value, bed))
    }

    fn heat(&mut self, value: &str, bed: bool) -> Result<(), String> {
        let (most, what) = if bed {
            (self.limits.bed_max, "bed or another heater")
        } else {
            (self.limits.nozzle_max, "nozzle")
        };
        let wanted = plain_number(value)
            .filter(|wanted| *wanted >= 0.0)
            .ok_or("a temperature in it is not a plain number")?;
        if wanted > f64::from(most) {
            return Err(format!(
                "it heats the {what} above the limit of {most} C in printers.toml"
            ));
        }
        // The next whole degree up.
        let whole = (0..=most).find(|whole| f64::from(*whole) >= wanted);
        let seen = if bed {
            &mut self.found.bed
        } else {
            &mut self.found.nozzle
        };
        *seen = (*seen).max(whole);
        Ok(())
    }

    /// Follows the height, and refuses one below zero.
    fn heights(&mut self, name: &str, letters: &[Argument]) -> Result<(), String> {
        match name {
            "G90" => self.relative = false,
            "G91" => self.relative = true,
            "G0" | "G1" | "G2" | "G3" => {
                for (_, value) in letters.iter().filter(|(key, _)| key == "Z") {
                    let z = plain_number(value).ok_or("a height in it cannot be read")?;
                    let to = if self.relative {
                        self.height.map(|height| height + z)
                    } else {
                        Some(z)
                    };
                    let below = to.map_or(z < 0.0, |to| to < -1e-6);
                    if below {
                        return Err("it moves the nozzle below the bed, or down from a height \
                                    that is not known"
                            .to_owned());
                    }
                    self.height = to;
                }
            }
            // What a macro does to the mode is not known either; a slicer sets it afterwards.
            _ if known::keeps_height(name) => {}
            _ => self.height = None,
        }
        Ok(())
    }
}

const LONE_CR: &str = "there is a carriage return in it that does not end a line";

/// A name and its value.
type Argument = (String, String);

/// `text` as a number, if it is digits with at most one point and a minus before them.
pub(super) fn plain_number(text: &str) -> Option<f64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let plain = digits.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let some = digits.bytes().any(|b| b.is_ascii_digit());
    // More than one point is no number for `parse`.
    text.parse().ok().filter(|_| plain && some)
}

/// Checks `given` against what the known command `name` `may` have.
fn arguments(name: &str, given: &[Argument], may: &[(&str, Value)]) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    for (key, value) in given {
        let fine = match may.iter().find(|(known, _)| known == key).map(|may| &may.1) {
            None => false,
            Some(Value::Number(low, high)) => {
                plain_number(value).is_some_and(|number| (*low..=*high).contains(&number))
            }
            Some(Value::Flag) => value.is_empty() || value == "0",
            Some(Value::Word) => {
                let plain = |b: u8| b.is_ascii_alphanumeric() || b"_.-+()#@,".contains(&b);
                !value.is_empty() && value.bytes().all(plain)
            }
            Some(Value::Points) => {
                let plain = |b: u8| b.is_ascii_digit() || b"[],.-".contains(&b);
                !value.is_empty() && value.bytes().all(plain)
            }
        };
        if !fine || seen.contains(&key.as_str()) {
            return Err(format!(
                "{name} in it has an argument or a value that Trellis does not let through"
            ));
        }
        seen.push(key);
    }
    if name == "G92" && seen.is_empty() {
        return Err("G92 in it resets where the head is".to_owned());
    }
    Ok(())
}

/// `text`, in capitals, as runs of letters each with what follows it, as Klipper splits it. The
/// first pair has no letters.
fn split(text: &str) -> Vec<(String, String)> {
    let mut pairs = vec![(String::new(), String::new())];
    let mut in_name = false;
    for c in text.chars() {
        let letter = c.is_ascii_uppercase() || c == '_';
        if letter && !in_name || c == '*' {
            pairs.push((String::new(), String::new()));
        }
        in_name = letter;
        if let Some((name, value)) = pairs.last_mut() {
            if letter || c == '*' {
                name.push(c);
            } else {
                value.push(c);
            }
        }
    }
    for (_, value) in &mut pairs {
        *value = value.trim().to_owned();
    }
    pairs
}

/// The command in `words`, after a line number if there is one, and its arguments.
fn named(words: &[(String, String)]) -> (String, &[(String, String)]) {
    let (before, mut rest) = match words {
        [(_, before), rest @ ..] => (before.as_str(), rest),
        [] => ("", words),
    };
    if !before.is_empty() {
        return (String::new(), &[]);
    }
    if let [(name, _), after @ ..] = rest
        && name == "N"
    {
        rest = after;
    }
    match rest {
        [(name, number), arguments @ ..] => {
            let number = number.split_whitespace().next().unwrap_or_default();
            (format!("{name}{number}"), arguments)
        }
        [] => (String::new(), &[]),
    }
}

/// Whether `name` is a letter and a number, such as `M600`. Klipper reads the arguments of such
/// a command as letters with a number after each, also if it is a macro.
fn is_classic(name: &str) -> bool {
    let number = name.strip_prefix(|c: char| c.is_ascii_uppercase());
    number.is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
}

/// `line` without the line number that [`named`] skips.
fn unnumbered(line: &[u8]) -> &[u8] {
    let letter = |b: &u8| b.is_ascii_alphabetic() || matches!(b, b'_' | b'*');
    match line {
        [b'N' | b'n', rest @ ..] if !rest.first().is_some_and(letter) => {
            let next = rest.iter().position(letter).unwrap_or(rest.len());
            rest.get(next..).unwrap_or_default()
        }
        _ => line,
    }
}

/// `line` as printable ASCII, so that everything in it can be seen. Any run of spaces and tabs is
/// one space, so that nothing is pushed out of sight.
fn visible(line: &[u8]) -> String {
    let mut text = String::new();
    for byte in line {
        match byte {
            b' ' | b'\t' if text.ends_with(' ') => {}
            b'\t' => text.push(' '),
            b'\\' => text.push_str("\\\\"),
            b' '..=b'~' => text.push(char::from(*byte)),
            _ => text.extend(byte.escape_ascii().map(char::from)),
        }
    }
    text
}

/// The `KEY=value` arguments of the command `name` in `text`, the keys in capitals, without quotes. An error if there
/// is anything else and the command is not one of a letter and a number, which has other
/// arguments.
fn pairs(text: &str, name: &str) -> Result<Vec<Argument>, String> {
    let plain: String = text
        .chars()
        .filter(|c| !matches!(c, '"' | '\'' | '\\'))
        .collect();
    let after = plain
        .to_ascii_uppercase()
        .find(name)
        .map(|at| at.saturating_add(name.len()));
    let rest = after
        .and_then(|after| plain.get(after..))
        .unwrap_or_default();
    let classic = is_classic(name);
    let mut pairs = Vec::new();
    for word in rest.split_whitespace() {
        match word.split_once('=') {
            Some((key, value)) if !key.is_empty() && !value.contains('=') => {
                pairs.push((key.to_ascii_uppercase(), value.to_owned()));
            }
            _ if classic => {}
            _ => return Err(format!("the arguments of {name} in it are not clear")),
        }
    }
    Ok(pairs)
}

#[cfg(test)]
#[path = "gcode_tests.rs"]
mod tests;
