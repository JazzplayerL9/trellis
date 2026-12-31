//! A headless desktop with a clipboard keeper and programs that copy and paste, for the tests
//! of the keeper here and in `trellis-clip`.

#![allow(dead_code)] // Each test program uses a part of it.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_clip::channel::Channel;
use trellis_comp::HeadlessWaylandServer;
use trellis_comp::clipboard_process::keeper_channel;
use trellis_proto::TrellisConfig;
use wayland_client::protocol::{
    wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
    wl_keyboard, wl_registry, wl_seat, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, event_created_child};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

pub mod lock;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

pub const TEXT: &str = "text/plain;charset=utf-8";
pub const HTML: &str = "text/html";
pub const HINT: &str = "x-kde-passwordManagerHint";
pub const KEY_A: u32 = 30;
pub const DISPLAY: &str = "wl-c";

pub fn check(cond: bool, what: &str) -> TestResult {
    if cond { Ok(()) } else { Err(what.into()) }
}

/// A program that can copy in several types and paste.
#[derive(Default)]
pub struct App {
    pub compositor: Option<wl_compositor::WlCompositor>,
    pub wm_base: Option<xdg_wm_base::XdgWmBase>,
    pub seat: Option<wl_seat::WlSeat>,
    pub keyboard: Option<wl_keyboard::WlKeyboard>,
    pub manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    /// Every global it was shown.
    pub globals: Vec<String>,
    /// The serial of the last key press it got.
    pub key: Option<u32>,
    /// Offers announced, with their types.
    pub announced: Vec<(wl_data_offer::WlDataOffer, Vec<String>)>,
    /// What it can paste now, with its types.
    pub offered: Option<(wl_data_offer::WlDataOffer, Vec<String>)>,
    /// What it copied: type and content.
    pub copied: BTreeMap<String, Vec<u8>>,
    /// The types it was asked to deliver, in order.
    pub asked: Vec<String>,
    /// Every size its window was told.
    pub told: Vec<(i32, i32)>,
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        app: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            app.told.push((width, height));
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        app: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name, interface, ..
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_compositor" => app.compositor = Some(registry.bind(name, 4, qh, ())),
            "xdg_wm_base" => app.wm_base = Some(registry.bind(name, 2, qh, ())),
            "wl_seat" => {
                let seat: wl_seat::WlSeat = registry.bind(name, 5, qh, ());
                app.keyboard = Some(seat.get_keyboard(qh, ()));
                app.seat = Some(seat);
            }
            "wl_data_device_manager" => app.manager = Some(registry.bind(name, 3, qh, ())),
            _ => {}
        }
        app.globals.push(interface);
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key { serial, .. } = event {
            app.key = Some(serial);
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => app.announced.push((id, Vec::new())),
            wl_data_device::Event::Selection { id } => {
                app.offered = id.and_then(|id| {
                    let at = app.announced.iter().position(|(offer, _)| offer == &id)?;
                    Some(app.announced.swap_remove(at))
                });
            }
            _ => {}
        }
    }

    event_created_child!(App, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for App {
    fn event(
        app: &mut Self,
        offer: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event
            && let Some((_, types)) = app.announced.iter_mut().find(|(o, _)| o == offer)
        {
            types.push(mime_type);
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_source::Event::Send { mime_type, fd } = event {
            if let Some(content) = app.copied.get(&mime_type) {
                let _ = std::fs::File::from(fd).write_all(content);
            }
            app.asked.push(mime_type);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        _: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}

macro_rules! ignore_events {
    ($($ty:ty),* $(,)?) => {$(
        impl Dispatch<$ty, ()> for App {
            fn event(_: &mut Self, _: &$ty, _: <$ty as wayland_client::Proxy>::Event, (): &(),
                     _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(
    wl_compositor::WlCompositor,
    wl_seat::WlSeat,
    wl_surface::WlSurface,
    xdg_wm_base::XdgWmBase,
    wl_data_device_manager::WlDataDeviceManager,
);

/// The keeper, running as it does in a session, in a thread of this test.
pub struct Keeper {
    pub stop: Arc<AtomicBool>,
    pub thread: Option<JoinHandle<()>>,
}

impl Keeper {
    pub fn start(end: OwnedFd) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let _ = trellis_clip::run_handed_over(&Channel::new(end), &flag);
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct Desktop {
    pub server: HeadlessWaylandServer,
    pub dir: PathBuf,
    /// Both ends of the keeper's channel, as `trellis-comp --session` holds them.
    pub channel: Channels,
    pub config: TrellisConfig,
}

pub struct Channels {
    pub compositors: OwnedFd,
    pub keepers: OwnedFd,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub struct Running {
    pub app: App,
    pub connection: Connection,
    pub queue: EventQueue<App>,
    pub device: Option<wl_data_device::WlDataDevice>,
}

impl Desktop {
    pub fn start(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        Self::start_with(name, "")
    }

    /// As [`Self::start`], with these settings.
    pub fn start_with(name: &str, config: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let config = TrellisConfig::parse_and_validate(config)?;
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir =
            std::env::temp_dir().join(format!("trellis-wl-{name}-{}-{nanos}", std::process::id()));
        let (compositors, keepers) = keeper_channel()?;
        Self::start_as(
            dir,
            Channels {
                compositors,
                keepers,
            },
            config,
        )
    }

    /// Ends the compositor and starts a new one after `pause`, as a live reload does: the
    /// session's process keeps the channel, and the keeper lives.
    pub fn reload(self, pause: Duration) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = self.dir.clone();
        let channel = Channels {
            compositors: self.channel.compositors.try_clone()?,
            keepers: self.channel.keepers.try_clone()?,
        };
        let config = self.config.clone();
        drop(self);
        std::thread::sleep(pause);
        let mut desktop = Self::start_as(dir, channel, config)?;
        desktop.wait_for_keeper()?;
        Ok(desktop)
    }

    pub fn start_in(dir: PathBuf, channel: Channels) -> Result<Self, Box<dyn std::error::Error>> {
        Self::start_as(dir, channel, TrellisConfig::default())
    }

    fn start_as(
        dir: PathBuf,
        channel: Channels,
        config: TrellisConfig,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut server =
            HeadlessWaylandServer::bind_in_dir(&dir, DISPLAY, config.clone(), 1280, 720)?;
        server.enable_clipboard_keeper(channel.compositors.try_clone()?);
        Ok(Self {
            server,
            dir,
            channel,
            config,
        })
    }

    /// Lets the server and `who` talk until both have nothing left to say.
    pub fn settle(&mut self, who: &mut Running) -> TestResult {
        for _ in 0..4 {
            who.connection.flush()?;
            self.server.pump_once()?;
            if let Some(guard) = who.queue.prepare_read() {
                let _ = guard.read_without_dispatch();
            }
            who.queue.dispatch_pending(&mut who.app)?;
        }
        Ok(())
    }

    /// Lets everybody, the keeper in its thread too, work until `done` or for `at_most`.
    pub fn work(
        &mut self,
        who: &mut Running,
        at_most: Duration,
        done: impl Fn(&Self, &Running) -> bool,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let deadline = Instant::now() + at_most;
        loop {
            self.settle(who)?;
            if done(self, who) {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Lets the server and the keeper work with no program open.
    pub fn idle(&mut self, at_most: Duration, done: impl Fn(&Self) -> bool) -> TestResult {
        let deadline = Instant::now() + at_most;
        while !done(self) && Instant::now() < deadline {
            self.server.pump_once()?;
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    pub fn keeper(&mut self) -> Result<Keeper, Box<dyn std::error::Error>> {
        let keeper = Keeper::start(self.channel.keepers.try_clone()?);
        self.wait_for_keeper()?;
        Ok(keeper)
    }

    /// Waits until a keeper is at work.
    pub fn wait_for_keeper(&mut self) -> TestResult {
        self.idle(Duration::from_secs(10), |desktop| {
            desktop.server.clipboard_keeper_connected()
        })?;
        check(self.server.clipboard_keeper_connected(), "no keeper came")?;
        // Its device is made a moment after it connected.
        self.idle(Duration::from_millis(200), |_| false)
    }

    /// Connects to `socket` and lists the globals, without a window.
    pub fn connect(&mut self, socket: &Path) -> Result<Running, Box<dyn std::error::Error>> {
        let connection = Connection::from_socket(UnixStream::connect(socket)?)?;
        let queue = connection.new_event_queue();
        let qh = queue.handle();
        let _registry = connection.display().get_registry(&qh, ());
        let mut run = Running {
            app: App::default(),
            connection,
            queue,
            device: None,
        };
        self.settle(&mut run)?;
        Ok(run)
    }

    /// Starts a program with a window, which gets the keyboard.
    pub fn open(&mut self) -> Result<Running, Box<dyn std::error::Error>> {
        let socket = self.server.socket_path().to_owned();
        let mut run = self.connect(&socket)?;
        let qh = run.queue.handle();
        let app = &run.app;
        let (seat, manager) = (app.seat.as_ref(), app.manager.as_ref());
        let device = manager.ok_or("no data device manager")?.get_data_device(
            seat.ok_or("no seat")?,
            &qh,
            (),
        );
        let surface = app
            .compositor
            .as_ref()
            .ok_or("no compositor")?
            .create_surface(&qh, ());
        let base = app.wm_base.as_ref().ok_or("no xdg_wm_base")?;
        let xdg = base.get_xdg_surface(&surface, &qh, ());
        let _toplevel = xdg.get_toplevel(&qh, ());
        surface.commit();
        run.device = Some(device);
        self.settle(&mut run)?;
        Ok(run)
    }

    /// Copies in the program that has the keyboard, for a key it just got: each type with
    /// its content.
    pub fn copy<C: AsRef<[u8]>>(&mut self, run: &mut Running, what: &[(&str, C)]) -> TestResult {
        self.server.inject_evdev_key(KEY_A, true)?;
        self.server.inject_evdev_key(KEY_A, false)?;
        self.settle(run)?;
        let serial = run.app.key.ok_or("no key arrived")?;
        run.app.asked.clear();
        run.app.copied = what
            .iter()
            .map(|(ty, content)| ((*ty).to_owned(), content.as_ref().to_vec()))
            .collect();
        let qh = run.queue.handle();
        let manager = run.app.manager.as_ref().ok_or("no manager")?;
        let source = manager.create_data_source(&qh, ());
        for (ty, _) in what {
            source.offer((*ty).to_owned());
        }
        let device = run.device.as_ref().ok_or("no device")?;
        device.set_selection(Some(&source), serial);
        self.settle(run)
    }

    /// Empties the clipboard on purpose, as `wl-copy --clear` does.
    pub fn clear(&mut self, run: &mut Running) -> TestResult {
        self.server.inject_evdev_key(KEY_A, true)?;
        self.server.inject_evdev_key(KEY_A, false)?;
        self.settle(run)?;
        let serial = run.app.key.ok_or("no key arrived")?;
        let device = run.device.as_ref().ok_or("no device")?;
        device.set_selection(None, serial);
        self.settle(run)
    }

    /// Whether `run` is offered something to paste within half a second.
    pub fn is_offered(&mut self, run: &mut Running) -> Result<bool, Box<dyn std::error::Error>> {
        self.work(run, Duration::from_millis(500), |_, run| {
            run.app.offered.is_some()
        })
    }

    /// Copies and waits until the keeper asked for `types` types.
    pub fn copy_and_wait<C: AsRef<[u8]>>(
        &mut self,
        run: &mut Running,
        what: &[(&str, C)],
        types: usize,
    ) -> TestResult {
        self.copy(run, what)?;
        let _ = self.work(run, Duration::from_secs(10), |_, run| {
            run.app.asked.len() >= types
        })?;
        // And a moment for anything it should not ask for.
        let _ = self.work(run, Duration::from_millis(300), |_, _| false)?;
        Ok(())
    }

    /// Opens a program and waits until it is offered something to paste.
    pub fn open_and_wait_for_offer(&mut self) -> Result<Running, Box<dyn std::error::Error>> {
        let mut run = self.open()?;
        let _ = self.work(&mut run, Duration::from_secs(10), |_, run| {
            run.app.offered.is_some()
        })?;
        Ok(run)
    }

    /// Pastes the type `ty` in `run`.
    pub fn paste(
        &mut self,
        run: &mut Running,
        ty: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let offer = run
            .app
            .offered
            .as_ref()
            .ok_or("nothing to paste")?
            .0
            .clone();
        let (mut from, to) = UnixStream::pair()?;
        from.set_nonblocking(true)?;
        offer.receive(ty.to_owned(), to.as_fd());
        self.settle(run)?;
        drop(to);
        let mut pasted = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.settle(run)?;
            match from.read_to_end(&mut pasted) {
                Ok(_) => break,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(err.into()),
            }
            if Instant::now() >= deadline {
                return Err("the paste never ended".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(String::from_utf8(pasted)?)
    }

    pub const fn masked(&self) -> bool {
        let privacy = self.server.state().core.privacy_gate().state();
        !privacy.active && privacy.clipboard_masked
    }
}

pub fn types_of(run: &Running) -> Vec<String> {
    run.app
        .offered
        .as_ref()
        .map(|(_, types)| types.clone())
        .unwrap_or_default()
}
