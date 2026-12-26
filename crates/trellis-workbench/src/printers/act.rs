//! Acting on a printer: what is asked for, checked against the limits and the state the printer
//! is in, and done after the yes if that state is still the same.
//!
//! [`Printers::plan`] reads the state and makes a [`Plan`] with what the card says and what the
//! decision rested on ([`Seen`]). After the yes [`Printers::carry_out`] reads it again. The state
//! can still change in the moment between that and the request; Klipper itself then refuses most
//! of what does not fit, such as a move beyond an axis or a second print.

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use trellis_proto::printer_call::{Heater, Origin, PrinterAct, PrinterCall, Tenths, is_file_name};
use trellis_proto::workshop_call::{FileContent, is_exact};

use super::config::{PrinterConfig, PrinterLimits};
use super::gcode::Scanner;
use super::tools::{Which, WhichFile, arguments};
use super::wire::{Answer, Info, Request, State};
use super::{ODD, Printers};
use crate::confined::RelPath;
use crate::files::ProjectFiles;
use crate::project::hex;
use crate::written::Written;

/// The folder on a printer that uploads go to, so that they replace nothing of the user's.
const UPLOADS: &str = "trellis";

/// What the decision rests on. Compared after the yes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seen {
    firmware: String,
    job: String,
    file: String,
    /// Wanted temperatures, in tenths of a degree, and position and homed axes. Not while
    /// something is printed, when they change all the time.
    still: Option<([i32; 2], Tenths, [bool; 3])>,
    /// Size and date of the file it is about.
    stored: Option<(u64, String)>,
}

/// An act that was checked and waits for a yes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The project file, for an upload.
    pub path: Option<RelPath>,
    /// Its content.
    bytes: Vec<u8>,
    /// What would be done.
    pub call: PrinterCall,
    /// The state it is meant for.
    seen: Seen,
}

impl Plan {
    /// The state it is meant for, for the digest.
    #[must_use]
    pub fn seen_text(&self) -> String {
        format!("{:?}", self.seen)
    }

    /// Another emergency stop of `printer`. It is right in every state.
    #[must_use]
    pub fn stop(printer: &str) -> Self {
        Self {
            path: None,
            bytes: Vec::new(),
            call: PrinterCall {
                printer: printer.to_owned(),
                act: PrinterAct::Stop,
            },
            seen: Seen::default(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadArgs {
    printer: String,
    path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeatArgs {
    printer: String,
    heater: Heater,
    celsius: u16,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveArgs {
    printer: String,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    z: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Axis {
    X,
    Y,
    Z,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HomeArgs {
    printer: String,
    axes: Option<Vec<Axis>>,
}

/// `number` in tenths. Saturates.
#[expect(clippy::cast_possible_truncation, reason = "`as` saturates")]
fn tenths(number: f64) -> i32 {
    (number * 10.0).round() as i32
}

fn whole(number: f64) -> u16 {
    u16::try_from(tenths(number).max(0) / 10).unwrap_or(u16::MAX)
}

/// Size and date of a file.
fn stamp(info: &Info) -> (u64, String) {
    (info.size, info.modified.to_string())
}

impl State {
    fn is_busy(&self) -> bool {
        matches!(self.job.as_str(), "printing" | "paused")
    }

    fn seen(&self, stored: Option<&Info>) -> Seen {
        let bed = self.bed.unwrap_or_default();
        Seen {
            firmware: self.firmware.clone(),
            job: self.job.clone(),
            file: self.file.clone(),
            still: (!self.is_busy()).then(|| {
                let wanted = [tenths(self.nozzle.target), tenths(bed.target)];
                (wanted, self.position.map(tenths), self.homed)
            }),
            stored: stored.map(stamp),
        }
    }

    /// It is ready and prints nothing.
    fn idle(&self) -> Result<(), String> {
        if self.firmware != "ready" {
            return Err(
                "The printer is not ready; printer_status says why. Nothing was done.".to_owned(),
            );
        }
        if self.is_busy() {
            return Err("The printer is in the middle of a print, so this was refused.".to_owned());
        }
        Ok(())
    }

    /// It has a print in the state `job`.
    fn has(&self, jobs: &[&str]) -> Result<Option<String>, String> {
        if self.firmware == "ready" && jobs.contains(&self.job.as_str()) {
            return Ok(Some(self.file.clone()).filter(|file| is_file_name(file)));
        }
        Err(format!("There is no print that is {}.", jobs.join(" or ")))
    }
}

impl Printers {
    /// Checks a call of the acting tool `tool` and reads what its card has to say.
    ///
    /// # Errors
    /// A sentence for the model.
    pub async fn plan(
        &self,
        tool: &str,
        given: Value,
        files: &ProjectFiles,
    ) -> Result<Plan, String> {
        match tool {
            "printer_upload" => return self.plan_upload(arguments(given)?, files).await,
            "printer_print" => {
                return self.plan_print(arguments(given)?, files.written()).await;
            }
            _ => {}
        }
        let (printer, act, state) = match tool {
            "printer_heat" => {
                let args: HeatArgs = arguments(given)?;
                let limits = self.named(&args.printer)?.limits;
                check_heat(args.heater, args.celsius, limits)?;
                let state = self.state(&args.printer).await?;
                (
                    args.printer,
                    heat(args.heater, args.celsius, &state)?,
                    state,
                )
            }
            "printer_move" => {
                let args: MoveArgs = arguments(given)?;
                let limits = self.named(&args.printer)?.limits;
                let by = distances([args.x, args.y, args.z], limits)?;
                let state = self.state(&args.printer).await?;
                state.idle()?;
                let to = destination(&by, &state, limits)?;
                (args.printer, PrinterAct::Move { by, to }, state)
            }
            "printer_home" => {
                let args: HomeArgs = arguments(given)?;
                let axes = args.axes.map_or([true; 3], |axes| {
                    axes.iter().fold([false; 3], |[x, y, z], axis| match axis {
                        Axis::X => [true, y, z],
                        Axis::Y => [x, true, z],
                        Axis::Z => [x, y, true],
                    })
                });
                let state = self.state(&args.printer).await?;
                state.idle()?;
                (args.printer, PrinterAct::Home { axes }, state)
            }
            _ => {
                let Which { printer } = arguments(given)?;
                let state = self.state(&printer).await?;
                let act = match tool {
                    "printer_pause" => PrinterAct::Pause {
                        job: state.has(&["printing"])?,
                    },
                    "printer_resume" => PrinterAct::Resume {
                        job: state.has(&["paused"])?,
                    },
                    "printer_cancel" => PrinterAct::Cancel {
                        job: state.has(&["printing", "paused"])?,
                    },
                    "printer_restart" if state.firmware == "ready" && state.is_busy() => {
                        return Err("The printer is in the middle of a print, so this was \
                                    refused."
                            .to_owned());
                    }
                    "printer_restart" => PrinterAct::Restart,
                    _ => return Err("There is no such tool.".to_owned()),
                };
                (printer, act, state)
            }
        };
        Ok(Plan {
            path: None,
            bytes: Vec::new(),
            call: PrinterCall { printer, act },
            seen: state.seen(None),
        })
    }

    async fn plan_upload(&self, args: UploadArgs, files: &ProjectFiles) -> Result<Plan, String> {
        let limits = self.named(&args.printer)?.limits;
        let (path, bytes) = files.print_file(&args.path)?;
        let name = path.name().filter(|name| is_plain_name(name)).ok_or(
            "The file's name can only have letters without accents, digits, spaces and -_.() to \
             be copied to a printer, and has to end in .gcode.",
        )?;
        let to = format!("{UPLOADS}/{name}");
        let scan = |macros| {
            let mut scanner = Scanner::new(limits, macros);
            scanner.read(&bytes);
            scanner.finish().map_err(|why| refused_file(&why))
        };
        // What is wrong with any printer need not be asked about.
        let mut does = scan(None)?;
        // A file can be stored while the firmware is off, but then nobody knows its macros.
        if let Ok(macros) = self.macros(&args.printer).await {
            does = scan(Some(macros))?;
            let state = self.state(&args.printer).await?;
            if state.is_busy() && state.file == to {
                return Err("The printer is printing the file of that name now.".to_owned());
            }
        }
        let old = self.stored(&args.printer, &to).await?;
        let content = FileContent {
            bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            sha256: hex(&Sha256::digest(&bytes)),
        };
        let origin = if files.written().has(&content.sha256) {
            Origin::Written
        } else {
            Origin::NoRecord
        };
        let act = PrinterAct::Upload {
            content,
            to,
            replaces: old.as_ref().map(|info| info.size),
            does,
            origin,
        };
        // Storing a file does not depend on anything but the file it replaces.
        let seen = Seen {
            stored: old.map(|info| stamp(&info)),
            ..Seen::default()
        };
        Ok(Plan {
            path: Some(path),
            bytes,
            call: PrinterCall {
                printer: args.printer,
                act,
            },
            seen,
        })
    }

    async fn plan_print(&self, args: WhichFile, written: &Written) -> Result<Plan, String> {
        let WhichFile { printer, file } = args;
        let limits = self.named(&printer)?.limits;
        // Refuses a name that is not one before anything is sent.
        let info = self.info(&printer, &file).await?;
        let state = self.state(&printer).await?;
        state.idle()?;
        let macros = self.macros(&printer).await?;
        let check = Request::Check {
            file: file.clone(),
            hottest: (limits.nozzle_max, limits.bed_max),
            macros,
        };
        let Answer::Checked { content, does } = self.ask(&printer, check, &[]).await? else {
            return Err(ODD.to_owned());
        };
        let does = does.map_err(|why| {
            let config = self.named(&printer);
            refused_file(&config.map_or_else(|e| e, |config| Self::clean(config, &why)))
        })?;
        if content.bytes != info.size {
            return Err(CHANGED.to_owned());
        }
        // Trellis writes nowhere else on a printer. The user may put files there too.
        let ours = file.split_once('/').is_some_and(|(top, _)| top == UPLOADS);
        let origin = match (written.has(&content.sha256), ours) {
            (true, _) => Origin::Written,
            (false, true) => Origin::Stored,
            (false, false) => Origin::NoRecord,
        };
        let minutes = info.seconds.map(|seconds| tenths(seconds / 600.0));
        Ok(Plan {
            path: None,
            bytes: Vec::new(),
            seen: state.seen(Some(&info)),
            call: PrinterCall {
                printer,
                act: PrinterAct::Print {
                    origin,
                    file,
                    content,
                    does,
                    minutes: minutes.and_then(|minutes| u32::try_from(minutes).ok()),
                },
            },
        })
    }

    /// The file `name` on the printer, if there is one.
    async fn stored(&self, printer: &str, name: &str) -> Result<Option<Info>, String> {
        let request = Request::Info {
            file: name.to_owned(),
        };
        match self.find(printer, request, &[]).await? {
            Some(Answer::Info(info)) => Ok(Some(*info)),
            None => Ok(None),
            Some(_) => Err(ODD.to_owned()),
        }
    }

    /// Does what was approved, if the printer is still as it was when the user was asked.
    ///
    /// # Errors
    /// A sentence for the model.
    pub async fn carry_out(&self, plan: &Plan) -> Result<String, String> {
        let PrinterCall { printer, act } = &plan.call;
        let mut absolute = None;
        let (now, request, done) = match act {
            PrinterAct::Upload { content, to, .. } => {
                let old = self.stored(printer, to).await?;
                let now = Seen {
                    stored: old.map(|info| stamp(&info)),
                    ..plan.seen.clone()
                };
                let request = Request::Upload {
                    to: to.clone(),
                    sha256: content.sha256.clone(),
                };
                (
                    now,
                    request,
                    format!("{printer} has the file now, as {to}."),
                )
            }
            PrinterAct::Print { file, .. } => {
                let info = self.info(printer, file).await?;
                let now = self.state(printer).await?.seen(Some(&info));
                let request = Request::Print { file: file.clone() };
                (now, request, format!("{printer} starts to print {file}."))
            }
            _ => {
                let state = self.state(printer).await?;
                absolute = state.absolute;
                let now = state.seen(None);
                let (request, done) = simple(act, self.named(printer)?)?;
                (now, request, format!("{printer}: {done}"))
            }
        };
        if now != plan.seen {
            return Err(CHANGED.to_owned());
        }
        let answer = self.ask(printer, request, &plan.bytes).await;
        match answer {
            Ok(Answer::Done) => Ok(done),
            Ok(_) => Err(ODD.to_owned()),
            Err(why) if matches!(act, PrinterAct::Move { .. }) => {
                Err(why + self.settle(printer, absolute).await)
            }
            Err(why) => Err(why),
        }
    }

    /// After a move that failed: puts the coordinate mode back if the move left it changed.
    /// `absolute` is what it was before. What to add to the answer.
    async fn settle(&self, printer: &str, absolute: Option<bool>) -> &'static str {
        if absolute == Some(false) {
            return ""; // The move did not change it.
        }
        let mode = async || self.state(printer).await.ok()?.absolute;
        match mode().await {
            Some(true) => "",
            Some(false) => {
                // Only now, when the state it goes back to is the one the move just saved.
                let _ = self.ask(printer, Request::Settle, &[]).await;
                if mode().await == Some(true) {
                    " Its coordinate mode was put back as it was."
                } else {
                    LEFT_RELATIVE
                }
            }
            None => LEFT_RELATIVE,
        }
    }
}

const LEFT_RELATIVE: &str = " It may still count positions from where it is (G91), so a move by \
hand or a macro can go wrong. Tell the user: printer_restart or the command G90 puts that right.";

const CHANGED: &str = "The printer or the file changed since this was looked at, so nothing was \
done. Look at it again before you ask again.";

fn refused_file(why: &str) -> String {
    format!("This file is not stored or printed: {why}. The user can do it without you.")
}

/// Whether `name` can be a file name in an upload.
fn is_plain_name(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b" -_.()".contains(&b);
    is_exact(name)
        && name.bytes().all(plain)
        && !name.starts_with('.')
        && name
            .rsplit_once('.')
            .is_some_and(|(_, kind)| kind == "gcode")
}

fn check_heat(heater: Heater, celsius: u16, limits: PrinterLimits) -> Result<(), String> {
    let most = match heater {
        Heater::Nozzle => limits.nozzle_max,
        Heater::Bed => limits.bed_max,
    };
    if celsius > most {
        return Err(format!(
            "The limit is {most} C. Only the user can change it, in printers.toml."
        ));
    }
    Ok(())
}

fn heat(heater: Heater, celsius: u16, state: &State) -> Result<PrinterAct, String> {
    state.idle()?;
    let now = match heater {
        Heater::Nozzle => state.nozzle,
        Heater::Bed => state.bed.ok_or("This printer's bed has no heater.")?,
    };
    Ok(PrinterAct::Heat {
        heater,
        celsius,
        now: whole(now.now),
    })
}

/// The wanted distances in tenths of a millimetre.
fn distances(by: [f64; 3], limits: PrinterLimits) -> Result<Tenths, String> {
    let most = f64::from(limits.move_max);
    if by.iter().any(|by| !by.is_finite() || by.abs() > most) {
        return Err(format!(
            "The longest move at once is {most} mm on each axis. Only the user can change that, \
             in printers.toml."
        ));
    }
    if by
        .iter()
        .any(|by| (by * 10.0 - (by * 10.0).round()).abs() > 1e-6)
    {
        return Err("Distances go in steps of 0.1 mm.".to_owned());
    }
    if by.map(tenths) == [0; 3] {
        return Err("That moves nothing.".to_owned());
    }
    Ok(by.map(tenths))
}

/// Where the head is after moving `by`, if it may go there.
fn destination(by: &Tenths, state: &State, limits: PrinterLimits) -> Result<Tenths, String> {
    let [x, y, z] = by;
    let [homed_x, homed_y, homed_z] = state.homed;
    // How high the nozzle is matters for every move.
    if !homed_z || (*x != 0 && !homed_x) || (*y != 0 && !homed_y) {
        return Err(
            "The printer does not know where it is. It has to be homed first (printer_home), \
             always with z."
                .to_owned(),
        );
    }
    let mut to = state.position.map(tenths);
    let ends = state.lowest.iter().zip(&state.highest);
    for ((to, by), (low, high)) in to.iter_mut().zip(by).zip(ends) {
        *to = to.saturating_add(*by);
        if *by != 0 && !(tenths(*low)..=tenths(*high)).contains(to) {
            return Err("That is beyond the end of an axis.".to_owned());
        }
    }
    let [_, _, height] = to;
    let only_up = *x == 0 && *y == 0 && *z > 0;
    let least = i32::from(limits.nozzle_above_bed).saturating_mul(10);
    if height < least && !only_up {
        return Err(format!(
            "The nozzle has to stay {} mm above the bed. Only the user can change that, in \
             printers.toml.",
            limits.nozzle_above_bed
        ));
    }
    Ok(to)
}

/// The request for an act without a file, with the limits checked once more, and what to say
/// when it is done.
fn simple(act: &PrinterAct, printer: &PrinterConfig) -> Result<(Request, String), String> {
    Ok(match act {
        PrinterAct::Pause { .. } => (Request::Pause, "the print is paused.".to_owned()),
        PrinterAct::Resume { .. } => (Request::Resume, "the print goes on.".to_owned()),
        PrinterAct::Cancel { .. } => (Request::Cancel, "the print is ended.".to_owned()),
        PrinterAct::Heat {
            heater, celsius, ..
        } => {
            check_heat(*heater, *celsius, printer.limits)?;
            let request = Request::Heat {
                heater: *heater,
                celsius: *celsius,
            };
            let done = match celsius {
                0 => "the heater is off; it cools slowly.".to_owned(),
                _ => format!("set to {celsius} C. Getting there takes minutes."),
            };
            (request, done)
        }
        PrinterAct::Move { by, .. } => {
            distances(by.map(|by| f64::from(by) / 10.0), printer.limits)?;
            (Request::Move { by: *by }, "moved.".to_owned())
        }
        PrinterAct::Home { axes } => (Request::Home { axes: *axes }, "homed.".to_owned()),
        PrinterAct::Restart => (
            Request::Restart,
            "restarting; look at printer_status in a moment.".to_owned(),
        ),
        // These are not done here.
        PrinterAct::Upload { .. } | PrinterAct::Print { .. } | PrinterAct::Stop => {
            return Err(ODD.to_owned());
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> State {
        State {
            firmware: "ready".to_owned(),
            job: "standby".to_owned(),
            position: [60.0, 60.0, 20.0],
            homed: [true; 3],
            highest: [120.0; 3],
            ..State::default()
        }
    }

    #[test]
    fn moves_stay_short_inside_the_axes_and_above_the_bed() {
        let limits = PrinterLimits::default();
        let to = |by: [f64; 3], state: &State| {
            distances(by, limits).and_then(|by| destination(&by, state, limits))
        };
        let state = ready();
        assert_eq!(to([1.5, 0.0, -10.0], &state), Ok([615, 600, 100]));
        for by in [
            [0.0; 3],
            [10.1, 0.0, 0.0],
            [0.0, -10.1, 0.0],
            [0.05, 0.0, 0.0],
            [f64::NAN, 0.0, 0.0],
            [f64::INFINITY, 0.0, 0.0],
        ] {
            assert!(to(by, &state).is_err(), "{by:?}");
        }
        let low = State {
            position: [0.0, 115.0, 6.0],
            ..ready()
        };
        assert!(to([0.0, 0.0, -1.0], &low).is_ok());
        assert!(to([0.0, 0.0, -1.1], &low).is_err());
        assert!(to([-0.1, 0.0, 0.0], &low).is_err());
        assert!(to([0.0, 5.1, 0.0], &low).is_err());
        // Down on the bed only up is possible.
        let down = State {
            position: [60.0, 60.0, 0.2],
            ..ready()
        };
        assert!(to([0.0, 0.0, 1.0], &down).is_ok());
        assert!(to([1.0, 0.0, 0.0], &down).is_err());
        assert!(to([1.0, 0.0, 1.0], &down).is_err());
        for homed in [[false, true, true], [true, true, false]] {
            let lost = State { homed, ..ready() };
            assert!(to([1.0, 0.0, 0.0], &lost).is_err());
        }
    }

    #[test]
    fn only_an_idle_and_ready_printer_is_idle() {
        assert_eq!(ready().idle(), Ok(()));
        for (firmware, job) in [
            ("ready", "printing"),
            ("ready", "paused"),
            ("shutdown", "standby"),
            ("startup", "standby"),
            ("", ""),
        ] {
            let state = State {
                firmware: firmware.to_owned(),
                job: job.to_owned(),
                ..ready()
            };
            assert!(state.idle().is_err(), "{firmware} {job}");
        }
    }

    #[test]
    fn upload_names_are_plain() {
        for name in ["lamp.gcode", "Cube (v2)_0.2mm.gcode"] {
            assert!(is_plain_name(name), "{name}");
        }
        for name in [
            "lamp.stl",
            "gcode",
            ".gcode",
            "a\".gcode",
            "a\\.gcode",
            "a;b.gcode",
            "\u{fc}.gcode",
            "a\r\n.gcode",
        ] {
            assert!(!is_plain_name(name), "{name}");
        }
    }
}
