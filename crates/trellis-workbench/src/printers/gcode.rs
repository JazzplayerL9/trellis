//! Reading a print file (G-code) for what must not be in it.
//!
//! A print file is a program for the printer. Klipper runs the lines one by one, and besides
//! the standard commands also macros from the printer's own config and commands that change that
//! config or, with a common extension, run programs on the printer's computer. This reads the
//! whole file before it is stored or printed:
//! * temperatures above the limits refuse the file;
//! * commands in [`NEVER`] refuse it;
//! * a command that is neither those nor in [`KNOWN`] is one of the printer's own; its name is
//!   shown on the card.
//!
//! It splits a line as Klipper does (`klippy/gcode.py`), which is more lenient than it looks:
//! case does not matter, spaces are optional (`m104s300`), and there may be a line number. What
//! Klipper might read differently from this is refused: control characters, letters outside
//! ASCII, very long commands.
//!
//! What it cannot tell: whether the moves make sense, and what a macro does with the numbers it
//! gets. Numbers of macros that look like temperatures are held to the limits all the same.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **Klipper** (GPL-3.0, documentation and behaviour only): *G-Codes*, *Command templates*.

use trellis_proto::printer_call::{MAX_COMMAND_NAME, MAX_OWN_COMMANDS, PrintFile};

use super::config::PrinterLimits;

/// Longest command without its comment, in bytes.
const MAX_COMMAND: usize = 1024;

/// Commands that never are in a file the AI may store or print.
const NEVER: &[&str] = &[
    // Programs, files and settings
    "RUN_SHELL_COMMAND",
    "SAVE_CONFIG",
    "SAVE_VARIABLE",
    "SET_GCODE_VARIABLE",
    "UPDATE_DELAYED_GCODE",
    "RESTART",
    "FIRMWARE_RESTART",
    "SDCARD_PRINT_FILE",
    "SDCARD_RESET_FILE",
    "M20",
    "M21",
    "M23",
    "M24",
    "M25",
    "M26",
    "M27",
    "M28",
    "M29",
    "M30",
    "M32",
    "M112",
    "M500",
    "M501",
    "M502",
    "M997",
    "M999",
    // Movement without the usual checks, and motor currents
    "FORCE_MOVE",
    "STEPPER_BUZZ",
    "MANUAL_STEPPER",
    "SET_KINEMATIC_POSITION",
    "SET_STEPPER_ENABLE",
    "SET_TMC_CURRENT",
    "SET_TMC_FIELD",
    "INIT_TMC",
    "SET_DIGIPOT",
    "M906",
    "M211",
    // Calibration
    "PID_CALIBRATE",
    "MPC_CALIBRATE",
    "SHAPER_CALIBRATE",
    "PROBE_CALIBRATE",
    "Z_ENDSTOP_CALIBRATE",
    "MANUAL_PROBE",
    "DELTA_CALIBRATE",
    "BLTOUCH_STORE",
    "SET_HEATER_PID",
    "SET_IDLE_TIMEOUT",
    "M301",
    "M302",
    "M303",
    "M304",
];

/// Commands every printer has, which slicers use.
const KNOWN: &[&str] = &[
    "G0",
    "G1",
    "G2",
    "G3",
    "G4",
    "G10",
    "G11",
    "G17",
    "G21",
    "G28",
    "G90",
    "G91",
    "G92",
    "M18",
    "M73",
    "M82",
    "M83",
    "M84",
    "M104",
    "M105",
    "M106",
    "M107",
    "M109",
    "M114",
    "M115",
    "M117",
    "M140",
    "M190",
    "M201",
    "M203",
    "M204",
    "M205",
    "M220",
    "M221",
    "M400",
    "M486",
    "T0",
    "BED_MESH_CALIBRATE",
    "BED_MESH_CLEAR",
    "CLEAR_PAUSE",
    "EXCLUDE_OBJECT",
    "EXCLUDE_OBJECT_DEFINE",
    "EXCLUDE_OBJECT_START",
    "EXCLUDE_OBJECT_END",
    "QUAD_GANTRY_LEVEL",
    "Z_TILT_ADJUST",
    "SAVE_GCODE_STATE",
    "RESTORE_GCODE_STATE",
    "SET_FAN_SPEED",
    "SET_HEATER_TEMPERATURE",
    "SET_PRESSURE_ADVANCE",
    "SET_PRINT_STATS_INFO",
    "SET_RETRACTION",
    "SET_VELOCITY_LIMIT",
    "TEMPERATURE_WAIT",
    "TURN_OFF_HEATERS",
];

/// Reads a print file piece by piece.
#[derive(Debug)]
pub struct Scanner {
    limits: PrinterLimits,
    found: PrintFile,
    /// The command being read, without its comment.
    command: Vec<u8>,
    in_comment: bool,
    refused: Option<String>,
    commands: u64,
}

impl Scanner {
    /// One that holds the file to `limits`.
    #[must_use]
    pub fn new(limits: PrinterLimits) -> Self {
        Self {
            limits,
            found: PrintFile::default(),
            command: Vec::new(),
            in_comment: false,
            refused: None,
            commands: 0,
        }
    }

    /// Reads on.
    pub fn read(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while self.refused.is_none() && !rest.is_empty() {
            let end = rest.iter().position(|b| *b == b'\n');
            let (line, after) = rest.split_at(end.unwrap_or(rest.len()));
            if !self.in_comment {
                let comment = line.iter().position(|b| *b == b';');
                self.in_comment = comment.is_some();
                let command = line.get(..comment.unwrap_or(line.len()));
                self.command.extend_from_slice(command.unwrap_or_default());
                if self.command.len() > MAX_COMMAND {
                    self.refused = Some("a command is too long".to_owned());
                }
            }
            if end.is_some() {
                self.end_of_line();
            }
            // Without the end of the line itself.
            rest = after.get(1..).unwrap_or_default();
        }
    }

    /// What the file does, or why it may not be stored or printed, in words for the model.
    ///
    /// # Errors
    /// The reason.
    pub fn finish(mut self) -> Result<PrintFile, String> {
        if self.refused.is_none() {
            self.end_of_line();
        }
        match self.refused {
            Some(why) => Err(why),
            None if self.commands == 0 => Err("there are no commands in it".to_owned()),
            None => Ok(self.found),
        }
    }

    fn end_of_line(&mut self) {
        let line = std::mem::take(&mut self.command);
        self.in_comment = false;
        if let Err(why) = self.command(line.trim_ascii()) {
            self.refused = Some(why);
        }
    }

    fn command(&mut self, line: &[u8]) -> Result<(), String> {
        if line.is_empty() {
            return Ok(());
        }
        let odd = |b: &u8| !(b.is_ascii_graphic() || matches!(b, b' ' | b'\t'));
        // Only text for the display may have other letters. It cannot hide the command, which
        // is what comes first.
        let shows = |line: &[u8]| {
            line.get(..4)
                .is_some_and(|start| start.eq_ignore_ascii_case(b"M117"))
                && line.get(4).is_none_or(|b| matches!(b, b' ' | b'\t'))
        };
        if shows(line) {
            if line.iter().any(|b| b.is_ascii_control() && *b != b'\t') {
                return Err("there are control characters in it".to_owned());
            }
            self.commands = self.commands.saturating_add(1);
            return Ok(());
        }
        if line.iter().any(odd) {
            return Err("there are characters in it that are not plain ASCII".to_owned());
        }
        let text = String::from_utf8_lossy(line).to_ascii_uppercase();
        let words = split(&text);
        let (name, arguments) = named(&words);
        if name.is_empty() {
            return Err("there is something in it that is not a command".to_owned());
        }
        self.commands = self.commands.saturating_add(1);
        if NEVER.contains(&name.as_str()) {
            return Err(format!(
                "it has the command {name}, which Trellis never sends"
            ));
        }
        self.temperatures(&name, arguments, &text)?;
        if !KNOWN.contains(&name.as_str()) {
            self.own(name)?;
        }
        Ok(())
    }

    fn own(&mut self, name: String) -> Result<(), String> {
        let fits = name.len() <= MAX_COMMAND_NAME
            && name
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        if !fits {
            return Err("it has a command with a name that cannot be shown".to_owned());
        }
        if !self.found.own_commands.contains(&name) {
            if self.found.own_commands.len() >= MAX_OWN_COMMANDS {
                return Err("it has more macros than a card can show".to_owned());
            }
            self.found.own_commands.push(name);
        }
        Ok(())
    }

    fn temperatures(
        &mut self,
        name: &str,
        arguments: &[(String, String)],
        text: &str,
    ) -> Result<(), String> {
        match name {
            "M104" | "M109" => self.number(arguments, "S", false),
            "M140" | "M190" | "M141" | "M191" => self.number(arguments, "S", true),
            "SET_HEATER_TEMPERATURE" => {
                let pairs = pairs(text);
                let of = |key: &'static str| pairs.iter().filter(move |(k, _)| k == key);
                let mut heaters = of("HEATER").map(|(_, value)| value.as_str());
                let (Some(heater), None) = (heaters.next(), heaters.next()) else {
                    return Err("a heater in it is not named clearly".to_owned());
                };
                let bed = !heater.starts_with("EXTRUDER");
                of("TARGET").try_for_each(|(_, value)| self.heat(value, bed))
            }
            _ if KNOWN.contains(&name) => Ok(()),
            // A macro: PRINT_START BED=100 EXTRUDER=240
            _ => pairs(text).iter().try_for_each(|(key, value)| {
                let is = |words: &[&str]| words.iter().any(|word| key.contains(word));
                if value.parse::<f64>().is_err()
                    || !is(&["TEMP", "BED", "EXTRUDER", "HOTEND", "NOZZLE", "CHAMBER"])
                {
                    return Ok(());
                }
                self.heat(value, is(&["BED", "CHAMBER"]))
            }),
        }
    }

    fn number(
        &mut self,
        arguments: &[(String, String)],
        key: &str,
        bed: bool,
    ) -> Result<(), String> {
        arguments
            .iter()
            .filter(|(name, _)| name == key)
            .try_for_each(|(_, value)| self.heat(value, bed))
    }

    fn heat(&mut self, value: &str, bed: bool) -> Result<(), String> {
        let (most, what) = if bed {
            (self.limits.bed_max, "bed or another heater")
        } else {
            (self.limits.nozzle_max, "nozzle")
        };
        let wanted: f64 = value
            .parse()
            .map_err(|_| "a temperature in it cannot be read".to_owned())?;
        if !wanted.is_finite() || wanted > f64::from(most) {
            return Err(format!(
                "it heats the {what} above the limit of {most} C in printers.toml"
            ));
        }
        // The next whole degree up; what is below zero turns off.
        let whole = (0..=most).find(|whole| f64::from(*whole) >= wanted);
        let seen = if bed {
            &mut self.found.bed
        } else {
            &mut self.found.nozzle
        };
        *seen = (*seen).max(whole);
        Ok(())
    }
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

/// The `KEY=value` arguments in `text`, without quotes.
fn pairs(text: &str) -> Vec<(String, String)> {
    let plain: String = text
        .chars()
        .filter(|c| !matches!(c, '"' | '\'' | '\\'))
        .collect();
    plain
        .split_whitespace()
        .filter_map(|word| word.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(text: &str) -> Result<PrintFile, String> {
        // In pieces, so that nothing depends on where one ends.
        let mut scanner = Scanner::new(PrinterLimits::default());
        for piece in text.as_bytes().chunks(3) {
            scanner.read(piece);
        }
        let mut whole = Scanner::new(PrinterLimits::default());
        whole.read(text.as_bytes());
        let found = scanner.finish();
        assert_eq!(found, whole.finish());
        found
    }

    #[test]
    fn a_sliced_file_is_understood() {
        let text = "; generated by a slicer; M104 S999\r\n\
            ; a very long line \u{fc} \r\nM73 P0 R12\nPRINT_START BED=95 EXTRUDER=240.5 MATERIAL=\"ABS\"\n\
            G28 ; home\nN12 G1 X10 Y10 F3000 ;TYPE:Skirt\ng1x1y2\nM104S235\nM117 Gr\u{fc}n 100%\n\
            SET_PRESSURE_ADVANCE ADVANCE=0.04\nT0\nLINE_PURGE\nM140 S0\nPRINT_END";
        let own = ["PRINT_START", "LINE_PURGE", "PRINT_END"].map(str::to_owned);
        assert_eq!(
            scan(text),
            Ok(PrintFile {
                nozzle: Some(241),
                bed: Some(95),
                own_commands: own.to_vec(),
            })
        );
    }

    #[test]
    fn too_hot_is_refused_however_it_is_written() {
        for line in [
            "M104 S251",
            "m104s251",
            "M 104 S251",
            "  M109   S250.1 ",
            "N5 M109 S300",
            "N5M109S300",
            "M104 T0 S300",
            "M104 S200 S300",
            "M140 S101",
            "M104 S+999",
            "M104 S",
            "M141 S101",
            "SET_HEATER_TEMPERATURE HEATER=extruder TARGET=251",
            "set_heater_temperature heater=\"extruder\" target='300'",
            "SET_HEATER_TEMPERATURE HEATER=extruder TAR\"GET\"=300",
            "SET_HEATER_TEMPERATURE HEATER=heater_bed TARGET=101",
            "SET_HEATER_TEMPERATURE HEATER=chamber TARGET=101",
            "SET_HEATER_TEMPERATURE TARGET=10",
            "PRINT_START BED=100 EXTRUDER=300",
            "PRINT_START BED_TEMP=120 EXTRUDER_TEMP=200",
            "START HOTEND=\"300\"",
        ] {
            let found = scan(&format!("G28\n{line}\nG28\n"));
            assert!(found.is_err(), "{line}: {found:?}");
        }
        let warm = scan("M104 S250\nM190 S100\n");
        assert_eq!(warm.map(|f| (f.nozzle, f.bed)), Ok((Some(250), Some(100))));
    }

    #[test]
    fn what_runs_programs_or_changes_the_printer_is_refused() {
        for name in NEVER {
            for line in [
                format!("{name} A=1"),
                name.to_lowercase(),
                format!("N1 {name}"),
                format!("\t{name} ; x"),
            ] {
                assert!(scan(&line).is_err(), "{line}");
            }
        }
        for line in [
            "G28\u{0}",
            "RUN_SHELL\u{17f}COMMAND",
            "M117\rRUN_SHELL_COMMAND CMD=x",
            "\u{fc}",
            "123",
            "",
            "; only a comment",
            &"A".repeat(MAX_COMMAND_NAME + 1),
            &format!("G1 X{}", "1".repeat(MAX_COMMAND)),
        ] {
            assert!(scan(line).is_err(), "{line:?}");
        }
        assert!(scan(&format!("G28 ;{}", "x".repeat(MAX_COMMAND * 2))).is_ok());
    }

    #[test]
    fn no_more_macros_than_a_card_can_name() {
        let letters = || (b'A'..=b'Z').map(char::from);
        let file = |count| letters().take(count).map(|c| format!("OWN_{c}\n"));
        let most: String = file(MAX_OWN_COMMANDS).collect();
        assert_eq!(
            scan(&most.repeat(2)).map(|f| f.own_commands.len()),
            Ok(MAX_OWN_COMMANDS)
        );
        let more: String = file(MAX_OWN_COMMANDS + 1).collect();
        assert!(scan(&more).is_err());
    }
}
