//! The resident widget process: one event loop over Wayland, the supervisor's state, the
//! folder and archive, and the clock.
//!
//! Every widget has its own layer surface, exactly as large as its card, so clicks beside a
//! widget reach whatever is behind it. The surfaces ask for no keyboard. The process sleeps
//! until something is due; a widget's surface is touched only when its [`Card`] differs from
//! the one it shows. While nobody can see a widget, its script does not run ([`crate::seen`]).
//!
//! # Dragging
//! While a button is held, pointer positions stay relative to where the surface was when it
//! went down (Smithay's click grab and wlroots' `seatop_down` both keep that origin), so the
//! new place is the old one plus the pointer's travel, however late the compositor moves the
//! surface.
//!
//! # Privacy
//! Until the supervisor's first snapshot, during Privacy Blackout, while locked (which turns
//! blackout on) and when the supervisor has been gone for [`SUPERVISOR_GRACE`], no script runs
//! and no surface exists.

mod gallery;

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::os::fd::AsFd as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, TimeDelta, Utc};
use notify::Watcher as _;
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::output::{OutputInfo, OutputState};
use smithay_client_toolkit::reexports::calloop::channel::{self, Sender};
use smithay_client_toolkit::reexports::calloop::generic::Generic;
use smithay_client_toolkit::reexports::calloop::{
    EventLoop, Interest, LoopHandle, Mode, PostAction,
};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::QueueHandle;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{
    wl_output, wl_pointer, wl_shm, wl_surface,
};
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface,
};
use smithay_client_toolkit::shm::Shm;
use smithay_client_toolkit::shm::slot::SlotPool;
use trellis_proto::runtime_paths::pieces_file;
use trellis_proto::{ShowDesktop, StateSnapshot, is_twelve_hour_clock};
use trellis_rhai_host::WidgetStore;
use trellis_rhai_host::storage::Alert;
use trellis_rhai_host::widgets::Place;
use trellis_watch::Watchdog;
use trellis_watch::record::Record;

use self::gallery::Asked;
use super::WidgetsError;
use super::alerts::tell;
use super::aside::{Aside, desktop_shown, is_covered};
use super::card::{Card, Menu, Standing};
use super::desk::{Desk, Item, MAX_TURN};
use super::opened::Opened;
use super::picture::Picture;
use super::place::{Size, find_room, keep_inside};
use super::previews::Previews;
use super::scene::{Area, Control, Look};
use super::system::Sampler;
use crate::bar_loop::ClockTimer;
use crate::gallery::wire::{Act, socket_path};
use crate::ipc_client::{LiveShellState, spawn_ipc_thread};
use crate::layer_shell::MAX_BUFFER_SCALE;
use crate::seen::Seen;
use crate::text::TextRenderer;
use crate::theme::LiveTheme;

/// Namespace of the widgets' layer surfaces.
pub const WIDGET_NAMESPACE: &str = trellis_proto::conjure::WIDGET_NAMESPACE;

use trellis_proto::conjure::PRIVATE_WIDGET_NAMESPACE;

/// How long the supervisor may be gone before the widgets hide: without it nobody would say
/// that a blackout began.
pub const SUPERVISOR_GRACE: Duration = Duration::from_secs(3);

/// Longest wait for the compositor's "draw now" before drawing anyway.
const FRAME_TIMEOUT: Duration = Duration::from_millis(50);

/// How long file changes are collected before looking at the files.
const SETTLE: Duration = Duration::from_millis(60);

/// Longest time between two looks at the folder, in case a change was missed.
const MAX_SYNC_GAP: Duration = Duration::from_secs(600);

/// How long a widget says why its menu did nothing.
const REFUSAL: Duration = Duration::from_secs(4);

/// Longest sleep while an alert is set, and so how late it can be after the machine woke up.
const ALERT_LOOK: Duration = Duration::from_secs(60);

/// How late an alert may be without saying so.
const LATE: TimeDelta = TimeDelta::seconds(90);

/// Environment variable naming the program that shows alerts, instead of `notify-send`.
pub const NOTIFY_COMMAND_ENV: &str = "TRELLIS_NOTIFY_CMD";

/// Travel before a press becomes a drag, in logical pixels.
const DRAG_THRESHOLD: f64 = 4.0;

/// What reaches the event loop from other threads.
enum Incoming {
    /// The supervisor's state changed.
    State,
    /// Something in the watched folders changed.
    Files,
    /// The drawer asks for something.
    Asked(Box<Asked>),
    /// A notification for this alert of this widget was shown, or could not be.
    Told(i64, Alert, bool),
}

/// One widget's surface.
pub(super) struct Surface {
    id: i64,
    /// Left out of pictures of the screen ([`Item::reads_programs`]).
    private: bool,
    pub(super) layer: LayerSurface,
    pub(super) configured: bool,
    pool: Option<SlotPool>,
    /// The card it shows, and the look version it was drawn with.
    shown: Option<(Card, u64)>,
    picture: Picture,
    /// Logical size.
    size: Size,
    /// Where it belongs. It sits higher while its menu would not fit below.
    place: Place,
    /// Margins last committed.
    at: Place,
    on_top: bool,
    /// When the last commit was made, until the compositor asks for the next.
    pub(super) waiting_since: Option<Instant>,
    /// Whether anybody can see it.
    pub(super) seen: Seen,
}

/// A button press that has not been released.
struct Press {
    id: i64,
    /// Where on the surface.
    at: (f64, f64),
    /// Where the surface was.
    origin: Place,
    /// What was under it.
    control: Option<Control>,
    dragging: bool,
}

/// The pointer and what it is doing.
#[derive(Default)]
struct PointerState {
    over: Option<(i64, (f64, f64))>,
    press: Option<Press>,
    menu: Option<(i64, Menu)>,
    /// Why a menu's row did nothing, shown on that widget until then.
    refusal: Option<(i64, String, Instant)>,
}

/// The process's state.
pub(super) struct App {
    pub(super) registry_state: RegistryState,
    pub(super) output_state: OutputState,
    pub(super) seat_state: SeatState,
    pub(super) shm: Shm,
    pub(super) pointer_device: Option<wl_pointer::WlPointer>,
    compositor: CompositorState,
    layer_shell: LayerShell,
    qh: QueueHandle<Self>,
    shared: Arc<Mutex<LiveShellState>>,
    desk: Desk,
    pub(super) surfaces: Vec<Surface>,
    pointer: PointerState,
    look: Look,
    /// The theme's colours, which change with day and night.
    colors: LiveTheme,
    look_version: u64,
    font_family: String,
    output: Option<Output>,
    /// When the supervisor was last known to be there.
    supervisor_seen: Option<Instant>,
    sync_at: Option<Instant>,
    /// The pictures the drawer shows.
    previews: Previews,
    /// The widget that is open in the drawer.
    opened: Opened,
    /// Whether floating widgets make way for a window.
    aside: Aside,
    /// Where the widgets the user has hidden are remembered, and what it says.
    hidden_file: PathBuf,
    hidden: BTreeSet<i64>,
    /// For the threads that show notifications.
    sender: Sender<Incoming>,
    /// Shows a widget's alert as a notification.
    notifier: String,
}

/// The output the widgets are on.
#[derive(Clone, PartialEq)]
struct Output {
    handle: wl_output::WlOutput,
    name: String,
    /// Logical size without the bar.
    area: Size,
    scale: u32,
}

impl App {
    fn on_incoming(&mut self, incoming: &Incoming) {
        match incoming {
            Incoming::State => self.take_state(Instant::now()),
            Incoming::Files => {
                let soon = Instant::now() + SETTLE;
                self.sync_at = Some(self.sync_at.map_or(soon, |at| at.min(soon)));
            }
            Incoming::Asked(asked) => self.answer(asked),
            Incoming::Told(id, alert, told) => {
                let now = Instant::now();
                self.desk.alert_told(*id, alert, *told, now);
                // A temporary widget may only have waited for this.
                self.sync_at = Some(now);
            }
        }
    }

    /// Takes the supervisor's newest state, and the look and output size that depend on it.
    fn take_state(&mut self, now: Instant) {
        let (snapshot, live) = self.shared.lock().map_or((None, false), |s| {
            (s.synced.then(|| s.snapshot.clone()), s.connected)
        });
        let Some(snapshot) = snapshot else {
            return;
        };
        if live {
            self.supervisor_seen = Some(now);
        }
        self.restyle(&snapshot, now);
        let hours = i64::from(snapshot.config.conjure.temporary_hours);
        self.desk.set_lifetime(chrono::TimeDelta::hours(hours));
        self.desk.set_snapshot(snapshot, now);
        self.choose_output();
    }

    fn restyle(&mut self, snapshot: &StateSnapshot, now: Instant) {
        let config = &snapshot.config.theme;
        if config.font_family != self.font_family {
            self.look.text = TextRenderer::system(&config.font_family);
            self.font_family.clone_from(&config.font_family);
            self.look_version += 1;
        }
        self.colors.set_config(config);
        self.recolor(now);
    }

    /// Takes the theme's colours of this moment; new ones repaint every widget.
    fn recolor(&mut self, now: Instant) {
        if self.colors.poll(now) {
            self.look.theme = *self.colors.colors();
            self.look_version += 1;
        }
    }

    /// Whether widgets may be seen and run at `now`.
    fn allowed(&self, now: Instant) -> bool {
        let connected = self.shared.lock().is_ok_and(|s| s.connected);
        let snapshot = self.desk.snapshot();
        !snapshot.privacy.hides_content()
            && snapshot.config.conjure.enabled
            && self.supervisor_seen.is_some_and(|seen| {
                connected || now.saturating_duration_since(seen) < SUPERVISOR_GRACE
            })
    }

    /// Picks the output: the one in use while it exists, else the first.
    pub(super) fn choose_output(&mut self) {
        let bar = &self.desk.snapshot().config.bar;
        let bar_height = if bar.enabled {
            u32::from(bar.height_px)
        } else {
            0
        };
        let describe = |handle: wl_output::WlOutput| {
            let info = self.output_state.info(&handle)?;
            let (w, h) = logical_size(&info)?;
            Some(Output {
                handle,
                name: info.name.unwrap_or_else(|| "default".to_owned()),
                area: (w, h.saturating_sub(bar_height)),
                scale: u32::try_from(info.scale_factor)
                    .unwrap_or(1)
                    .clamp(1, MAX_BUFFER_SCALE),
            })
        };
        let mut outputs: Vec<Output> = self.output_state.outputs().filter_map(describe).collect();
        let current = outputs
            .iter()
            .position(|o| self.output.as_ref().is_some_and(|c| c.handle == o.handle))
            .unwrap_or(0);
        let chosen = (current < outputs.len()).then(|| outputs.swap_remove(current));
        if chosen == self.output {
            return;
        }
        if let Some(output) = &chosen
            && output.scale != self.look.scale
        {
            self.look.scale = output.scale;
            self.look_version += 1;
        }
        // New surfaces, at the places remembered for this output.
        self.output = chosen;
        self.surfaces.clear();
    }

    /// Looks at the folder and the archive if their files changed, and puts away what expired.
    fn sync(&mut self, now: Instant) {
        if self.sync_at.is_some_and(|at| at > now) {
            return;
        }
        let next = self
            .desk
            .sync_folder(now)
            .and_then(|()| self.desk.put_away_expired(now));
        let wait = match next {
            Ok(next) => next.unwrap_or(MAX_SYNC_GAP).min(MAX_SYNC_GAP),
            Err(err) => {
                tracing::warn!(error = %err, "could not load the widgets");
                // Another process may hold the archive; what changed must still show up.
                let _ = self.desk.reload_if_changed(now);
                Duration::from_secs(5)
            }
        };
        self.sync_at = Some(now + wait);
        self.follow_places();
    }

    /// Moves surfaces whose stored place another process changed.
    fn follow_places(&mut self) {
        let Some(output) = &self.output else {
            return;
        };
        for surface in &mut self.surfaces {
            if self
                .pointer
                .press
                .as_ref()
                .is_some_and(|p| p.id == surface.id)
            {
                continue;
            }
            if let Ok(Some(place)) = self.desk.store().place(surface.id, &output.name) {
                surface.place = place;
            }
        }
    }

    /// One turn: run what is due, then bring the surfaces in line.
    fn step(&mut self) {
        let now = Instant::now();
        self.sync(now);
        self.previews.tidy(now);
        self.opened.tidy(now);
        if !self.allowed(now) {
            self.surfaces.clear();
            self.pointer = PointerState::default();
            return;
        }
        if self
            .pointer
            .refusal
            .as_ref()
            .is_some_and(|(_, _, until)| *until <= now)
        {
            self.pointer.refusal = None;
        }
        self.recolor(now);
        self.make_way(now);
        let unseen = self.surfaces.iter().filter(|s| !s.seen.at(now));
        self.desk.set_unseen(unseen.map(|s| s.id).collect(), now);
        self.desk.run_due(now, Local::now());
        self.tell_alerts();
        let desk = &self.desk;
        self.surfaces.retain(|s| {
            desk.items()
                .iter()
                .any(|i| i.widget.id == s.id && i.reads_programs() == s.private && desk.is_shown(i))
        });
        let gone = |id: i64| !self.surfaces.iter().any(|s| s.id == id);
        if self.pointer.over.is_some_and(|(id, _)| gone(id)) {
            self.pointer = PointerState::default();
        }
        for index in 0..self.desk.items().len() {
            let started = Instant::now();
            let shown = self.show(index, now);
            self.desk
                .record()
                .note("drawing the widgets", started.elapsed(), MAX_TURN);
            if let Err(why) = shown {
                tracing::warn!(why, "could not draw a widget");
            }
        }
    }

    /// How long the loop may sleep.
    fn wait(&self) -> Option<Duration> {
        let now = Instant::now();
        let until = |at: Instant| at.saturating_duration_since(now);
        let sync = self.sync_at.map(until);
        let pictures = [self.previews.due(), self.opened.due()];
        let pictures = pictures.into_iter().flatten().min().map(until);
        if !self.allowed(now) {
            return sync.into_iter().chain(pictures).min();
        }
        let refusal = self.pointer.refusal.as_ref().map(|(_, _, at)| until(*at));
        let frame = self
            .surfaces
            .iter()
            .filter_map(|s| s.waiting_since)
            .map(|at| until(at + FRAME_TIMEOUT))
            .min();
        let unseen = self.surfaces.iter().filter(|s| !s.seen.at(now));
        let lost = unseen.filter_map(|s| s.seen.gives_up_at()).map(until).min();
        // Losing the supervisor has to be noticed without an event.
        let gone = (!self.shared.lock().is_ok_and(|s| s.connected))
            .then(|| self.supervisor_seen.map(|at| until(at + SUPERVISOR_GRACE)))
            .flatten();
        // The clock these are for goes on while the machine sleeps, and can be set.
        let alert = self.desk.next_alert(Utc::now(), now);
        let alert = alert.map(|left| left.min(ALERT_LOOK));
        // So does the evening.
        let colors = self.colors.longest_sleep();
        [
            sync,
            pictures,
            alert,
            self.aside.due().map(until),
            refusal,
            self.desk.next_due(now).map(until),
            frame,
            lost,
            gone,
            colors,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Lets floating widgets make way for a window that covers their screen, shows the hidden
    /// ones while the user looks at the desktop to see the widgets, and remembers what the user
    /// has hidden.
    fn make_way(&mut self, now: Instant) {
        let snapshot = self.desk.snapshot();
        let name = self.output.as_ref().map(|output| output.name.as_str());
        let desktop = name.map_or(ShowDesktop::Off, |name| desktop_shown(&snapshot.wm, name));
        let covered = snapshot.config.conjure.step_aside
            && name.is_some_and(|name| is_covered(&snapshot.wm, name));
        if desktop.hides_windows() {
            self.aside.stand_down();
        }
        let aside = self.aside.update(covered, now);
        self.desk.set_aside(aside);
        // At the last step the compositor takes every widget out of view by itself; the hidden
        // ones are put away again here meanwhile, so that none shows when the windows return.
        self.desk.set_peek(desktop == ShowDesktop::Widgets);
        if *self.desk.away() != self.hidden {
            self.hidden.clone_from(self.desk.away());
            if let Err(err) = remember(&self.hidden_file, &self.hidden) {
                tracing::warn!(error = %err, "hidden widgets will be back after a reload");
            }
        }
    }

    /// Tells the user what widgets asked to have said by now.
    fn tell_alerts(&mut self) {
        let now = Local::now();
        let format = &self.desk.snapshot().config.bar.clock_format;
        let twelve_hour = is_twelve_hour_clock(format);
        let at = Instant::now();
        for (id, title, alert) in self.desk.due_alerts(now.to_utc(), at) {
            let (title, text) = notice(&title, &alert, now, twelve_hour);
            let args = ["--app-name=Trellis widgets", "--", &title, &text];
            let args = args.map(str::to_owned).to_vec();
            let (sender, what) = (self.sender.clone(), alert.clone());
            let ended = move |told| {
                let _ = sender.send(Incoming::Told(id, what, told));
            };
            if let Err(err) = tell(self.notifier.clone(), args, ended) {
                tracing::warn!(error = %err, "could not say that a timer has ended");
                self.desk.alert_told(id, &alert, false, at);
            }
        }
    }

    fn card(&self, item: &Item) -> Option<Card> {
        let id = item.widget.id;
        let mut card = Card::at_rest(&item.widget.title, item.contents.clone()?, item.width);
        card.standing = match (item.widget.kept, item.widget.changed_by_ai) {
            (false, _) => Standing::Temporary,
            (true, false) => Standing::Kept,
            (true, true) => Standing::ChangedByAi,
        };
        card.on_top = item.widget.on_top;
        card.menu = self
            .pointer
            .menu
            .filter(|(menu_of, _)| *menu_of == id)
            .map_or(Menu::Closed, |(_, menu)| menu);
        card.refusal = self
            .pointer
            .refusal
            .as_ref()
            .filter(|(of, _, _)| *of == id)
            .map(|(_, why, _)| why.clone());
        if let Some((over, at)) = self.pointer.over
            && over == id
        {
            card.hovered = true;
            card.hot = self
                .surfaces
                .iter()
                .find(|s| s.id == id)
                .and_then(|s| s.picture.scene().control_at(self.to_buffer(at)))
                .cloned();
        }
        Some(card)
    }

    fn to_buffer(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let scale = f64::from(self.look.scale);
        (x * scale, y * scale)
    }

    /// Creates, redraws, moves or raises the surface of item `index`, as far as it needs it.
    fn show(&mut self, index: usize, now: Instant) -> Result<(), String> {
        let (Some(item), Some(output)) = (self.desk.items().get(index), self.output.clone()) else {
            return Ok(());
        };
        if !self.desk.is_shown(item) {
            return Ok(());
        }
        let Some(card) = self.card(item) else {
            return Ok(());
        };
        let (id, on_top) = (item.widget.id, item.widget.on_top);
        let private = item.reads_programs();
        let Some(position) = self.surfaces.iter().position(|s| s.id == id) else {
            self.create(id, (on_top, private), &card, &output);
            return Ok(());
        };
        let version = self.look_version;
        let Some(surface) = self.surfaces.get_mut(position) else {
            return Ok(());
        };
        if !surface.configured {
            return Ok(());
        }
        if let Some(since) = surface.waiting_since
            && now.saturating_duration_since(since) < FRAME_TIMEOUT
        {
            return Ok(());
        }
        surface.waiting_since = None;
        let mut commit = false;
        let looks_the_same = surface
            .shown
            .as_ref()
            .is_some_and(|(shown, v)| *v == version && *shown == card);
        if !looks_the_same {
            let scene = card.compose(&self.look);
            surface.size = logical(scene.size, self.look.scale);
            let places = surface.picture.update(scene, &self.look, version);
            if !places.is_empty() {
                if let Err(err) = attach(surface, &places, self.look.scale, &self.shm) {
                    surface.picture.forget();
                    return Err(err);
                }
                commit = true;
            }
            surface.shown = Some((card, version));
        }
        let at = keep_inside(surface.place, surface.size, output.area);
        if at != surface.at {
            surface.layer.set_margin(at.y, 0, 0, at.x);
            surface.at = at;
            commit = true;
        }
        if on_top != surface.on_top {
            surface.layer.set_layer(layer_of(on_top));
            surface.on_top = on_top;
            commit = true;
        }
        if commit {
            let wl = surface.layer.wl_surface();
            wl.frame(&self.qh, wl.clone());
            surface.layer.commit();
            surface.waiting_since = Some(now);
            surface.seen.asked(now);
        }
        Ok(())
    }

    fn create(&mut self, id: i64, (on_top, private): (bool, bool), card: &Card, output: &Output) {
        let scene = card.compose(&self.look);
        let size = logical(scene.size, self.look.scale);
        let store = self.desk.store();
        let place = store.place(id, &output.name).ok().flatten();
        let place = place.unwrap_or_else(|| {
            let shown = self.surfaces.iter().map(|s| (s.place, s.size));
            let taken: Vec<(Place, Size)> = shown.chain(self.places_kept(output)).collect();
            let place = find_room(size, &taken, output.area);
            if let Err(err) = store.set_place(id, &output.name, place) {
                tracing::warn!(error = %err, "could not remember a widget's place");
            }
            place
        });
        let at = keep_inside(place, size, output.area);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            self.compositor.create_surface(&self.qh),
            layer_of(on_top),
            Some(if private {
                PRIVATE_WIDGET_NAMESPACE
            } else {
                WIDGET_NAMESPACE
            }),
            Some(&output.handle),
        );
        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_size(size.0, size.1);
        layer.set_margin(at.y, 0, 0, at.x);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        self.surfaces.push(Surface {
            id,
            private,
            layer,
            configured: false,
            pool: None,
            shown: None,
            picture: Picture::unpainted(scene),
            size,
            place,
            at,
            on_top,
            waiting_since: None,
            seen: Seen::default(),
        });
    }

    /// Where widgets will be again that are out of sight for now.
    fn places_kept(&self, output: &Output) -> Vec<(Place, Size)> {
        let desk = &self.desk;
        let waiting = desk
            .items()
            .iter()
            .filter(|i| i.widget.on_screen && !desk.is_shown(i));
        waiting
            .filter_map(|item| {
                let place = desk.store().place(item.widget.id, &output.name).ok()??;
                let scene = self.card(item)?.compose(&self.look);
                Some((place, logical(scene.size, self.look.scale)))
            })
            .collect()
    }

    fn surface_id(&self, surface: &wl_surface::WlSurface) -> Option<i64> {
        self.surfaces
            .iter()
            .find(|s| s.layer.wl_surface() == surface)
            .map(|s| s.id)
    }

    /// The pointer is over `surface` at `at`.
    pub(super) fn pointer_at(&mut self, surface: &wl_surface::WlSurface, at: (f64, f64)) {
        let Some(id) = self.surface_id(surface) else {
            return;
        };
        self.pointer.over = Some((id, at));
        if let Some(press) = &mut self.pointer.press
            && press.id == id
            && press.control.is_none()
        {
            let travel = (at.0 - press.at.0, at.1 - press.at.1);
            press.dragging |= travel.0.hypot(travel.1) > DRAG_THRESHOLD;
            if press.dragging
                && let Some(surface) = self.surfaces.iter_mut().find(|s| s.id == id)
                && let Some(output) = &self.output
            {
                let place = Place {
                    x: press.origin.x.saturating_add(whole(travel.0)),
                    y: press.origin.y.saturating_add(whole(travel.1)),
                };
                surface.place = keep_inside(place, surface.size, output.area);
            }
        }
    }

    /// The pointer left `surface`.
    pub(super) fn pointer_left(&mut self, surface: &wl_surface::WlSurface) {
        let id = self.surface_id(surface);
        if self.pointer.over.is_some_and(|(over, _)| Some(over) == id) {
            self.pointer.over = None;
            self.pointer.menu = None;
        }
    }

    fn control_under(&self, id: i64, at: (f64, f64)) -> Option<Control> {
        let surface = self.surfaces.iter().find(|s| s.id == id)?;
        surface
            .picture
            .scene()
            .control_at(self.to_buffer(at))
            .cloned()
    }

    /// The left button went down at `at`.
    pub(super) fn pressed(&mut self, surface: &wl_surface::WlSurface, at: (f64, f64)) {
        let Some(id) = self.surface_id(surface) else {
            return;
        };
        let origin = self.surfaces.iter().find(|s| s.id == id).map(|s| s.at);
        self.pointer.press = Some(Press {
            id,
            at,
            origin: origin.unwrap_or(Place { x: 0, y: 0 }),
            control: self.control_under(id, at),
            dragging: false,
        });
    }

    /// The left button came up at `at`: the end of a drag, or a click if it is still over what
    /// it went down on.
    pub(super) fn released(&mut self, at: (f64, f64)) {
        let Some(press) = self.pointer.press.take() else {
            return;
        };
        if press.dragging {
            if let (Some(surface), Some(output)) = (
                self.surfaces.iter().find(|s| s.id == press.id),
                &self.output,
            ) && let Err(err) =
                self.desk
                    .store()
                    .set_place(press.id, &output.name, surface.place)
            {
                tracing::warn!(error = %err, "could not remember a widget's place");
            }
            return;
        }
        if let Some(control) = press.control
            && self.control_under(press.id, at).as_ref() == Some(&control)
        {
            self.click(press.id, &control);
        }
    }

    /// The right button went down: the menu, wherever on the widget.
    pub(super) fn toggle_menu(&mut self, surface: &wl_surface::WlSurface) {
        if let Some(id) = self.surface_id(surface) {
            self.click(id, &Control::Menu);
        }
    }

    fn click(&mut self, id: i64, control: &Control) {
        let menu = self.pointer.menu.take().filter(|(of, _)| *of == id);
        let now = Instant::now();
        let act = match control {
            Control::Button { .. } | Control::Checkbox { .. } => {
                self.desk.press(id, control, now, Local::now());
                return;
            }
            Control::Menu => {
                self.pointer.menu = menu.is_none().then_some((id, Menu::Open));
                return;
            }
            Control::Keep => {
                let item = self.desk.items().iter().find(|i| i.widget.id == id);
                let Some(item) = item else { return };
                Act::Keep {
                    seen: self.desk.fingerprint(&item.widget.script),
                }
            }
            Control::ToolsOnly => {
                let item = self.desk.items().iter().find(|i| i.widget.id == id);
                let Some(item) = item else { return };
                Act::ToolsOnly {
                    seen: self.desk.fingerprint(&item.widget.script),
                }
            }
            Control::UndoAi => Act::UndoAi,
            Control::Float(on_top) => Act::Float(*on_top),
            Control::Close => Act::Close,
        };
        if let Err(why) = self.act(id, &act, now) {
            tracing::warn!(why, id, "a widget's menu did not work");
            self.pointer.refusal = Some((id, why, now + REFUSAL));
        }
    }
}

/// A widget's alert as a notification: whose it is, and its text, which must not pass for markup.
/// One that could not be shown in time says when it was due.
fn notice(title: &str, alert: &Alert, now: DateTime<Local>, twelve_hour: bool) -> (String, String) {
    let mut text = alert
        .text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    if now.timestamp() - alert.at > LATE.num_seconds() {
        text = format!("{text} (It was due at {}.)", due_time(alert, twelve_hour));
    }
    (format!("Widget \u{201c}{title}\u{201d}"), text)
}

/// When `alert` was due, on the user's clock.
fn due_time(alert: &Alert, twelve_hour: bool) -> String {
    let due = DateTime::from_timestamp(alert.at, 0).unwrap_or_default();
    let time = if twelve_hour { "%-I:%M %p" } else { "%H:%M" };
    due.with_timezone(&Local).format(time).to_string()
}

/// Attaches a freshly drawn buffer; the caller commits.
fn attach(surface: &mut Surface, places: &[Area], scale: u32, shm: &Shm) -> Result<(), String> {
    let (w, h) = surface.picture.scene().size;
    let int = |v: u32| i32::try_from(v).map_err(|e| e.to_string());
    let (wi, hi, scale) = (int(w)?, int(h)?, int(scale)?);
    if surface.pool.is_none() {
        let needed = usize::try_from(u64::from(w) * u64::from(h) * 4).map_err(|e| e.to_string())?;
        surface.pool = Some(SlotPool::new(needed, shm).map_err(|e| e.to_string())?);
    }
    let Some(pool) = &mut surface.pool else {
        return Ok(());
    };
    let (buffer, pixels) = pool
        .create_buffer(wi, hi, int(w * 4)?, wl_shm::Format::Argb8888)
        .map_err(|e| e.to_string())?;
    // The buffer may be a new one or hold an older picture, so it gets all of it.
    let painted = surface.picture.pixels();
    if let Some(pixels) = pixels.get_mut(..painted.len()) {
        pixels.copy_from_slice(painted);
    }
    let wl = surface.layer.wl_surface();
    wl.set_buffer_scale(scale);
    for place in places {
        wl.damage_buffer(int(place.x)?, int(place.y)?, int(place.w)?, int(place.h)?);
    }
    buffer.attach_to(wl).map_err(|e| e.to_string())?;
    surface.layer.set_size(surface.size.0, surface.size.1);
    Ok(())
}

const fn layer_of(on_top: bool) -> Layer {
    if on_top { Layer::Top } else { Layer::Bottom }
}

fn logical((w, h): Size, scale: u32) -> Size {
    let scale = scale.max(1);
    (w / scale, h / scale)
}

const fn whole(v: f64) -> i32 {
    // Pointer travel is bounded by the output's size.
    #[allow(clippy::cast_possible_truncation)]
    let whole = v.round() as i32;
    whole
}

/// An output's logical size: what it says, or its mode divided by its scale.
fn logical_size(info: &OutputInfo) -> Option<Size> {
    let (w, h) = info.logical_size.or_else(|| {
        let mode = info.modes.iter().find(|m| m.current)?;
        let scale = info.scale_factor.max(1);
        Some((mode.dimensions.0 / scale, mode.dimensions.1 / scale))
    })?;
    Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))
}

/// The lock that makes a display's widget process the only one. Held means it is running.
#[must_use]
pub fn lock_path(runtime_dir: &Path, wayland_display: &str) -> PathBuf {
    let name = Path::new(wayland_display)
        .file_name()
        .map_or_else(|| "wayland-0".into(), std::ffi::OsStr::to_string_lossy);
    runtime_dir.join(format!("{name}.widgets.lock"))
}

/// Where the widgets that the user has hidden are remembered. The runtime directory lives as
/// long as the login, so a reload keeps them hidden and a new login does not.
#[must_use]
pub fn hidden_path(runtime_dir: &Path, wayland_display: &str) -> PathBuf {
    lock_path(runtime_dir, wayland_display).with_extension("hidden")
}

/// The widgets remembered in the file at `path`.
#[must_use]
pub fn hidden_in(path: &Path) -> BTreeSet<i64> {
    let text = std::fs::read(path).unwrap_or_default();
    serde_json::from_slice(&text).unwrap_or_default()
}

fn remember(path: &Path, hidden: &BTreeSet<i64>) -> std::io::Result<()> {
    if hidden.is_empty() {
        return std::fs::remove_file(path);
    }
    let new = path.with_extension("hidden-new");
    std::fs::write(&new, serde_json::to_vec(hidden)?)?;
    std::fs::rename(&new, path)
}

fn open_lock(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)
}

/// Whether a widget process holds the lock at `path`.
#[must_use]
pub fn is_running(path: &Path) -> bool {
    path.exists()
        && open_lock(path)
            .is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
}

/// `trellis-shell --widgets`: shows the widgets until the compositor goes away. A second start
/// for the same display ends at once.
///
/// # Errors
/// [`WidgetsError`] when it cannot start or loses the compositor.
pub fn run_widgets(
    supervisor_socket: PathBuf,
    wayland_socket: Option<&Path>,
) -> Result<(), WidgetsError> {
    let display = wayland_socket.map_or_else(
        || std::env::var("WAYLAND_DISPLAY").unwrap_or_default(),
        |path| path.to_string_lossy().into_owned(),
    );
    let runtime_dir = trellis_proto::runtime_paths::runtime_base_dir()?;
    trellis_proto::runtime_paths::verify_private_dir(&runtime_dir)?;
    let lock = open_lock(&lock_path(&runtime_dir, &display))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            tracing::info!("the widgets of this display are already running");
            return Ok(());
        }
        Err(TryLockError::Error(err)) => return Err(err.into()),
    }
    let (Some(db), Some(folder)) = (
        WidgetStore::default_db_path(),
        WidgetStore::default_folder(),
    ) else {
        return Err(WidgetsError::NoHome);
    };
    let mut desk = Desk::new(WidgetStore::open(&db, &folder)?, Sampler::default());
    desk.remember_deleted();
    let hidden_file = hidden_path(&runtime_dir, &display);
    desk.hide_again(hidden_in(&hidden_file));

    let mut event_loop: EventLoop<'static, App> =
        EventLoop::try_new().map_err(|e| WidgetsError::Loop(e.to_string()))?;
    let (sender, incoming) = channel::channel();
    let _watcher = watch(&db, &folder, sender.clone());
    if let Err(err) = gallery::listen(&socket_path(&runtime_dir, &display), sender.clone()) {
        tracing::warn!(error = %err, "the drawer will not find the widgets");
    }
    let shared = Arc::new(Mutex::new(LiveShellState::default()));
    let mut app = connect(
        wayland_socket,
        &event_loop,
        desk,
        hidden_file,
        (Arc::clone(&shared), sender.clone()),
    )?;
    event_loop
        .handle()
        .insert_source(incoming, |event, &mut (), app| {
            if let channel::Event::Msg(message) = event {
                app.on_incoming(&message);
            }
        })
        .map_err(|e| WidgetsError::Loop(e.to_string()))?;
    watch_clock(&event_loop.handle())?;
    spawn_ipc_thread(supervisor_socket, shared, move || {
        let _ = sender.send(Incoming::State);
    });
    let record = Record::new(pieces_file("widgets"));
    app.desk.set_record(record);
    let mut watchdog = Watchdog::from_env();
    loop {
        let started = Instant::now();
        app.step();
        let now = Instant::now();
        let record = app.desk.record();
        record.note("one round of everything", now - started, MAX_TURN);
        record.tend(now);
        let sign = watchdog.alive(now);
        let sign = sign.map(|at| at.saturating_duration_since(now));
        let wait = app.wait().into_iter().chain(sign).min();
        event_loop
            .dispatch(wait, &mut app)
            .map_err(|e| WidgetsError::Loop(e.to_string()))?;
    }
}

/// Has the widgets that run by the clock run at once when it is set or the machine has slept:
/// the loop's own timers stand still during sleep.
fn watch_clock(handle: &LoopHandle<'static, App>) -> Result<(), WidgetsError> {
    let failed = |why: String| WidgetsError::Loop(why);
    let mut timer = ClockTimer::new().map_err(|e| failed(e.to_string()))?;
    set_far(&mut timer);
    let ready = timer.as_fd().try_clone_to_owned();
    let ready = ready.map_err(|e| failed(e.to_string()))?;
    handle
        .insert_source(
            Generic::new(ready, Interest::READ, Mode::Level),
            move |_, _, app| {
                set_far(&mut timer);
                app.desk.clock_jumped(Instant::now());
                Ok(PostAction::Continue)
            },
        )
        .map(|_| ())
        .map_err(|e| failed(e.to_string()))
}

/// Sets `timer` for a time that hardly comes: only the clock's jumps matter.
fn set_far(timer: &mut ClockTimer) {
    const DAY: i64 = 86_400;
    for _ in 0..3 {
        if timer.set(Utc::now().timestamp().saturating_add(DAY)) {
            return;
        }
    }
}

/// Watches the folder of kept widgets and the archive. Without a working watcher the widgets
/// still follow every [`MAX_SYNC_GAP`].
fn watch(db: &Path, folder: &Path, sender: Sender<Incoming>) -> Option<notify::RecommendedWatcher> {
    if let Err(err) = std::fs::create_dir_all(folder) {
        tracing::warn!(error = %err, "could not create the widget folder");
    }
    let created = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        // Reading the files is an event too, and must not cause another look.
        if !event.is_ok_and(|e| e.kind.is_access()) {
            let _ = sender.send(Incoming::Files);
        }
    });
    let result = created.and_then(|mut watcher| {
        for dir in [Some(folder), db.parent()].into_iter().flatten() {
            watcher.watch(dir, notify::RecursiveMode::NonRecursive)?;
        }
        Ok(watcher)
    });
    result
        .inspect_err(|err| tracing::warn!(error = %err, "widget changes will show up late"))
        .ok()
}

/// Connects and binds what the widgets need, waiting for a compositor that is still starting.
fn connect(
    wayland_socket: Option<&Path>,
    event_loop: &EventLoop<'static, App>,
    desk: Desk,
    hidden_file: PathBuf,
    (shared, sender): (Arc<Mutex<LiveShellState>>, Sender<Incoming>),
) -> Result<App, WidgetsError> {
    let desk_hidden = desk.away().clone();
    let mut attempts = 0;
    let conn = loop {
        match crate::wayland_connect::connect(wayland_socket) {
            Ok(conn) => break conn,
            Err(_) if attempts < 50 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(150));
            }
            Err(why) => return Err(WidgetsError::Connect(why)),
        }
    };
    let (globals, mut queue) =
        registry_queue_init::<App>(&conn).map_err(|e| WidgetsError::Connect(e.to_string()))?;
    let qh = queue.handle();
    let missing = |e: &dyn std::fmt::Display| WidgetsError::MissingGlobal(e.to_string());
    let colors = LiveTheme::new(trellis_proto::config::ThemeConfig::default());
    let mut app = App {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        shm: Shm::bind(&globals, &qh).map_err(|e| missing(&e))?,
        pointer_device: None,
        compositor: CompositorState::bind(&globals, &qh).map_err(|e| missing(&e))?,
        layer_shell: LayerShell::bind(&globals, &qh).map_err(|e| missing(&e))?,
        qh,
        shared,
        desk,
        surfaces: Vec::new(),
        pointer: PointerState::default(),
        look: Look {
            text: Arc::new(TextRenderer::pixel_fallback()),
            theme: *colors.colors(),
            scale: 1,
        },
        colors,
        look_version: 0,
        font_family: String::new(),
        output: None,
        supervisor_seen: None,
        sync_at: None,
        previews: Previews::default(),
        opened: Opened::default(),
        aside: Aside::default(),
        hidden: desk_hidden,
        hidden_file,
        sender,
        notifier: std::env::var(NOTIFY_COMMAND_ENV).unwrap_or_else(|_| "notify-send".to_owned()),
    };
    // Outputs and the seat first, so the first frame has the right size and scale.
    for _ in 0..2 {
        queue
            .roundtrip(&mut app)
            .map_err(|e| WidgetsError::Connect(e.to_string()))?;
    }
    app.choose_output();
    WaylandSource::new(conn, queue)
        .insert(event_loop.handle())
        .map_err(|e| WidgetsError::Loop(e.to_string()))?;
    Ok(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_alert_names_its_widget_and_is_plain_text() {
        let now = Local::now();
        let alert = |ago| Alert {
            at: now.timestamp() - ago,
            text: "<b>Tea</b> & cake".to_owned(),
        };
        let (title, text) = notice("Timer", &alert(1), now, false);
        assert_eq!(title, "Widget \u{201c}Timer\u{201d}");
        assert_eq!(text, "&lt;b&gt;Tea&lt;/b&gt; &amp; cake");
        assert!(
            notice("Timer", &alert(600), now, false)
                .1
                .contains("due at")
        );
    }
}
