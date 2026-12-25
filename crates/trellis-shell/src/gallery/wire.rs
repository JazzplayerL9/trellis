//! What the drawer and the widget process say to each other.
//!
//! The drawer connects to a socket of the widget process, writes one [`Request`] as a line of
//! JSON and reads one [`Reply`]: a line of JSON, then the pixels of its pictures one after the
//! other. Scripts run, and are laid out, only on the other side; what arrives here is short text
//! and finished pixels of a bounded size, so nothing a script does can act in the drawer.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Longest request, in bytes.
pub const MAX_REQUEST: u64 = 64 * 1024;

/// Longest first line of a reply, in bytes.
const MAX_HEAD: u64 = 1024 * 1024;

/// Most pictures in one reply.
pub const MAX_PICTURES: usize = 40;

/// Largest preview, in logical pixels.
pub const PREVIEW: (u32, u32) = (150, 112);

/// Longest wait for the widget process.
const TIMEOUT: Duration = Duration::from_secs(4);

/// A change the user makes to one widget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    /// Save it in the user's tools, or accept what the AI changed in a saved one. `seen` is
    /// [`Tool::seen`]: a script that changed since is not kept unseen.
    Keep {
        /// Which script the user was looking at.
        seen: u64,
    },
    /// Go back to what it was before the AI changed it.
    UndoAi,
    /// Float it above windows, or put it behind them.
    Float(bool),
    /// Move it to a place of [`PLACE_NAMES`](crate::widgets::place::PLACE_NAMES).
    Place(String),
    /// Take it off the screen; one that is not kept goes to the recently closed ones.
    Close,
    /// Put it on the screen.
    Show,
    /// Delete it, with a day to undo that.
    Delete,
}

/// What the drawer asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// The widgets, and pictures of some of them.
    Look {
        /// The widgets on view, each with the picture the drawer has of it (0: none).
        want: Vec<(i64, u64)>,
        /// Buffer pixels per logical pixel.
        scale: u32,
    },
    /// Change a widget.
    Do {
        /// Which.
        id: i64,
        /// How.
        act: Act,
    },
    /// Put a ready-made widget on the screen.
    Add(String),
    /// Take the last change back.
    Undo,
}

/// Whether the widgets may be shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Privacy Blackout, the lock screen or no supervisor: nothing is said about them.
    #[default]
    Hidden,
    /// Turned off in the config.
    Off,
    /// Yes.
    Ready,
}

/// A widget on the screen or in the user's tools.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // independent answers, not a state
pub struct Tool {
    /// Its id.
    pub id: i64,
    /// Its name.
    pub title: String,
    /// What it is for; empty if that is only the name again.
    pub about: String,
    /// Saved in the user's tools.
    pub kept: bool,
    /// On the screen.
    pub on_screen: bool,
    /// Above the windows when on the screen.
    pub floats: bool,
    /// The AI has changed it since the user kept it.
    pub changed_by_ai: bool,
    /// Whole hours until it closes by itself, unless kept.
    pub hours_left: Option<u32>,
    /// Its script fails.
    pub trouble: bool,
    /// Stands for its script; see [`Act::Keep`].
    pub seen: u64,
}

/// A recently closed widget.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closed {
    /// Its id.
    pub id: i64,
    /// Its name.
    pub title: String,
    /// When it was closed, in words.
    pub when: String,
    /// It was in the user's tools until then.
    pub was_kept: bool,
}

/// A widget that comes with Trellis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ready {
    /// Its name.
    pub title: String,
    /// What it is for.
    pub about: String,
}

/// A finished picture of a widget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    /// The widget.
    pub id: i64,
    /// Changes whenever the picture does; never 0.
    pub version: u64,
    /// Size in buffer pixels.
    pub size: (u32, u32),
    /// `Argb8888` pixels, premultiplied; sent after the line.
    #[serde(skip)]
    pub pixels: Vec<u8>,
}

/// The widget process's answer. Every request gets the current lists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    /// Whether anything may be shown; the rest is empty unless [`State::Ready`].
    pub state: State,
    /// The widgets on the screen and in the user's tools, oldest first.
    pub tools: Vec<Tool>,
    /// Recently closed widgets, newest first.
    pub closed: Vec<Closed>,
    /// Ready-made widgets the user does not have.
    pub ready: Vec<Ready>,
    /// What [`Request::Undo`] would take back.
    pub undo: Option<String>,
    /// What came of the request, for one that changes something.
    pub said: Option<String>,
    /// The request was refused; `said` tells why.
    pub refused: bool,
    /// Pictures that differ from what the drawer has.
    pub pictures: Vec<Picture>,
}

/// The widget process's socket, next to its lock ([`crate::widgets::app::lock_path`]).
#[must_use]
pub fn socket_path(runtime_dir: &Path, wayland_display: &str) -> PathBuf {
    crate::widgets::app::lock_path(runtime_dir, wayland_display).with_extension("sock")
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_owned())
}

/// Reads one request.
///
/// # Errors
/// The I/O error, or `InvalidData` for anything that is not one.
pub fn read_request(input: impl Read) -> io::Result<Request> {
    let mut line = String::new();
    BufReader::new(input.take(MAX_REQUEST)).read_line(&mut line)?;
    serde_json::from_str(&line).map_err(io::Error::from)
}

/// Writes `reply`.
///
/// # Errors
/// The I/O error.
pub fn write_reply(mut output: impl Write, reply: &Reply) -> io::Result<()> {
    let mut head = serde_json::to_vec(reply)?;
    head.push(b'\n');
    output.write_all(&head)?;
    for picture in &reply.pictures {
        output.write_all(&picture.pixels)?;
    }
    output.flush()
}

/// The bytes of a picture of `size`, if a preview at any scale may be that large.
fn picture_len((w, h): (u32, u32)) -> Option<usize> {
    let most = crate::layer_shell::MAX_BUFFER_SCALE;
    if w > PREVIEW.0 * most || h > PREVIEW.1 * most {
        return None;
    }
    usize::try_from(u64::from(w) * u64::from(h) * 4).ok()
}

/// Reads one reply.
///
/// # Errors
/// The I/O error, or `InvalidData` for anything that is not one or holds too much.
pub fn read_reply(input: impl Read) -> io::Result<Reply> {
    let mut input = BufReader::new(input);
    let mut line = String::new();
    input.by_ref().take(MAX_HEAD).read_line(&mut line)?;
    let mut reply: Reply = serde_json::from_str(&line)?;
    if reply.pictures.len() > MAX_PICTURES {
        return Err(bad("too many pictures"));
    }
    for picture in &mut reply.pictures {
        let len = picture_len(picture.size).ok_or_else(|| bad("a picture is too large"))?;
        picture.pixels = vec![0; len];
        input.read_exact(&mut picture.pixels)?;
    }
    Ok(reply)
}

/// Asks the widget process at `path`.
///
/// # Errors
/// The I/O error if it is not there, does not answer in time or answers nonsense.
pub fn ask(path: &Path, request: &Request) -> io::Result<Reply> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    read_reply(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn picture(size: (u32, u32), len: usize) -> Picture {
        Picture {
            id: 3,
            version: 9,
            size,
            pixels: vec![7; len],
        }
    }

    #[test]
    fn a_reply_survives_with_its_pixels() -> TestResult {
        let reply = Reply {
            state: State::Ready,
            tools: vec![Tool {
                title: "a\nb".to_owned(),
                ..Tool::default()
            }],
            pictures: vec![picture((2, 1), 8), picture((1, 1), 4)],
            ..Reply::default()
        };
        let mut bytes = Vec::new();
        write_reply(&mut bytes, &reply)?;
        assert_eq!(read_reply(bytes.as_slice())?, reply);
        bytes.pop();
        assert!(read_reply(bytes.as_slice()).is_err(), "cut short");
        Ok(())
    }

    #[test]
    fn oversized_and_malformed_messages_are_refused() -> TestResult {
        let read = |reply: &Reply| -> io::Result<Reply> {
            let mut bytes = Vec::new();
            write_reply(&mut bytes, reply)?;
            read_reply(bytes.as_slice())
        };
        let with = |pictures| Reply {
            pictures,
            ..Reply::default()
        };
        // Refused from the size alone, before any memory is set aside for it.
        assert!(read(&with(vec![picture((u32::MAX, u32::MAX), 0)])).is_err());
        assert!(read(&with(vec![picture((0, 0), 0); MAX_PICTURES + 1])).is_err());
        assert!(read(&with(vec![picture((0, 0), 0); MAX_PICTURES])).is_ok());
        assert!(read_reply(&b"{\"state\":"[..]).is_err());

        assert_eq!(read_request(&b"\"undo\"\n"[..])?, Request::Undo);
        let long = format!("{{\"add\":\"{}\"}}", "x".repeat(70_000));
        assert!(read_request(long.as_bytes()).is_err());
        assert!(read_request(&b"{\"run\":\"rm\"}\n"[..]).is_err());
        Ok(())
    }
}
