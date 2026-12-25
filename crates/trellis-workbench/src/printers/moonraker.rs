//! Moonraker's HTTP interface: what each [`Request`] is there, and what its answers mean.
//!
//! Runs in `trellis-printer-link` only, after [`super::lock`].
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **Moonraker** (GPL-3.0, documentation only), *External API*: `/printer/objects/query`,
//!   `/server/files/list`, `/server/files/metadata`, `/server/files/{root}/{file}`,
//!   `/server/files/upload` (multipart, with `checksum`), `/server/history/list`,
//!   `/printer/print/*`, `/printer/gcode/script`, `/printer/emergency_stop`,
//!   `/printer/firmware_restart`. A script returns when it has run, so homing takes its time.
//! * **Klipper** (GPL-3.0, documentation only), *Status reference* and *G-Codes*.

use std::fmt::Write as _;
use std::io::{self, Read, Write};

use serde_json::Value;
use sha2::{Digest as _, Sha256};
use trellis_proto::printer_call::{Heater, MAX_COMMAND_NAME, Tenths};
use trellis_proto::workshop_call::FileContent;

use super::config::{Key, PrinterLimits};
use super::gcode::Scanner;
use super::http::{self, Body, Head, encode};
use super::wire::{Answer, Ask, Info, Job, RemoteFile, Request, State, Trouble, Warmth};
use crate::project::hex;
use zeroize::Zeroizing;

/// Longest answer that is JSON, in bytes.
const MAX_JSON: u64 = 8 * 1024 * 1024;

/// Largest print file read from a printer, in bytes.
pub const MAX_PRINT_FILE: u64 = 512 * 1024 * 1024;

/// Most files and past prints passed on.
const MAX_LISTED: usize = 50;
const MAX_JOBS: usize = 20;

/// Most macros of a printer that are looked at.
const MAX_MACROS: usize = 1000;

/// Longest text of the printer's passed on, in characters.
const MAX_TEXT: usize = 300;

/// What separates the parts of an upload. A file cannot end its part with it, because its
/// checksum comes first and has to be right.
const BOUNDARY: &str = "trellis-7d1c1f0e5a";

const QUERY: &str = "/printer/objects/query?webhooks&print_stats&virtual_sdcard=progress\
&extruder=temperature,target&heater_bed=temperature,target\
&toolhead=position,homed_axes,axis_minimum,axis_maximum\
&gcode_move=absolute_coordinates";

/// Asks the printer on `line` for what `ask` wants. The bytes of an upload come from `file`.
/// Takes the key out of `ask`: it is gone when the head is sent.
pub fn answer(line: impl Read + Write + Copy, ask: &mut Ask, file: impl Read) -> Answer {
    let key = ask.key.take();
    let (method, target, kind, start) = on_the_wire(&ask.request);
    let end = match ask.request {
        Request::Upload { .. } => format!("\r\n--{BOUNDARY}--\r\n"),
        _ => String::new(),
    };
    let length = |text: &str| u64::try_from(text.len()).unwrap_or(u64::MAX);
    let head = Head {
        method,
        target: &target,
        host: &ask.host,
        key: key.as_ref().map(Key::expose),
        kind,
        length: length(&start)
            .saturating_add(ask.bytes)
            .saturating_add(length(&end)),
    };
    let written = http::written(&head);
    drop(key);
    let Some(head) = written else {
        return Answer::Failed(Trouble::NotSent);
    };
    // From here on it may have happened.
    match exchange(line, ask, head, [&start, &end], file) {
        Ok(answer) => answer,
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            Answer::Failed(Trouble::Garbled)
        }
        Err(_) => Answer::Failed(Trouble::NoAnswer),
    }
}

fn exchange(
    mut line: impl Read + Write + Copy,
    ask: &Ask,
    head: Zeroizing<String>,
    [start, end]: [&str; 2],
    mut file: impl Read,
) -> io::Result<Answer> {
    line.write_all(head.as_bytes())?;
    drop(head);
    line.write_all(start.as_bytes())?;
    let sent = io::copy(&mut (&mut file).take(ask.bytes), &mut line)?;
    if sent != ask.bytes {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    line.write_all(end.as_bytes())?;
    line.flush()?;
    let (status, body) = http::receive(line)?;
    if let (
        200,
        Request::Check {
            hottest, macros, ..
        },
    ) = (status, &ask.request)
    {
        return check(body, *hottest, macros.clone());
    }
    let body = body.all(MAX_JSON)?;
    if !(200..=299).contains(&status) {
        return Ok(Answer::Failed(refusal(status, &body)));
    }
    let said: Value = serde_json::from_slice(&body)?;
    // The answer to an upload is not wrapped like the others.
    let bare = matches!(ask.request, Request::Upload { .. }).then_some(&said);
    let result = said
        .get("result")
        .or(bare)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
    understood(&ask.request, result).ok_or_else(|| io::ErrorKind::InvalidData.into())
}

/// Method, target, content type and the start of the body.
fn on_the_wire(request: &Request) -> (&'static str, String, Option<&'static str>, String) {
    let get = |target: String| ("GET", target, None, String::new());
    let post = |target: String| ("POST", target, None, String::new());
    let script = |script: String| {
        let body = serde_json::json!({ "script": script }).to_string();
        let target = "/printer/gcode/script".to_owned();
        ("POST", target, Some("application/json"), body)
    };
    match request {
        Request::State => get(QUERY.to_owned()),
        Request::Files => get("/server/files/list?root=gcodes".to_owned()),
        Request::Info { file } => get(format!("/server/files/metadata?filename={}", encode(file))),
        Request::History => get(format!("/server/history/list?limit={MAX_JOBS}&order=desc")),
        Request::Macros => get("/printer/objects/list".to_owned()),
        Request::Check { file, .. } => get(format!("/server/files/gcodes/{}", encode(file))),
        Request::Upload { to, sha256 } => (
            "POST",
            "/server/files/upload".to_owned(),
            Some("multipart/form-data; boundary=trellis-7d1c1f0e5a"),
            upload(to, sha256),
        ),
        Request::Print { file } => post(format!("/printer/print/start?filename={}", encode(file))),
        Request::Pause => post("/printer/print/pause".to_owned()),
        Request::Resume => post("/printer/print/resume".to_owned()),
        Request::Cancel => post("/printer/print/cancel".to_owned()),
        Request::Stop => post("/printer/emergency_stop".to_owned()),
        Request::Restart => post("/printer/firmware_restart".to_owned()),
        Request::Heat { heater, celsius } => {
            let heater = match heater {
                Heater::Nozzle => "extruder",
                Heater::Bed => "heater_bed",
            };
            script(format!(
                "SET_HEATER_TEMPERATURE HEATER={heater} TARGET={celsius}"
            ))
        }
        Request::Move { by } => script(moving(by)),
        Request::Settle => script("RESTORE_GCODE_STATE NAME=trellis".to_owned()),
        Request::Home { axes } => {
            let names = ["X", "Y", "Z"].iter().zip(axes);
            let names = names.filter(|(_, wanted)| **wanted);
            script(names.fold("G28".to_owned(), |script, (name, _)| script + " " + name))
        }
    }
}

/// The parts of an upload before the file's bytes.
fn upload(to: &str, sha256: &str) -> String {
    let (folder, name) = to.rsplit_once('/').unwrap_or(("", to));
    let mut parts = String::new();
    for (field, value) in [
        ("root", "gcodes"),
        ("path", folder),
        ("checksum", sha256),
        ("print", "false"),
    ] {
        let _ = write!(
            parts,
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{field}\"\r\n\r\n{value}\r\n"
        );
    }
    // The gateway makes the name, without quotes or line ends.
    let _ = write!(
        parts,
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    );
    parts
}

/// Moves by `by` and leaves the printer's coordinate mode as it was. Slow: 50 mm/s, and 5 mm/s
/// up and down.
///
/// Klipper stops a script at the first line that fails, so after a refused move the last line
/// is not run. [`Request::Settle`] is for that.
fn moving(by: &Tenths) -> String {
    let mut line = "G1".to_owned();
    for (name, tenths) in ["X", "Y", "Z"].iter().zip(by) {
        if *tenths != 0 {
            let _ = write!(line, " {name}{}", f64::from(*tenths) / 10.0);
        }
    }
    let speed = if matches!(by, [_, _, 0]) { 3000 } else { 300 };
    format!(
        "SAVE_GCODE_STATE NAME=trellis\nG91\n{line} F{speed}\nM400\n\
         RESTORE_GCODE_STATE NAME=trellis"
    )
}

fn short(value: Option<&Value>) -> String {
    let text = value.and_then(Value::as_str).unwrap_or_default();
    text.chars().take(MAX_TEXT).collect()
}

/// A name that is compared, whole if it is not absurdly long. A longer one is cut, with a
/// checksum of all of it, so that two of them stay different.
fn name(text: &str) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_owned();
    }
    let start: String = text.chars().take(MAX_TEXT / 2).collect();
    format!("{start}... {}", hex(&Sha256::digest(text)))
}

fn refusal(status: u16, body: &[u8]) -> Trouble {
    match status {
        401 => Trouble::NotAuthorized,
        404 => Trouble::NotFound,
        300..=399 => Trouble::Garbled,
        _ => {
            let said: Value = serde_json::from_slice(body).unwrap_or_default();
            Trouble::Refused(short(said.pointer("/error/message")))
        }
    }
}

/// Reads a print file to its end.
fn check<R: Read>(
    mut body: Body<R>,
    (nozzle_max, bed_max): (u16, u16),
    macros: Vec<String>,
) -> io::Result<Answer> {
    let limits = PrinterLimits {
        nozzle_max,
        bed_max,
        ..PrinterLimits::default()
    };
    let mut scanner = Scanner::new(limits, Some(macros));
    let mut hash = Sha256::new();
    let mut bytes = 0_u64;
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let got = body.read(&mut buffer)?;
        let piece = buffer.get(..got).unwrap_or_default();
        if piece.is_empty() {
            break;
        }
        bytes = bytes.saturating_add(u64::try_from(got).unwrap_or(u64::MAX));
        if bytes > MAX_PRINT_FILE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        hash.update(piece);
        scanner.read(piece);
    }
    Ok(Answer::Checked {
        content: FileContent {
            bytes,
            sha256: hex(&hash.finalize()),
        },
        does: scanner.finish(),
    })
}

fn number(value: &Value, name: &str) -> f64 {
    let number = value.get(name).and_then(Value::as_f64);
    number.unwrap_or_default()
}

/// `result` as the answer to `request`, if it has what it needs.
fn understood(request: &Request, result: &Value) -> Option<Answer> {
    Some(match request {
        Request::State => Answer::State(Box::new(state(result.get("status")?)?)),
        Request::Files => {
            let mut files: Vec<RemoteFile> = result
                .as_array()?
                .iter()
                .filter_map(|file| {
                    Some(RemoteFile {
                        path: name(file.get("path")?.as_str()?),
                        size: file.get("size")?.as_u64()?,
                        modified: number(file, "modified"),
                    })
                })
                .collect();
            files.sort_by(|a, b| b.modified.total_cmp(&a.modified));
            let all = files.len();
            files.truncate(MAX_LISTED);
            Answer::Files { files, all }
        }
        Request::Info { .. } => {
            let maybe = |name: &str| result.get(name).and_then(Value::as_f64);
            let text = |name: &str| Some(short(result.get(name))).filter(|text| !text.is_empty());
            Answer::Info(Box::new(Info {
                size: result.get("size")?.as_u64()?,
                modified: result.get("modified")?.as_f64()?,
                seconds: maybe("estimated_time"),
                slicer: text("slicer"),
                filament: text("filament_type"),
                grams: maybe("filament_weight_total"),
                height: maybe("object_height"),
            }))
        }
        Request::History => Answer::History(
            result
                .get("jobs")?
                .as_array()?
                .iter()
                .take(MAX_JOBS)
                .map(|job| Job {
                    file: short(job.get("filename")),
                    status: short(job.get("status")),
                    started: number(job, "start_time"),
                    seconds: number(job, "print_duration"),
                })
                .collect(),
        ),
        Request::Macros => Answer::Macros(macros(result.get("objects")?.as_array()?)),
        Request::Check { .. } => return None,
        Request::Upload { .. } => {
            result.get("item")?;
            // `print` was false, but better to know.
            if result.get("print_started") == Some(&Value::Bool(true)) {
                return None;
            }
            Answer::Done
        }
        _ => Answer::Done,
    })
}

/// The macros among the printer's `objects`, in capitals as Klipper compares them. One with a
/// name that a card could not show is left out, and a file that uses it is refused.
fn macros(objects: &[Value]) -> Vec<String> {
    let names = objects.iter().filter_map(Value::as_str);
    let names = names.filter_map(|object| object.strip_prefix("gcode_macro "));
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    names
        .map(str::trim)
        .filter(|name| (1..=MAX_COMMAND_NAME).contains(&name.len()) && name.bytes().all(plain))
        .take(MAX_MACROS)
        .map(str::to_ascii_uppercase)
        .collect()
}

fn state(status: &Value) -> Option<State> {
    let object = |name: &str| status.get(name);
    let warmth = |value: &Value| Warmth {
        now: number(value, "temperature"),
        target: number(value, "target"),
    };
    let three = |name: &str| -> [f64; 3] {
        let value = object("toolhead").and_then(|head| head.get(name));
        [0, 1, 2].map(|axis| {
            let number = value.and_then(|value| value.get(axis)?.as_f64());
            number.unwrap_or_default()
        })
    };
    let homed = short(object("toolhead").and_then(|head| head.get("homed_axes")));
    let print = object("print_stats");
    let print = |name: &str| print.and_then(|print| print.get(name));
    Some(State {
        // Without these nothing can be decided. The rest is missing while it starts.
        firmware: object("webhooks")?.get("state")?.as_str()?.to_owned(),
        message: short(object("webhooks")?.get("state_message")),
        job: short(print("state")),
        file: name(
            print("filename")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ),
        progress: object("virtual_sdcard").map_or(0.0, |card| number(card, "progress")),
        seconds: print("print_duration")
            .and_then(Value::as_f64)
            .unwrap_or_default(),
        nozzle: object("extruder").map(warmth).unwrap_or_default(),
        bed: object("heater_bed").map(warmth),
        position: three("position"),
        absolute: object("gcode_move")
            .and_then(|mode| mode.get("absolute_coordinates"))
            .and_then(Value::as_bool),
        homed: ['x', 'y', 'z'].map(|axis| homed.contains(axis)),
        lowest: three("axis_minimum"),
        highest: three("axis_maximum"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_fixed_words_and_numbers() {
        let script = |request| on_the_wire(&request).3;
        assert_eq!(
            script(Request::Heat {
                heater: Heater::Bed,
                celsius: 60
            }),
            r#"{"script":"SET_HEATER_TEMPERATURE HEATER=heater_bed TARGET=60"}"#
        );
        let home = script(Request::Home {
            axes: [true, false, true],
        });
        assert_eq!(home, r#"{"script":"G28 X Z"}"#);
        let up = moving(&[0, 0, 15]);
        assert!(up.contains("\nG91\nG1 Z1.5 F300\n"), "{up}");
        let left = moving(&[-100, 0, 0]);
        assert!(left.contains("\nG1 X-10 F3000\n"), "{left}");
        assert!(left.ends_with("RESTORE_GCODE_STATE NAME=trellis"));
    }

    #[test]
    fn names_are_encoded_in_paths() {
        let file = "a b/?x=1&print=true#.gcode".to_owned();
        for request in [
            Request::Info { file: file.clone() },
            Request::Print { file: file.clone() },
            Request::Check {
                file,
                hottest: (0, 0),
                macros: Vec::new(),
            },
        ] {
            let (_, target, _, _) = on_the_wire(&request);
            assert!(target.ends_with("a%20b/%3Fx%3D1%26print%3Dtrue%23.gcode"));
        }
    }

    #[test]
    fn only_macros_with_plain_names_are_macros() {
        let objects = serde_json::json!([
            "webhooks",
            "gcode_macro Print_Start",
            "gcode_macro",
            "gcode_macro A B",
            "gcode_macro gr\u{fc}n",
            "delayed_gcode x",
            7,
            "output_pin SET_PIN"
        ]);
        let found = objects.as_array().map(|objects| macros(objects));
        assert_eq!(found, Some(vec!["PRINT_START".to_owned()]));
    }

    #[test]
    fn a_very_long_name_is_cut_and_still_its_own() {
        let long = "a".repeat(100_000);
        let cut = name(&long);
        assert!(cut.len() < MAX_TEXT, "{}", cut.len());
        assert_ne!(cut, name(&(long + "b")));
        assert_eq!(name("a.gcode"), "a.gcode");
    }

    #[test]
    fn a_state_without_the_firmwares_word_is_no_state() {
        let ready = serde_json::json!({ "webhooks": { "state": "ready" } });
        assert_eq!(state(&ready).map(|s| s.firmware), Some("ready".to_owned()));
        assert_eq!(state(&serde_json::json!({ "webhooks": {} })), None);
        assert_eq!(state(&Value::Null), None);
    }
}
