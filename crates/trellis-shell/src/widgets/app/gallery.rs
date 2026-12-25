//! The widget process's answers to the drawer ([`crate::gallery`]).
//!
//! A thread takes requests off the socket, one connection at a time, and passes them to the
//! event loop, which owns the widgets; a client that stalls only holds up that thread. Nothing
//! is said, and nothing done, while the widgets are hidden.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use trellis_rhai_host::Widget;
use trellis_rhai_host::widgets::{MAX_STORED_TEMPORARY, StoredWidget};

use super::{App, Incoming, Output};
use crate::gallery::ready;
use crate::gallery::wire::{
    Act, Closed, MAX_PICTURES, Ready, Reply, Request, State, Tool, read_request, write_reply,
};
use crate::layer_shell::MAX_BUFFER_SCALE;
use crate::widgets::desk::Move;
use crate::widgets::place::named;

/// Longest a client may take to send its request or to read the reply.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a picture stays wanted after the drawer asked for it. It asks every second.
const WATCH: Duration = Duration::from_secs(3);

/// Closed widgets listed; those that had been in the user's tools are always listed.
const LISTED_CLOSED: usize = 20;

/// Listens at `path` for drawers. The caller holds this display's lock, so whatever is at
/// `path` was left behind.
pub(super) fn listen(path: &Path, sender: Sender<Incoming>) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let listener = UnixListener::bind(path)?;
    // The runtime directory already keeps others out.
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    std::thread::Builder::new()
        .name("drawer".to_owned())
        .spawn(move || {
            for stream in listener.incoming() {
                let served = stream.and_then(|stream| serve(&stream, &sender));
                if let Err(err) = served {
                    tracing::debug!(error = %err, "the drawer went away");
                    // Out of files, say: no reason to spin.
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        })?;
    Ok(())
}

fn serve(stream: &UnixStream, sender: &Sender<Incoming>) -> io::Result<()> {
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    let request = read_request(stream)?;
    let (reply, answer) = sync_channel(1);
    let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
    sender.send(Incoming::Asked(request, reply)).map_err(gone)?;
    let answer = answer
        .recv_timeout(CLIENT_TIMEOUT)
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?;
    write_reply(stream, &answer)
}

fn ago(at: &str, now: DateTime<Utc>) -> String {
    let Ok(at) = DateTime::parse_from_rfc3339(at) else {
        return String::new();
    };
    let minutes = (now - at.with_timezone(&Utc)).num_minutes();
    match minutes {
        ..=0 => "just now".to_owned(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        1440..=2879 => "yesterday".to_owned(),
        _ => at.with_timezone(&Local).format("%-d %B").to_string(),
    }
}

fn closed(stored: Vec<StoredWidget>, now: DateTime<Utc>) -> Vec<Closed> {
    stored
        .into_iter()
        .enumerate()
        .filter(|(n, w)| *n < LISTED_CLOSED || w.was_kept)
        .take(MAX_STORED_TEMPORARY)
        .map(|(_, w)| Closed {
            id: w.id,
            when: ago(&w.stored_at, now),
            title: w.title,
            was_kept: w.was_kept,
        })
        .collect()
}

impl App {
    /// Answers `request` through `reply`.
    pub(super) fn answer(&mut self, request: &Request, reply: &SyncSender<Reply>) {
        let now = Instant::now();
        // The drawer is gone if this fails.
        let _ = reply.try_send(self.reply_to(request, now));
    }

    fn reply_to(&mut self, request: &Request, now: Instant) -> Reply {
        if !self.allowed(now) {
            let off = self.supervisor_seen.is_some()
                && !self.desk.snapshot().privacy.active
                && !self.desk.snapshot().config.conjure.enabled;
            return Reply {
                state: if off { State::Off } else { State::Hidden },
                ..Reply::default()
            };
        }
        let done = match request {
            Request::Look { .. } => None,
            Request::Do { id, act } => Some(self.act(*id, act, now)),
            Request::Add(title) => Some(self.desk.add_ready(title, now)),
            Request::Undo => {
                let undone = self.desk.undo(now);
                self.follow_places();
                Some(undone)
            }
        };
        let mut reply = self.lists();
        if let Request::Look { want, scale } = request {
            self.picture(want, *scale, now, &mut reply);
        }
        if let Some(done) = done {
            reply.refused = done.is_err();
            reply.said = Some(done.unwrap_or_else(|why| why));
        }
        reply
    }

    /// Carries out `act` on the widget `id`: from its own menu or from the drawer.
    pub(super) fn act(&mut self, id: i64, act: &Act, now: Instant) -> Result<String, String> {
        let to = match act {
            Act::Place(name) => self.move_to(id, name),
            _ => None,
        };
        let done = self.desk.act(id, act, to.as_ref(), now);
        self.follow_places();
        done
    }

    /// From where a widget on the screen would go where on being put at the place `name`.
    fn move_to(&self, id: i64, name: &str) -> Option<Move> {
        let Output { name: on, area, .. } = self.output.as_ref()?;
        let surface = self.surfaces.iter().find(|s| s.id == id)?;
        Some(Move {
            output: on.clone(),
            from: surface.place,
            to: named(name, surface.size, *area)?,
        })
    }

    fn lists(&self) -> Reply {
        let now = Utc::now();
        let tool = |widget: &Widget| Tool {
            id: widget.id,
            title: widget.title.clone(),
            about: if widget.description.trim() == widget.title {
                String::new()
            } else {
                widget.description.clone()
            },
            kept: widget.kept,
            on_screen: widget.on_screen,
            floats: widget.on_top,
            changed_by_ai: widget.changed_by_ai,
            hours_left: widget
                .expires_at
                .map(|at| u32::try_from((at - now).num_hours() + 1).unwrap_or(0)),
            trouble: widget.error.is_some(),
            seen: self.desk.fingerprint(&widget.script),
        };
        let tools: Vec<Tool> = self.desk.items().iter().map(|i| tool(&i.widget)).collect();
        let ready = ready::ALL
            .iter()
            .filter(|r| !tools.iter().any(|t| t.title.eq_ignore_ascii_case(r.title)))
            .map(|r| Ready {
                title: r.title.to_owned(),
                about: r.about.to_owned(),
            })
            .collect();
        Reply {
            state: State::Ready,
            tools,
            closed: closed(self.desk.store().stored(u32::MAX).unwrap_or_default(), now),
            ready,
            undo: self.desk.undo_label().map(str::to_owned),
            ..Reply::default()
        }
    }

    /// Adds the pictures of `want` that differ from what the drawer has.
    fn picture(&mut self, want: &[(i64, u64)], scale: u32, now: Instant, reply: &mut Reply) {
        let want = want.get(..MAX_PICTURES).unwrap_or(want);
        let ids = want.iter().map(|(id, _)| *id).collect();
        self.desk.watch(ids, now + WATCH);
        self.desk.run_due(now, Local::now());
        self.recolor(now);
        let mut look = self.look.clone();
        look.scale = scale.clamp(1, MAX_BUFFER_SCALE);
        for (id, have) in want {
            let Some(item) = self.desk.items().iter().find(|i| i.widget.id == *id) else {
                continue;
            };
            if let Some(picture) = self.previews.of(item, &look, self.look_version)
                && picture.version != *have
            {
                reply.pictures.push(picture.clone());
            }
        }
        self.previews.looked(want, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    #[test]
    fn times_read_like_a_person_would_say_them() {
        let now = Utc::now();
        let before = |minutes| ago(&(now - TimeDelta::minutes(minutes)).to_rfc3339(), now);
        assert_eq!(before(-5), "just now");
        assert_eq!(before(59), "59 min ago");
        assert_eq!(before(61), "1 h ago");
        assert_eq!(before(1500), "yesterday");
        assert!(
            before(60 * 24 * 40)
                .chars()
                .next()
                .is_some_and(char::is_numeric)
        );
        assert_eq!(ago("nonsense", now), "");
    }

    #[test]
    fn widgets_that_were_tools_stay_listed_however_old() {
        let stored = (0..60)
            .map(|n| StoredWidget {
                id: n,
                slug: String::new(),
                title: format!("w{n}"),
                description: String::new(),
                stored_at: String::new(),
                was_kept: n == 55,
            })
            .collect();
        let listed = closed(stored, Utc::now());
        assert_eq!(listed.len(), LISTED_CLOSED + 1);
        assert!(listed.last().is_some_and(|c| c.id == 55 && c.was_kept));
    }
}
