//! What the gateway and `trellis-printer-link` say to each other: one [`Ask`] and one
//! [`Answer`] over a socket pair, each a length and that much JSON. The bytes of an upload
//! follow the first.
//!
//! The requests are a closed list. None carries a path of Moonraker's interface, a line of
//! G-code or an address, so nothing else can be asked of a printer.

use std::fmt;
use std::io::{self, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use trellis_proto::printer_call::{Heater, PrintFile, Tenths};
use trellis_proto::workshop_call::FileContent;
use zeroize::Zeroizing;

use super::config::Key;

/// Longest message, in bytes.
pub const MAX_FRAME: u32 = 2 * 1024 * 1024;

/// The first thing the link is told.
#[derive(Serialize, Deserialize)]
pub struct Ask {
    /// The printer, for the `Host` header.
    pub host: String,
    /// Its key.
    pub key: Option<Key>,
    /// How long one read or write may take, in seconds.
    pub patience: u64,
    /// What is wanted.
    pub request: Request,
    /// How many bytes of a file follow.
    pub bytes: u64,
}

/// Only what is wanted: the address and the key are private.
impl fmt::Debug for Ask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ask")
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

/// Everything that can be asked of a printer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// How it is.
    State,
    /// The print files on it.
    Files,
    /// What it knows about one.
    Info {
        /// Its name there.
        file: String,
    },
    /// The last prints.
    History,
    /// The names of its macros.
    Macros,
    /// Read a file on it and look for what must not be in it.
    Check {
        /// Its name there.
        file: String,
        /// The hottest nozzle and bed.
        hottest: (u16, u16),
        /// Its macros, in capitals.
        macros: Vec<String>,
    },
    /// Store a file, whose bytes follow.
    Upload {
        /// Its name there.
        to: String,
        /// Its SHA-256, which the printer checks.
        sha256: String,
    },
    /// Print a file on it.
    Print {
        /// Its name there.
        file: String,
    },
    /// Pause the print.
    Pause,
    /// Go on with it.
    Resume,
    /// End it.
    Cancel,
    /// Set a temperature.
    Heat {
        /// Of what.
        heater: Heater,
        /// In degrees Celsius.
        celsius: u16,
    },
    /// Move by this much.
    Move {
        /// On each axis.
        by: Tenths,
    },
    /// Home these axes.
    Home {
        /// X, Y and Z.
        axes: [bool; 3],
    },
    /// Put the coordinate mode back that a failed move left changed.
    Settle,
    /// Emergency stop.
    Stop,
    /// Restart the firmware.
    Restart,
}

/// What came of it. Texts in it are the printer's and not to be trusted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// To [`Request::State`].
    State(Box<State>),
    /// To [`Request::Files`], the newest first.
    Files {
        /// The newest ones.
        files: Vec<RemoteFile>,
        /// How many there are.
        all: usize,
    },
    /// To [`Request::Info`].
    Info(Box<Info>),
    /// To [`Request::History`].
    History(Vec<Job>),
    /// To [`Request::Macros`], in capitals.
    Macros(Vec<String>),
    /// To [`Request::Check`].
    Checked {
        /// The file.
        content: FileContent,
        /// What it does, or why it may not be printed.
        does: Result<PrintFile, String>,
    },
    /// Done, to all that act.
    Done,
    /// Not done.
    Failed(Trouble),
}

/// Why something was not done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trouble {
    /// The key is missing or wrong.
    NotAuthorized,
    /// There is no such file.
    NotFound,
    /// The printer said no, in its own words.
    Refused(String),
    /// What it said is not an answer of Moonraker's.
    Garbled,
    /// It did not answer in time, or hung up. What was asked may have happened.
    NoAnswer,
    /// The link could not lock itself, or was asked nonsense. Nothing was sent.
    NotSent,
}

/// A heater.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Warmth {
    /// How warm it is, in degrees Celsius.
    pub now: f64,
    /// How warm it is to be; 0 is off.
    pub target: f64,
}

/// How a printer is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// `ready`, `startup`, `shutdown` or `error`.
    pub firmware: String,
    /// What the firmware says about that.
    pub message: String,
    /// `standby`, `printing`, `paused`, `complete`, `cancelled` or `error`.
    pub job: String,
    /// The file it is about; a very long name is cut and has a checksum instead of the rest.
    pub file: String,
    /// How much of it is done, from 0 to 1.
    pub progress: f64,
    /// Seconds spent printing it.
    pub seconds: f64,
    /// The nozzle.
    pub nozzle: Warmth,
    /// The bed, if it has a heater.
    pub bed: Option<Warmth>,
    /// Where the head is, in millimetres.
    pub position: [f64; 3],
    /// Which axes know where they are.
    pub homed: [bool; 3],
    /// Whether positions in G-code are absolute (`G90`), if it says so.
    pub absolute: Option<bool>,
    /// Where the axes begin.
    pub lowest: [f64; 3],
    /// Where they end.
    pub highest: [f64; 3],
}

/// A file on a printer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteFile {
    /// Its name.
    pub path: String,
    /// Its size.
    pub size: u64,
    /// When it was changed, in seconds since 1970.
    pub modified: f64,
}

/// What a printer knows about a file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Info {
    /// Its size.
    pub size: u64,
    /// When it was changed, in seconds since 1970.
    pub modified: f64,
    /// How long it takes, in seconds, says the slicer.
    pub seconds: Option<f64>,
    /// Which slicer.
    pub slicer: Option<String>,
    /// What plastic.
    pub filament: Option<String>,
    /// How much of it, in grams.
    pub grams: Option<f64>,
    /// How high the print gets, in millimetres.
    pub height: Option<f64>,
}

/// A print in the past.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    /// What was printed.
    pub file: String,
    /// How it ended.
    pub status: String,
    /// When it started, in seconds since 1970.
    pub started: f64,
    /// Seconds spent printing.
    pub seconds: f64,
}

/// `message` as it is sent.
///
/// # Errors
/// If it is too long.
pub fn frame<T: Serialize>(message: &T) -> io::Result<Zeroizing<Vec<u8>>> {
    // Counted first, so that the buffer never moves and leaves a key behind.
    let mut count = Count(0);
    serde_json::to_writer(&mut count, message)?;
    let length = u32::try_from(count.0)
        .ok()
        .filter(|length| *length <= MAX_FRAME)
        .ok_or_else(|| io::Error::other("message too long"))?;
    let mut framed = Zeroizing::new(Vec::with_capacity(count.0.saturating_add(4)));
    framed.extend(length.to_le_bytes());
    serde_json::to_writer(&mut *framed, message)?;
    Ok(framed)
}

/// Counts what is written to it.
struct Count(usize);

impl Write for Count {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Sends `message`.
///
/// # Errors
/// If it is too long or cannot be written.
pub fn send<T: Serialize>(mut to: impl Write, message: &T) -> io::Result<()> {
    to.write_all(&frame(message)?)?;
    to.flush()
}

/// Reads one message.
///
/// # Errors
/// If it is too long, not one, or cannot be read.
pub fn receive<T: DeserializeOwned>(mut from: impl Read) -> io::Result<T> {
    let mut length = [0_u8; 4];
    from.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length);
    if length > MAX_FRAME {
        return Err(io::Error::other("message too long"));
    }
    let size = usize::try_from(length).map_err(io::Error::other)?;
    let mut json = Zeroizing::new(vec![0; size]);
    from.read_exact(&mut json)?;
    Ok(serde_json::from_slice(&json)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neither_key_nor_address_is_printed() {
        let ask = Ask {
            host: "10.1.2.3".to_owned(),
            key: Some("0123456789abcdef".to_owned().into()),
            patience: 1,
            request: Request::State,
            bytes: 0,
        };
        assert_eq!(format!("{ask:?}"), "Ask { request: State, .. }");
    }

    #[test]
    fn messages_come_through_whole_or_not_at_all() -> io::Result<()> {
        let mut sent = Vec::new();
        let request = Request::Print {
            file: "a b.gcode".to_owned(),
        };
        send(&mut sent, &request)?;
        assert_eq!(receive::<Request>(sent.as_slice())?, request);
        let short = sent.get(..sent.len() - 1).unwrap_or_default();
        assert!(receive::<Request>(short).is_err());
        assert!(receive::<Request>([0xff; 8].as_slice()).is_err());
        let long = "x".repeat(MAX_FRAME as usize);
        assert!(send(Vec::new(), &long).is_err());
        Ok(())
    }
}
