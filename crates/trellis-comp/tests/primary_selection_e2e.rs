//! The primary selection (select text, paste with the middle button) between Wayland clients.
//!
//! What must hold: the client with the keyboard is offered what another one selected and gets
//! its data; one without the keyboard is offered nothing; while the session is locked neither
//! is anyone but the lock screen; and selecting text does not lift the clipboard mask that
//! Privacy Blackout leaves. X11 is covered in `xwayland_e2e.rs`.

use std::io::{Read as _, Write as _};
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;
use wayland_client::protocol::{wl_compositor, wl_keyboard, wl_registry, wl_seat, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, event_created_child};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_v1,
};
use wayland_protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_manager_v1 as manager, zwp_primary_selection_device_v1 as device,
    zwp_primary_selection_offer_v1 as offer, zwp_primary_selection_source_v1 as source,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TEXT: &str = "text/plain;charset=utf-8";
const KEY_A: u32 = 30;

fn check(cond: bool, what: &str) -> TestResult {
    if cond { Ok(()) } else { Err(what.into()) }
}

/// A program that can select text and paste.
#[derive(Default)]
struct App {
    compositor: Option<wl_compositor::WlCompositor>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    manager: Option<manager::ZwpPrimarySelectionDeviceManagerV1>,
    locks: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    /// The serial of the last key press it got.
    key: Option<u32>,
    /// What it can paste now.
    offered: Option<offer::ZwpPrimarySelectionOfferV1>,
    /// What it selected.
    text: String,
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
            "zwp_primary_selection_device_manager_v1" => {
                app.manager = Some(registry.bind(name, 1, qh, ()));
            }
            "ext_session_lock_manager_v1" => app.locks = Some(registry.bind(name, 1, qh, ())),
            _ => {}
        }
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

impl Dispatch<device::ZwpPrimarySelectionDeviceV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &device::ZwpPrimarySelectionDeviceV1,
        event: device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let device::Event::Selection { id } = event {
            app.offered = id;
        }
    }

    event_created_child!(App, device::ZwpPrimarySelectionDeviceV1, [
        device::EVT_DATA_OFFER_OPCODE => (offer::ZwpPrimarySelectionOfferV1, ()),
    ]);
}

impl Dispatch<source::ZwpPrimarySelectionSourceV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &source::ZwpPrimarySelectionSourceV1,
        event: source::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let source::Event::Send { fd, .. } = event {
            let _ = std::fs::File::from(fd).write_all(app.text.as_bytes());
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
    xdg_toplevel::XdgToplevel,
    manager::ZwpPrimarySelectionDeviceManagerV1,
    offer::ZwpPrimarySelectionOfferV1,
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_v1::ExtSessionLockV1,
);

struct Desktop {
    server: HeadlessWaylandServer,
    dir: PathBuf,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Running {
    app: App,
    connection: Connection,
    queue: EventQueue<App>,
    device: Option<device::ZwpPrimarySelectionDeviceV1>,
}

impl Desktop {
    fn start(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir =
            std::env::temp_dir().join(format!("trellis-wl-{name}-{}-{nanos}", std::process::id()));
        let config = TrellisConfig::default();
        let server = HeadlessWaylandServer::bind_in_dir(&dir, "wayland-prim", config, 1280, 720)?;
        Ok(Self { server, dir })
    }

    /// Lets the server and `who` talk until both have nothing left to say.
    fn settle(&mut self, who: &mut Running) -> TestResult {
        for _ in 0..4 {
            who.connection.flush()?;
            self.server.pump_once()?;
            if let Some(guard) = who.queue.prepare_read() {
                // Everything the server had to say is in the socket already.
                let _ = guard.read_without_dispatch();
            }
            who.queue.dispatch_pending(&mut who.app)?;
        }
        Ok(())
    }

    /// Starts a program with a window, which gets the keyboard.
    fn open(&mut self) -> Result<Running, Box<dyn std::error::Error>> {
        let connection = Connection::from_socket(UnixStream::connect(self.server.socket_path())?)?;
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
        let app = &run.app;
        let (seat, manager) = (app.seat.as_ref(), app.manager.as_ref());
        let device =
            manager
                .ok_or("no primary selection")?
                .get_device(seat.ok_or("no seat")?, &qh, ());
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

    /// Selects `text` in the program that has the keyboard, for a key it just got.
    fn select(&mut self, run: &mut Running, text: &str) -> TestResult {
        self.server.inject_evdev_key(KEY_A, true)?;
        self.server.inject_evdev_key(KEY_A, false)?;
        self.settle(run)?;
        let serial = run.app.key.ok_or("no key arrived")?;
        text.clone_into(&mut run.app.text);
        let qh = run.queue.handle();
        let manager = run.app.manager.as_ref().ok_or("no manager")?;
        let source = manager.create_source(&qh, ());
        source.offer(TEXT.to_owned());
        let device = run.device.as_ref().ok_or("no device")?;
        device.set_selection(Some(&source), serial);
        self.settle(run)
    }

    fn key(&mut self, mods: KeyModifiers, key: KeySymbol) -> TestResult {
        self.server.simulate_key(mods, key)?;
        Ok(())
    }
}

#[test]
fn what_one_selects_the_next_pastes_once_it_has_the_keyboard() -> TestResult {
    let mut desktop = Desktop::start("primary")?;
    let mut reader = desktop.open()?;
    let mut writer = desktop.open()?;
    desktop.select(&mut writer, "seven of nine")?;
    desktop.settle(&mut reader)?;
    check(reader.app.offered.is_none(), "offered without the keyboard")?;
    check(writer.app.offered.is_some(), "its own selection is missing")?;

    desktop.key(KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
    desktop.settle(&mut reader)?;
    let offered = reader.app.offered.clone().ok_or("nothing to paste")?;
    let (mut from, to) = UnixStream::pair()?;
    from.set_nonblocking(true)?;
    offered.receive(TEXT.to_owned(), to.as_fd());
    desktop.settle(&mut reader)?;
    drop(to);
    let mut pasted = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        desktop.settle(&mut writer)?;
        match from.read_to_end(&mut pasted) {
            Ok(_) => break,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(err) => return Err(err.into()),
        }
        check(Instant::now() < deadline, "the paste never ended")?;
    }
    check(pasted == b"seven of nine", "something else was pasted")
}

#[test]
fn a_locked_session_offers_nobody_the_selection() -> TestResult {
    let mut desktop = Desktop::start("primary-lock")?;
    let mut writer = desktop.open()?;
    let mut locker = desktop.open()?;
    desktop.key(KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
    desktop.settle(&mut writer)?;
    desktop.select(&mut writer, "secret")?;
    let qh = locker.queue.handle();
    let lock = locker.app.locks.as_ref().ok_or("no lock")?.lock(&qh, ());
    desktop.settle(&mut locker)?;
    check(desktop.server.state().is_session_locked(), "not locked")?;
    // Nobody has the keyboard now, so neither gets what is selected from here on.
    writer.app.offered = None;
    writer.app.text = "changed".to_owned();
    let manager = writer.app.manager.as_ref().ok_or("no manager")?;
    let source = manager.create_source(&writer.queue.handle(), ());
    source.offer(TEXT.to_owned());
    let serial = writer.app.key.ok_or("no key")?;
    let device = writer.device.as_ref().ok_or("no device")?;
    device.set_selection(Some(&source), serial);
    desktop.settle(&mut writer)?;
    desktop.settle(&mut locker)?;
    check(writer.app.offered.is_none(), "the desktop is offered it")?;
    check(
        locker.app.offered.is_none(),
        "another program is offered it",
    )?;
    lock.unlock_and_destroy();
    desktop.settle(&mut locker)?;
    check(!desktop.server.state().is_session_locked(), "still locked")?;
    desktop.settle(&mut writer)?;
    check(writer.app.offered.is_some(), "it did not come back")
}

#[test]
fn selecting_text_does_not_lift_the_clipboard_mask() -> TestResult {
    let mut desktop = Desktop::start("primary-mask")?;
    let mut writer = desktop.open()?;
    for _ in 0..2 {
        desktop.key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    }
    let masked = |desktop: &Desktop| {
        let privacy = desktop.server.state().core.privacy_gate().state();
        !privacy.active && privacy.clipboard_masked
    };
    check(masked(&desktop), "blackout left no mask")?;
    desktop.select(&mut writer, "only selected")?;
    check(writer.app.offered.is_some(), "nothing was selected")?;
    check(masked(&desktop), "selecting text lifted the mask")
}
