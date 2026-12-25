//! The widget process's answers to the drawer ([`crate::gallery`]).
//!
//! A thread takes requests off the socket, one connection at a time, and passes them to the
//! event loop, which owns the widgets; a client that stalls only holds up that thread. Nothing
//! is said, and nothing done, while the widgets are hidden.

use std::fs;
use std::io::{self, Read as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use trellis_proto::is_twelve_hour_clock;
use trellis_rhai_host::Widget;
use trellis_rhai_host::storage::Alert;
use trellis_rhai_host::widgets::{DELETED_FOR, MAX_STORED_TEMPORARY, StoredWidget};

use super::{App, Incoming, Output, due_time};
use crate::gallery::ready;
use crate::gallery::wire::{
    Act, Closed, MAX_LISTED, MAX_PICTURES, Missed, Ready, Reply, Request, State, Timed, Tool,
    Wanted, read_request, write_reply,
};
use crate::layer_shell::MAX_BUFFER_SCALE;
use crate::widgets::desk::Move;
use crate::widgets::opened::Click;
use crate::widgets::place::named;
use crate::widgets::scene::Look;

/// Longest a client may take for everything: its request, the wait and reading the reply.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a picture stays wanted after the drawer asked for it. It asks every second.
const WATCH: Duration = Duration::from_secs(3);

/// Closed widgets listed; those that had been in the user's tools are always listed.
const LISTED_CLOSED: usize = 20;

/// A request on its way to the event loop.
pub(super) struct Asked {
    request: Request,
    reply: SyncSender<Reply>,
    /// Nobody waits for the reply after this.
    until: Instant,
    peer: UnixStream,
}

/// Whether whoever is at the other end of `peer` has hung up. They send nothing after their
/// request, so there is either nothing to read or the end.
fn has_hung_up(mut peer: &UnixStream) -> bool {
    if peer.set_nonblocking(true).is_err() {
        return true;
    }
    let read = peer.read(&mut [0]);
    let back = peer.set_nonblocking(false);
    back.is_err() || !matches!(read, Err(err) if err.kind() == io::ErrorKind::WouldBlock)
}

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
    let until = Instant::now() + CLIENT_TIMEOUT;
    let request = read_request(Timed::new(stream, until))?;
    let (reply, answer) = sync_channel(1);
    let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
    let asked = Asked {
        request,
        reply,
        until,
        peer: stream.try_clone()?,
    };
    sender
        .send(Incoming::Asked(Box::new(asked)))
        .map_err(gone)?;
    let answer = answer
        .recv_timeout(until.saturating_duration_since(Instant::now()))
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?;
    write_reply(Timed::new(stream, until), &answer)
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

/// Until when what was deleted at `at` can be brought back.
fn until(at: &str, now: DateTime<Local>, twelve_hour: bool) -> String {
    let Ok(at) = DateTime::parse_from_rfc3339(at) else {
        return String::new();
    };
    let end = at.with_timezone(&Local) + DELETED_FOR;
    let time = end.format(if twelve_hour { "%-I:%M %p" } else { "%H:%M" });
    if end.date_naive() > now.date_naive() {
        format!("tomorrow, {time}")
    } else {
        time.to_string()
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
    /// Answers a request, unless nobody waits any more: a change must not come after the user
    /// has seen it fail.
    pub(super) fn answer(&mut self, asked: &Asked) {
        let Asked {
            request,
            reply,
            until,
            peer,
        } = asked;
        let now = Instant::now();
        if now >= *until || has_hung_up(peer) {
            return;
        }
        // The drawer is gone if this fails.
        let _ = reply.try_send(self.reply_to(request, now));
    }

    fn reply_to(&mut self, request: &Request, now: Instant) -> Reply {
        if !self.allowed(now) {
            let off = self.supervisor_seen.is_some()
                && !self.desk.snapshot().privacy.hides_content()
                && !self.desk.snapshot().config.conjure.enabled;
            return Reply {
                state: if off { State::Off } else { State::Hidden },
                ..Reply::default()
            };
        }
        let done = match request {
            Request::Look { .. } => None,
            Request::Click {
                id,
                version,
                from,
                to,
                ..
            } => {
                let click = Click {
                    version: *version,
                    from: *from,
                    to: *to,
                };
                self.click_in_drawer(*id, &click, now).err().map(Err)
            }
            Request::Do { id, act } => Some(self.act(*id, act, now)),
            Request::Add { title, on_screen } => Some(self.desk.add_ready(title, *on_screen, now)),
            Request::HideAll(hide) => Some(Ok(self.hide_all(*hide))),
            Request::Undo => {
                let undone = self.desk.undo(now);
                self.follow_places();
                Some(undone)
            }
        };
        let mut reply = self.lists();
        if let Some(view) = request.view() {
            self.picture(&view, now, &mut reply);
        }
        if let Some(done) = done {
            reply.refused = done.is_err();
            reply.said = Some(done.unwrap_or_else(|why| why));
        }
        reply
    }

    /// Hides every widget, or brings them back; without a word on which, the other of the two.
    fn hide_all(&mut self, hide: Option<bool>) -> String {
        if hide.unwrap_or_else(|| self.desk.away().is_empty()) {
            match self.desk.hide_all() {
                0 => "There is no widget on the screen to hide.".to_owned(),
                1 => "Your widget is hidden".to_owned(),
                n => format!("Your {n} widgets are hidden"),
            }
        } else {
            self.desk.bring_back();
            "Your widgets are back".to_owned()
        }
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
        let twelve_hour = is_twelve_hour_clock(&self.desk.snapshot().config.bar.clock_format);
        let missed = |alert: Alert| Missed {
            at: alert.at,
            when: due_time(&alert, twelve_hour),
            text: alert.text,
        };
        let tool = |widget: &Widget, hidden: bool, untold: Option<Alert>| Tool {
            id: widget.id,
            title: widget.title.clone(),
            about: if widget.description.trim() == widget.title {
                String::new()
            } else {
                widget.description.clone()
            },
            kept: widget.kept,
            on_screen: widget.on_screen,
            hidden,
            floats: widget.on_top,
            changed_by_ai: widget.changed_by_ai,
            hours_left: widget
                .expires_at
                // Past that it waits for its timer to be told.
                .filter(|at| *at > now)
                .map(|at| u32::try_from((at - now).num_hours() + 1).unwrap_or(0)),
            trouble: widget.error.is_some(),
            missed: untold.map(missed),
            seen: self.desk.fingerprint(&widget.script),
        };
        let tools: Vec<Tool> = self
            .desk
            .items()
            .iter()
            .map(|i| {
                let hidden = i.widget.on_screen && !self.desk.is_shown(i);
                tool(&i.widget, hidden, self.desk.missed_alert(i))
            })
            .collect();
        let ready = ready::ALL
            .iter()
            .zip(0..)
            .filter(|(r, _)| !tools.iter().any(|t| t.title.eq_ignore_ascii_case(r.title)))
            .map(|(r, id)| Ready {
                id,
                title: r.title.to_owned(),
                about: r.about.to_owned(),
            })
            .collect();
        Reply {
            state: State::Ready,
            hidden: !self.desk.away().is_empty(),
            tools,
            closed: closed(self.desk.store().stored(u32::MAX).unwrap_or_default(), now),
            deleted: self.deleted(),
            ready,
            undo: self.desk.undo_label().map(str::to_owned),
            ..Reply::default()
        }
    }

    fn deleted(&self) -> Vec<Closed> {
        let format = &self.desk.snapshot().config.bar.clock_format;
        let twelve_hour = is_twelve_hour_clock(format);
        let deleted = self.desk.store().deleted().unwrap_or_default();
        deleted
            .into_iter()
            .take(MAX_LISTED)
            .map(|w| Closed {
                id: w.id,
                when: until(&w.stored_at, Local::now(), twelve_hour),
                title: w.title,
                was_kept: w.was_kept,
            })
            .collect()
    }

    /// Carries out a click on the widget that is open in the drawer, as on the desktop.
    fn click_in_drawer(&mut self, id: i64, click: &Click, now: Instant) -> Result<(), String> {
        // The AI may have changed it a moment ago.
        if let Err(err) = self.desk.reload_if_changed(now) {
            tracing::debug!(error = %err, "could not look for changes");
        }
        let item = self.desk.items().iter().find(|i| i.widget.id == id);
        let item = item.ok_or("That widget is not there any more.")?;
        let script = self.desk.fingerprint(&item.widget.script);
        let control = self.opened.control(item, script, click, &self.look, now)?;
        if let Some(control) = control {
            self.desk.press(id, &control, now, Local::now());
        }
        Ok(())
    }

    /// Adds the large picture of the open widget if it differs from the picture `have`.
    fn large(&mut self, (id, have): (i64, u64), look: &Look, now: Instant, reply: &mut Reply) {
        let Some(item) = self.desk.items().iter().find(|i| i.widget.id == id) else {
            return;
        };
        let script = self.desk.fingerprint(&item.widget.script);
        let picture = self
            .opened
            .picture(item, script, look, self.look_version, now);
        reply.large = picture.filter(|p| p.version != have).cloned();
        let left = |at: Instant| at.saturating_duration_since(now).as_millis();
        let due = self.desk.due_of(id).map(left);
        reply.next_ms = due.and_then(|ms| u32::try_from(ms).ok());
    }

    /// Adds the pictures of `view` that differ from what the drawer has.
    fn picture(&mut self, view: &Wanted<'_>, now: Instant, reply: &mut Reply) {
        let (want, scale) = (view.want, view.scale);
        let want = want.get(..MAX_PICTURES).unwrap_or(want);
        let ids = want.iter().chain(&view.open).map(|(id, _)| *id).collect();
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
        if let Some(open) = view.open {
            self.large(open, &look, now, reply);
        }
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
    fn the_end_of_the_day_to_undo_is_in_the_bars_clock() -> Result<(), &'static str> {
        use chrono::TimeZone as _;
        let now = Local
            .with_ymd_and_hms(2026, 12, 23, 14, 30, 0)
            .earliest()
            .ok_or("no such time")?;
        let just = now.to_rfc3339();
        assert_eq!(until(&just, now, true), "tomorrow, 2:30 PM");
        assert_eq!(until(&just, now, false), "tomorrow, 14:30");
        let before = (now - TimeDelta::hours(20)).to_rfc3339();
        assert_eq!(until(&before, now, true), "6:30 PM");
        assert_eq!(until("nonsense", now, true), "");
        Ok(())
    }

    #[test]
    fn whoever_hung_up_gets_nothing_done() -> io::Result<()> {
        let (ours, theirs) = UnixStream::pair()?;
        assert!(!has_hung_up(&ours));
        drop(theirs);
        assert!(has_hung_up(&ours));
        Ok(())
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
