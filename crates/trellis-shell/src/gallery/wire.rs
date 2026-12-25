//! What the drawer and the widget process say to each other.
//!
//! The drawer connects to a socket of the widget process, writes one [`Request`] as a line of
//! JSON and reads one [`Reply`]: a line of JSON, then the pixels of its pictures one after the
//! other. Scripts run, and are laid out, only on the other side; what arrives here is short text
//! and finished pixels of a bounded size, so nothing a script does can act in the drawer.
//! A click on the widget that is open goes back as a place in its picture.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Longest request, in bytes.
pub const MAX_REQUEST: u64 = 64 * 1024;

/// Longest first line of a reply, in bytes.
const MAX_HEAD: u64 = 1024 * 1024;

/// Most pictures in one reply.
pub const MAX_PICTURES: usize = 40;

/// Largest preview, in logical pixels.
pub const PREVIEW: (u32, u32) = (150, 112);

/// Largest picture of the widget that is open, in logical pixels: as wide as the drawer has room
/// for, and as tall as a widget gets.
pub const LARGE: (u32, u32) = (404, 600);

/// Most widgets, closed and deleted ones and ready-made ones taken from a reply. The widget
/// process stays far below; this keeps whatever else may answer from filling the drawer.
pub const MAX_LISTED: usize = 200;

/// Longest wait for the widget process, all of its answer included.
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
    /// Save it in the user's tools like [`Act::Keep`], and take it off the screen.
    ToolsOnly {
        /// Which script the user was looking at.
        seen: u64,
    },
    /// Go back to what it was before the AI changed it.
    UndoAi,
    /// Float it above windows, or put it behind them.
    Float(bool),
    /// Move it to a place of [`PLACE_NAMES`](crate::widgets::place::PLACE_NAMES).
    Place(String),
    /// The user has read [`Tool::missed`].
    AlertSeen {
        /// Which one: [`Missed::at`].
        at: i64,
    },
    /// Take it off the screen; one that is not kept goes to the recently closed ones.
    Close,
    /// Put it on the screen.
    Show,
    /// Delete it, with a day to undo that.
    Delete,
    /// Bring a deleted one back.
    Undelete,
}

/// What the drawer asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// The widgets, and pictures of some of them.
    Look {
        /// The widgets on view, each with the picture the drawer has of it (0: none).
        want: Vec<(i64, u64)>,
        /// The widget that is open, with the picture the drawer has of it.
        #[serde(default)]
        open: Option<(i64, u64)>,
        /// Buffer pixels per logical pixel.
        scale: u32,
    },
    /// Click on the widget that is open: where the button went down and came up, in pixels of
    /// that picture. What is there only the widget process knows.
    Click {
        /// The widget.
        id: i64,
        /// The picture that was there when the button went down.
        version: u64,
        /// Where it went down.
        from: (u32, u32),
        /// Where it came up.
        to: (u32, u32),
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
    /// Take a ready-made widget.
    Add {
        /// Its name.
        title: String,
        /// On the screen for now, or else in the user's tools only, for good.
        on_screen: bool,
    },
    /// Hide every widget that is on the screen, bring them back, or whichever of the two it is
    /// not now. The widgets themselves stay as they are.
    HideAll(Option<bool>),
    /// Take the last change back.
    Undo,
}

/// The pictures a request asks for.
#[derive(Debug, Clone, Copy)]
pub struct Wanted<'r> {
    /// Small ones, each with the one the drawer has.
    pub want: &'r [(i64, u64)],
    /// The large one, likewise.
    pub open: Option<(i64, u64)>,
    /// Buffer pixels per logical pixel.
    pub scale: u32,
}

impl Request {
    /// The pictures it asks for, if it is one that does.
    #[must_use]
    pub fn view(&self) -> Option<Wanted<'_>> {
        match self {
            Self::Look { want, open, scale } => Some(Wanted {
                want,
                open: *open,
                scale: *scale,
            }),
            Self::Click {
                id, version, scale, ..
            } => Some(Wanted {
                want: &[],
                open: Some((*id, *version)),
                scale: *scale,
            }),
            _ => None,
        }
    }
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
    /// On the screen but not to be seen now: hidden with all the others, or making way for a
    /// window.
    #[serde(default)]
    pub hidden: bool,
    /// Above the windows when on the screen.
    pub floats: bool,
    /// The AI has changed it since the user kept it.
    pub changed_by_ai: bool,
    /// Whole hours until it closes by itself, unless kept.
    pub hours_left: Option<u32>,
    /// Its script fails.
    pub trouble: bool,
    /// Its timer ended and no notification could be shown.
    #[serde(default)]
    pub missed: Option<Missed>,
    /// Stands for its script; see [`Act::Keep`].
    pub seen: u64,
}

/// A timer that ended without a notification.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Missed {
    /// When, in seconds since 1970: which one it is.
    pub at: i64,
    /// The same in words.
    pub when: String,
    /// What the widget wanted to say.
    pub text: String,
}

/// A recently closed or deleted widget.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closed {
    /// Its id.
    pub id: i64,
    /// Its name.
    pub title: String,
    /// In words, when it was closed, or until when a deleted one can be brought back.
    pub when: String,
    /// It was in the user's tools until then.
    pub was_kept: bool,
}

/// A widget that comes with Trellis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ready {
    /// Which one it is, whatever else is offered.
    pub id: u32,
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
    /// The user has hidden their widgets for now.
    #[serde(default)]
    pub hidden: bool,
    /// The widgets on the screen and in the user's tools, oldest first.
    pub tools: Vec<Tool>,
    /// Recently closed widgets, newest first.
    pub closed: Vec<Closed>,
    /// Deleted widgets that can still be brought back, the last one first.
    pub deleted: Vec<Closed>,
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
    /// The open widget's picture, if it differs.
    #[serde(default)]
    pub large: Option<Picture>,
    /// Milliseconds until the open widget's script runs again.
    #[serde(default)]
    pub next_ms: Option<u32>,
}

/// The widget process's socket, next to its lock ([`crate::widgets::app::lock_path`]).
#[must_use]
pub fn socket_path(runtime_dir: &Path, wayland_display: &str) -> PathBuf {
    crate::widgets::app::lock_path(runtime_dir, wayland_display).with_extension("sock")
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_owned())
}

/// A connection with one deadline for everything, so a peer that sends a byte now and then
/// cannot hold the other side for longer.
#[derive(Debug)]
pub struct Timed<'s> {
    stream: &'s UnixStream,
    until: Instant,
}

impl<'s> Timed<'s> {
    /// `stream` until `until`.
    #[must_use]
    pub const fn new(stream: &'s UnixStream, until: Instant) -> Self {
        Self { stream, until }
    }

    fn left(&self) -> io::Result<Duration> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        Ok(left)
    }
}

impl Read for Timed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.left()?))?;
        self.stream.read(buf)
    }
}

impl Write for Timed<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.left()?))?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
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
    for picture in reply.pictures.iter().chain(&reply.large) {
        output.write_all(&picture.pixels)?;
    }
    output.flush()
}

/// The bytes of a picture of `size`, if one of at most `largest` at `scale` may be that large.
fn picture_len((w, h): (u32, u32), largest: (u32, u32), scale: u32) -> Option<usize> {
    let most = scale.clamp(1, crate::layer_shell::MAX_BUFFER_SCALE);
    if w > largest.0 * most || h > largest.1 * most {
        return None;
    }
    usize::try_from(u64::from(w) * u64::from(h) * 4).ok()
}

/// Reads the reply to `request`. Lists that are too long are cut.
///
/// # Errors
/// The I/O error, or `InvalidData` for anything that is not one, holds too much or has a picture
/// that `request` did not ask for.
pub fn read_reply(input: impl Read, request: &Request) -> io::Result<Reply> {
    let Wanted { want, open, scale } = request.view().unwrap_or(Wanted {
        want: &[],
        open: None,
        scale: 1,
    });
    let too_large = || bad("a picture is too large");
    let mut input = BufReader::new(input);
    let mut line = String::new();
    input.by_ref().take(MAX_HEAD).read_line(&mut line)?;
    let mut reply: Reply = serde_json::from_str(&line)?;
    if reply.pictures.len() > MAX_PICTURES {
        return Err(bad("too many pictures"));
    }
    reply.tools.truncate(MAX_LISTED);
    reply.closed.truncate(MAX_LISTED);
    reply.deleted.truncate(MAX_LISTED);
    reply.ready.truncate(MAX_LISTED);
    let mut left: Vec<i64> = want.iter().map(|(id, _)| *id).collect();
    for picture in &mut reply.pictures {
        let asked = left.iter().position(|id| *id == picture.id);
        left.swap_remove(asked.ok_or_else(|| bad("a picture nobody asked for"))?);
        let len = picture_len(picture.size, PREVIEW, scale).ok_or_else(too_large)?;
        picture.pixels = vec![0; len];
        input.read_exact(&mut picture.pixels)?;
    }
    if let Some(picture) = &mut reply.large {
        if open.is_none_or(|(id, _)| id != picture.id) {
            return Err(bad("a picture nobody asked for"));
        }
        let len = picture_len(picture.size, LARGE, scale).ok_or_else(too_large)?;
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
    let until = Instant::now() + TIMEOUT;
    let stream = UnixStream::connect(path)?;
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    Timed::new(&stream, until).write_all(&line)?;
    read_reply(Timed::new(&stream, until), request)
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

    /// Asks for three pictures of the widget 3 at `scale`.
    fn look(scale: u32) -> Request {
        Request::Look {
            want: vec![(3, 0); MAX_PICTURES],
            open: None,
            scale,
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
        assert_eq!(read_reply(bytes.as_slice(), &look(1))?, reply);
        bytes.pop();
        assert!(read_reply(bytes.as_slice(), &look(1)).is_err(), "cut short");
        Ok(())
    }

    #[test]
    fn oversized_and_malformed_messages_are_refused() -> TestResult {
        let read = |reply: &Reply| -> io::Result<Reply> {
            let mut bytes = Vec::new();
            write_reply(&mut bytes, reply)?;
            read_reply(bytes.as_slice(), &look(1))
        };
        let with = |pictures| Reply {
            pictures,
            ..Reply::default()
        };
        // Refused from the size alone, before any memory is set aside for it.
        assert!(read(&with(vec![picture((u32::MAX, u32::MAX), 0)])).is_err());
        assert!(read(&with(vec![picture((0, 0), 0); MAX_PICTURES + 1])).is_err());
        assert!(read(&with(vec![picture((0, 0), 0); MAX_PICTURES])).is_ok());
        assert!(read_reply(&b"{\"state\":"[..], &look(1)).is_err());

        assert_eq!(read_request(&b"\"undo\"\n"[..])?, Request::Undo);
        let long = "x".repeat(70_000);
        let long = format!("{{\"add\":{{\"title\":\"{long}\",\"on_screen\":true}}}}");
        assert!(read_request(long.as_bytes()).is_err());
        assert!(read_request(&b"{\"run\":\"rm\"}\n"[..]).is_err());
        Ok(())
    }

    #[test]
    fn only_the_pictures_asked_for_are_taken_and_no_larger() {
        let read = |request: &Request, size: (u32, u32)| -> io::Result<Reply> {
            let mut bytes = Vec::new();
            let len = usize::try_from(size.0 * size.1 * 4).unwrap_or(0);
            let reply = Reply {
                pictures: vec![picture(size, len)],
                ..Reply::default()
            };
            write_reply(&mut bytes, &reply)?;
            read_reply(bytes.as_slice(), request)
        };
        let twice = (PREVIEW.0 * 2, PREVIEW.1 * 2);
        assert!(read(&look(1), PREVIEW).is_ok());
        assert!(read(&look(1), twice).is_err(), "asked for at scale 1");
        assert!(read(&look(2), twice).is_ok());
        assert!(read(&look(9000), (PREVIEW.0 * 9, 1)).is_err());
        let other = Request::Look {
            want: vec![(4, 0)],
            open: None,
            scale: 1,
        };
        assert!(read(&other, (1, 1)).is_err());
        assert!(read(&Request::Undo, (1, 1)).is_err());
    }

    #[test]
    fn a_large_picture_is_taken_only_of_the_open_widget() {
        let read = |request: &Request, size: (u32, u32)| -> io::Result<Reply> {
            let mut bytes = Vec::new();
            let len = usize::try_from(size.0 * size.1 * 4).unwrap_or(0);
            let reply = Reply {
                large: Some(picture(size, len)),
                ..Reply::default()
            };
            write_reply(&mut bytes, &reply)?;
            read_reply(bytes.as_slice(), request)
        };
        let open = |id| Request::Look {
            want: vec![(3, 0)],
            open: id,
            scale: 1,
        };
        let got = read(&open(Some((3, 0))), LARGE);
        assert!(got.is_ok_and(|r| r.large.is_some_and(|p| p.pixels.len() == 404 * 600 * 4)));
        assert!(read(&open(Some((3, 0))), (LARGE.0 + 1, 1)).is_err());
        assert!(read(&open(Some((3, 0))), (1, LARGE.1 + 1)).is_err());
        assert!(read(&open(Some((4, 0))), (1, 1)).is_err());
        assert!(read(&open(None), (1, 1)).is_err());
        assert!(read(&Request::Undo, (1, 1)).is_err());
        let click = Request::Click {
            id: 3,
            version: 1,
            from: (0, 0),
            to: (0, 0),
            scale: 1,
        };
        assert!(read(&click, LARGE).is_ok());
    }

    #[test]
    fn endless_lists_are_cut() -> TestResult {
        let reply = Reply {
            tools: vec![Tool::default(); 3000],
            closed: vec![Closed::default(); 3000],
            deleted: vec![Closed::default(); 3000],
            ready: vec![
                Ready {
                    id: 0,
                    title: String::new(),
                    about: String::new(),
                };
                3000
            ],
            ..Reply::default()
        };
        let mut bytes = Vec::new();
        write_reply(&mut bytes, &reply)?;
        let got = read_reply(bytes.as_slice(), &Request::Undo)?;
        let counts = [
            got.tools.len(),
            got.closed.len(),
            got.deleted.len(),
            got.ready.len(),
        ];
        assert_eq!(counts, [MAX_LISTED; 4]);
        Ok(())
    }

    /// Every byte comes in time, the whole never does.
    #[test]
    fn a_peer_that_dribbles_is_given_up() -> TestResult {
        let (ours, theirs) = UnixStream::pair()?;
        let dribble = std::thread::spawn(move || {
            while (&theirs).write_all(b" ").is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let start = Instant::now();
        let read = read_request(Timed::new(&ours, start + Duration::from_millis(300)));
        assert!(read.is_err());
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(ours);
        dribble.join().map_err(|_| "the writer broke")?;
        Ok(())
    }
}
