//! The clipboard keeper (`trellis-clip`) against the real compositor, with real clients.
//!
//! What must hold: what a program copied can still be pasted after that program closed, in
//! every usual text type and with its other kept types; a copy with the password hint is
//! never read beyond the hint and never offered again; the keeper's offer does not lift the
//! mask that Privacy Blackout leaves; nobody but the one keeper sees the data-control global;
//! and the keeper carries what it kept over a restart of the compositor. X11 programs are in
//! `clipboard_keeper_x11_e2e.rs`.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use trellis_comp::{HeadlessWaylandServer, KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;
use wayland_client::protocol::{
    wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
    wl_keyboard, wl_registry, wl_seat, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, event_created_child};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TEXT: &str = "text/plain;charset=utf-8";
const HTML: &str = "text/html";
const HINT: &str = "x-kde-passwordManagerHint";
const KEY_A: u32 = 30;
const DISPLAY: &str = "wl-c";

fn check(cond: bool, what: &str) -> TestResult {
    if cond { Ok(()) } else { Err(what.into()) }
}

/// A program that can copy in several types and paste.
#[derive(Default)]
struct App {
    compositor: Option<wl_compositor::WlCompositor>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    /// Every global it was shown.
    globals: Vec<String>,
    /// The serial of the last key press it got.
    key: Option<u32>,
    /// Offers announced, with their types.
    announced: Vec<(wl_data_offer::WlDataOffer, Vec<String>)>,
    /// What it can paste now, with its types.
    offered: Option<(wl_data_offer::WlDataOffer, Vec<String>)>,
    /// What it copied: type and content.
    copied: BTreeMap<String, String>,
    /// The types it was asked to deliver, in order.
    asked: Vec<String>,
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
                let _ = std::fs::File::from(fd).write_all(content.as_bytes());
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
    xdg_toplevel::XdgToplevel,
    wl_data_device_manager::WlDataDeviceManager,
);

/// The keeper, running as it does in a session, in a thread of this test.
struct Keeper {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Keeper {
    fn start(socket: &Path) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (flag, socket) = (Arc::clone(&stop), socket.to_owned());
        let thread = std::thread::spawn(move || trellis_clip::run(&socket, &flag));
        Self {
            stop,
            thread: Some(thread),
        }
    }

    fn stop(&mut self) {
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

struct Desktop {
    server: HeadlessWaylandServer,
    dir: PathBuf,
    clip_socket: PathBuf,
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
    device: Option<wl_data_device::WlDataDevice>,
}

impl Desktop {
    fn start(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir =
            std::env::temp_dir().join(format!("trellis-wl-{name}-{}-{nanos}", std::process::id()));
        Self::start_in(dir)
    }

    fn start_in(dir: PathBuf) -> Result<Self, Box<dyn std::error::Error>> {
        let config = TrellisConfig::default();
        let mut server = HeadlessWaylandServer::bind_in_dir(&dir, DISPLAY, config, 1280, 720)?;
        let clip_socket = server.enable_clipboard_socket()?;
        Ok(Self {
            server,
            dir,
            clip_socket,
        })
    }

    /// Lets the server and `who` talk until both have nothing left to say.
    fn settle(&mut self, who: &mut Running) -> TestResult {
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
    fn work(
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
    fn idle(&mut self, at_most: Duration, done: impl Fn(&Self) -> bool) -> TestResult {
        let deadline = Instant::now() + at_most;
        while !done(self) && Instant::now() < deadline {
            self.server.pump_once()?;
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    fn keeper(&mut self) -> Result<Keeper, Box<dyn std::error::Error>> {
        let keeper = Keeper::start(&self.clip_socket);
        self.idle(Duration::from_secs(10), |desktop| {
            desktop.server.clipboard_keeper_connected()
        })?;
        check(self.server.clipboard_keeper_connected(), "no keeper came")?;
        // Its device is made a moment after it connected.
        self.idle(Duration::from_millis(200), |_| false)?;
        Ok(keeper)
    }

    /// Connects to `socket` and lists the globals, without a window.
    fn connect(&mut self, socket: &Path) -> Result<Running, Box<dyn std::error::Error>> {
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
    fn open(&mut self) -> Result<Running, Box<dyn std::error::Error>> {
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
    fn copy(&mut self, run: &mut Running, what: &[(&str, &str)]) -> TestResult {
        self.server.inject_evdev_key(KEY_A, true)?;
        self.server.inject_evdev_key(KEY_A, false)?;
        self.settle(run)?;
        let serial = run.app.key.ok_or("no key arrived")?;
        run.app.asked.clear();
        run.app.copied = what
            .iter()
            .map(|(ty, content)| ((*ty).to_owned(), (*content).to_owned()))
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

    /// Copies and waits until the keeper asked for `types` types.
    fn copy_and_wait(
        &mut self,
        run: &mut Running,
        what: &[(&str, &str)],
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
    fn open_and_wait_for_offer(&mut self) -> Result<Running, Box<dyn std::error::Error>> {
        let mut run = self.open()?;
        let _ = self.work(&mut run, Duration::from_secs(10), |_, run| {
            run.app.offered.is_some()
        })?;
        Ok(run)
    }

    /// Pastes the type `ty` in `run`.
    fn paste(&mut self, run: &mut Running, ty: &str) -> Result<String, Box<dyn std::error::Error>> {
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

    const fn masked(&self) -> bool {
        let privacy = self.server.state().core.privacy_gate().state();
        !privacy.active && privacy.clipboard_masked
    }
}

fn types_of(run: &Running) -> Vec<String> {
    run.app
        .offered
        .as_ref()
        .map(|(_, types)| types.clone())
        .unwrap_or_default()
}

#[test]
fn a_copy_stays_when_its_program_closes() -> TestResult {
    let mut desktop = Desktop::start("c1")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(
        &mut writer,
        &[
            ("application/x-office-thing", "not kept"),
            (HTML, "<b>git status</b>"),
            ("text/plain", "git status (plain)"),
            (TEXT, "git status"),
        ],
        2,
    )?;
    // One name for the text, and the HTML; not all that was offered.
    let mut asked = writer.app.asked.clone();
    asked.sort();
    check(asked == [HTML, TEXT], &format!("the keeper read {asked:?}"))?;

    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    let types = types_of(&reader);
    for ty in [TEXT, "text/plain", "UTF8_STRING", "STRING", HTML] {
        check(
            types.iter().any(|t| t == ty),
            &format!("{ty} is not offered: {types:?}"),
        )?;
    }
    check(
        !types.iter().any(|t| t == "application/x-office-thing"),
        "a type that was never read is offered",
    )?;
    check(
        desktop.paste(&mut reader, TEXT)? == "git status",
        "the text is not the copy",
    )?;
    check(
        desktop.paste(&mut reader, "STRING")? == "git status",
        "STRING is not the copy",
    )?;
    check(
        desktop.paste(&mut reader, HTML)? == "<b>git status</b>",
        "the HTML is not the copy",
    )?;

    // A new copy replaces it, and stays in its turn.
    desktop.copy_and_wait(&mut reader, &[(TEXT, "cargo test")], 1)?;
    drop(reader);
    let mut third = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut third, TEXT)? == "cargo test",
        "the second copy did not stay",
    )
}

#[test]
fn without_a_keeper_the_copy_is_gone_with_its_program() -> TestResult {
    let mut desktop = Desktop::start("c2")?;
    let mut writer = desktop.open()?;
    desktop.copy(&mut writer, &[(TEXT, "git status")])?;
    let _ = desktop.work(&mut writer, Duration::from_millis(300), |_, _| false)?;
    check(writer.app.asked.is_empty(), "somebody read the copy")?;
    drop(writer);
    let mut reader = desktop.open()?;
    let _ = desktop.work(&mut reader, Duration::from_millis(300), |_, _| false)?;
    check(
        reader.app.offered.is_none(),
        "something is offered without a keeper",
    )
}

#[test]
fn a_copy_with_the_password_hint_is_never_read_and_never_offered_again() -> TestResult {
    let mut desktop = Desktop::start("c3")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    // Something harmless first: it must not come back in place of the password.
    desktop.copy_and_wait(&mut writer, &[(TEXT, "harmless")], 1)?;
    check(writer.app.asked == [TEXT], "the first copy was not read")?;

    desktop.copy_and_wait(&mut writer, &[(TEXT, "hunter2"), (HINT, "secret")], 1)?;
    check(
        writer.app.asked == [HINT],
        &format!("more than the hint was read: {:?}", writer.app.asked),
    )?;
    drop(writer);
    let mut reader = desktop.open()?;
    let _ = desktop.work(&mut reader, Duration::from_millis(500), |_, _| false)?;
    check(
        reader.app.offered.is_none(),
        "something is offered after a password",
    )?;

    // A hint that says something else lets the copy be kept.
    desktop.copy_and_wait(
        &mut reader,
        &[(TEXT, "not a password"), (HINT, "public")],
        2,
    )?;
    check(
        reader.app.asked == [HINT, TEXT],
        "the hint was not read first",
    )?;
    drop(reader);
    let mut third = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut third, TEXT)? == "not a password",
        "it did not stay",
    )
}

#[test]
fn the_keepers_offer_does_not_lift_the_mask_of_privacy_blackout() -> TestResult {
    let mut desktop = Desktop::start("c4")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "before the blackout")], 1)?;
    for _ in 0..2 {
        desktop
            .server
            .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    }
    check(desktop.masked(), "blackout left no mask")?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(reader.app.offered.is_some(), "the keeper did not take over")?;
    check(desktop.masked(), "the keeper's offer lifted the mask")?;
    // A copy by the user does.
    desktop.copy(&mut reader, &[(TEXT, "after")])?;
    check(!desktop.masked(), "a real copy did not lift the mask")
}

#[test]
fn only_the_one_keeper_sees_clipboard_control() -> TestResult {
    const GLOBAL: &str = "ext_data_control_manager_v1";
    let mut desktop = Desktop::start("c5")?;
    let capture = desktop.server.enable_capture_socket()?;
    let sees = |run: &Running| run.app.globals.iter().any(|global| global == GLOBAL);

    let normal = desktop.server.socket_path().to_owned();
    let ordinary = desktop.connect(&normal)?;
    check(
        !ordinary.app.globals.is_empty(),
        "an ordinary program sees nothing at all",
    )?;
    check(
        !sees(&ordinary),
        "an ordinary program sees clipboard control",
    )?;
    let tool = desktop.connect(&capture)?;
    check(!sees(&tool), "a capture tool sees clipboard control")?;

    let mut keeper = desktop.keeper()?;
    // While the keeper lives, nobody else gets in through its socket.
    let clip = desktop.clip_socket.clone();
    let second = desktop.connect(&clip);
    check(
        second
            .as_ref()
            .map_or(true, |run| run.app.globals.is_empty()),
        "a second program on the keeper's socket was served",
    )?;
    check(
        desktop.server.clipboard_keeper_connected(),
        "the keeper was thrown out",
    )?;

    // Once it is gone, the next one is the keeper (which is why the socket is private).
    keeper.stop();
    desktop.idle(Duration::from_secs(10), |desktop| {
        !desktop.server.clipboard_keeper_connected()
    })?;
    check(
        !desktop.server.clipboard_keeper_connected(),
        "the keeper's end went unnoticed",
    )?;
    let next = desktop.connect(&clip)?;
    check(
        sees(&next),
        "the keeper's socket offers no clipboard control",
    )?;
    check(
        desktop.server.clipboard_keeper_connected(),
        "the next keeper does not count",
    )
}

#[test]
fn the_keeper_carries_the_copy_over_a_restart_of_the_compositor() -> TestResult {
    let mut desktop = Desktop::start("c6")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "survives")], 1)?;
    drop(writer);

    // The compositor goes and a new one binds the same sockets, after the keeper has tried in
    // vain a few times.
    let dir = desktop.dir.clone();
    drop(desktop);
    std::thread::sleep(Duration::from_millis(1300));
    let mut desktop = Desktop::start_in(dir)?;
    desktop.idle(Duration::from_secs(10), |desktop| {
        desktop.server.clipboard_keeper_connected()
    })?;
    check(
        desktop.server.clipboard_keeper_connected(),
        "the keeper did not come back",
    )?;
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut reader, TEXT)? == "survives",
        "the copy did not survive",
    )
}

#[test]
fn an_older_copy_does_not_come_back_after_a_password_and_a_restart() -> TestResult {
    let mut desktop = Desktop::start("c7")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "harmless")], 1)?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "hunter2"), (HINT, "secret")], 1)?;
    check(writer.app.asked == [HINT], "the password was read")?;
    drop(writer);

    let dir = desktop.dir.clone();
    drop(desktop);
    let mut desktop = Desktop::start_in(dir)?;
    desktop.idle(Duration::from_secs(10), |desktop| {
        desktop.server.clipboard_keeper_connected()
    })?;
    check(
        desktop.server.clipboard_keeper_connected(),
        "the keeper did not come back",
    )?;
    let mut reader = desktop.open()?;
    let _ = desktop.work(&mut reader, Duration::from_millis(500), |_, _| false)?;
    check(
        reader.app.offered.is_none(),
        "the copy from before the password came back",
    )
}

#[test]
fn an_offer_with_the_keepers_mark_by_another_program_is_a_copy_like_any_other() -> TestResult {
    let mut desktop = Desktop::start("c8")?;
    let _keeper = desktop.keeper()?;
    let mut writer = desktop.open()?;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "first")], 1)?;
    let mark = trellis_clip::entry::OWN_MARK;
    desktop.copy_and_wait(&mut writer, &[(TEXT, "second"), (mark, "")], 1)?;
    check(writer.app.asked == [TEXT], "the marked copy was not read")?;
    drop(writer);
    let mut reader = desktop.open_and_wait_for_offer()?;
    check(
        desktop.paste(&mut reader, TEXT)? == "second",
        "an older copy came back in place of the marked one",
    )
}
