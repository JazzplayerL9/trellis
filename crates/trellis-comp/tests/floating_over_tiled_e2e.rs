//! A floating window (the `Super+N` quick note) over a tiled terminal, end to end.
//!
//! A real `wayland-client` plays a terminal the way `foot` behaves: it double-buffers in one
//! `wl_shm` pool, reuses `wl_buffer`s once released, redraws its cursor when it gains or loses
//! keyboard focus, and commits only that cursor as damage (`wl_surface.damage_buffer`). A
//! second toplevel with `app_id` `trellis-note` (floated by the default rule) opens over it,
//! takes focus, and closes. The test checks:
//! 1. The terminal is never resized while the note opens. Trellis used to map a toplevel at
//!    `get_toplevel`, before `set_app_id`, so the note was tiled for an instant: the terminal
//!    got a half-width `configure` and then its full size back (two `SIGWINCH`s for the
//!    programs inside it: full-screen terminal UIs redrew at the wrong width and lost the
//!    content behind the popup).
//!    The terminal's first `configure` must already carry its tile size: no `0x0` configure
//!    may go out before the window is mapped (for example from `xdg-decoration`).
//! 2. Exact pixels of the terminal's tile (a) while the note is up, after the terminal
//!    committed partial damage while partly covered, (b) in the first frame after the note
//!    unmaps, before the terminal redraws, and (c) after the terminal's focus-in partial
//!    redraw. No pixel of the tile may show anything but the terminal's latest frame (or the
//!    note, where it covers the terminal).
//!
//! 3. Windows the note does not concern (neither focused before nor after) get no `configure`
//!    at all while it opens and closes.
//!
//! Pixels come from the CPU compositor (`composite_shm_windows_only`), which builds the same
//! scene as the GPU path; the GLES passes themselves need a GPU and are not run here.

use std::os::fd::AsFd as _;
use std::os::unix::fs::FileExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trellis_comp::HeadlessWaylandServer;
use trellis_comp::headless_render::Framebuffer;
use trellis_proto::config::RgbaColor;
use trellis_proto::{Rect, TrellisConfig, WindowSummary};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy as _, QueueHandle};
use wayland_protocols::xdg::decoration::zv1::client::{
    zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Shared = Arc<Mutex<HeadlessWaylandServer>>;

/// `xdg_toplevel` user data for the terminal.
const TERM: u32 = 1;
/// `xdg_toplevel` user data for the floating note.
const NOTE: u32 = 2;

const OUT_W: u32 = 1280;
const OUT_H: u32 = 720;

const BG: u32 = 0xff20_2428;
const GLYPH: u32 = 0xffc0_c8d0;
const CURSOR_FOCUSED: u32 = 0xff40_e0a0;
const CURSOR_UNFOCUSED: u32 = 0xff80_4020;
const NOTE_FILL: u32 = 0xff30_3a90;
/// The framebuffer starts as this colour; any of it inside a window means missing content.
const SENTINEL: RgbaColor = RgbaColor {
    r: 255,
    g: 0,
    b: 255,
    a: 255,
};

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    decoration_mgr: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    /// Every `xdg_toplevel.configure` size, tagged with the toplevel's user data.
    configures: Vec<(u32, i32, i32)>,
    /// Surface that currently has keyboard focus.
    keyboard_focus: Option<wl_surface::WlSurface>,
    /// Release state of the terminal's two buffers (`true` = the client may draw into it).
    released: [bool; 2],
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, 4, qh, ())),
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
                "wl_seat" => state.seat = Some(registry.bind(name, 1, qh, ())),
                "zxdg_decoration_manager_v1" => {
                    state.decoration_mgr = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

macro_rules! ignore_events {
    ($($ty:ty),* $(,)?) => {$(
        impl Dispatch<$ty, ()> for Client {
            fn event(_: &mut Self, _: &$ty, _: <$ty as wayland_client::Proxy>::Event, (): &(),
                     _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(
    wl_compositor::WlCompositor,
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_seat::WlSeat,
    zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
    zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
);

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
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

impl Dispatch<xdg_toplevel::XdgToplevel, u32> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            state.configures.push((*tag, width, height));
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { surface, .. } => state.keyboard_focus = Some(surface),
            wl_keyboard::Event::Leave { .. } => state.keyboard_focus = None,
            _ => {}
        }
    }
}

/// The terminal's buffers carry their slot index so releases can be tracked.
impl Dispatch<wl_buffer::WlBuffer, usize> for Client {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        slot: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_buffer::Event::Release)
            && let Some(flag) = state.released.get_mut(*slot)
        {
            *flag = true;
        }
    }
}

/// Where the terminal draws its cursor, in surface-local pixels.
#[derive(Debug, Clone, Copy)]
struct CursorCell {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl CursorCell {
    const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// The terminal's content: text-like stripes on a background, plus the cursor cell.
const fn terminal_pixel(x: i32, y: i32, cursor: CursorCell, focused: bool) -> u32 {
    if cursor.contains(x, y) {
        if focused {
            CURSOR_FOCUSED
        } else {
            CURSOR_UNFOCUSED
        }
    } else if (x / 8 + y / 16) % 3 == 0 {
        GLYPH
    } else {
        BG
    }
}

/// A `foot`-like double-buffered `wl_shm` terminal.
struct Terminal {
    surface: wl_surface::WlSurface,
    _xdg: xdg_surface::XdgSurface,
    _toplevel: xdg_toplevel::XdgToplevel,
    _decoration: zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
    file: std::fs::File,
    buffers: Vec<wl_buffer::WlBuffer>,
    width: i32,
    height: i32,
}

impl Terminal {
    /// Draws the full frame into a released buffer, then attaches it with `damage` only.
    /// The damage must name every pixel that differs from the last committed frame: the
    /// compositor copies nothing else (and no compositor has to).
    fn draw(
        &self,
        client: &mut Client,
        cursor: CursorCell,
        focused: bool,
        damage: &[(i32, i32, i32, i32)],
    ) -> TestResult {
        let slot = client
            .released
            .iter()
            .position(|free| *free)
            .ok_or("no released buffer to draw into")?;
        let buffer = self.buffers.get(slot).ok_or("buffer slot")?;
        let mut bytes = Vec::with_capacity(usize::try_from(self.width * self.height * 4)?);
        for y in 0..self.height {
            for x in 0..self.width {
                bytes.extend_from_slice(&terminal_pixel(x, y, cursor, focused).to_le_bytes());
            }
        }
        let offset = u64::try_from(slot)? * u64::try_from(bytes.len())?;
        self.file.write_all_at(&bytes, offset)?;
        if let Some(flag) = client.released.get_mut(slot) {
            *flag = false;
        }
        self.surface.attach(Some(buffer), 0, 0);
        for &(dx, dy, dw, dh) in damage {
            self.surface.damage_buffer(dx, dy, dw, dh);
        }
        self.surface.commit();
        Ok(())
    }
}

fn runtime_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!("trellis-wl-float-{}-{nanos}", std::process::id()))
}

fn spawn_pump(srv: &Shared) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let stop = Arc::new(AtomicBool::new(false));
    let (srv_bg, stop_bg) = (Arc::clone(srv), Arc::clone(&stop));
    let handle = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok(mut s) = srv_bg.lock() {
                let _ = s.pump_once();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    (stop, handle)
}

const fn argb_to_rgba(argb: u32) -> RgbaColor {
    let [b, g, r, a] = argb.to_le_bytes();
    RgbaColor { r, g, b, a }
}

fn window(srv: &Shared, app_id: &str) -> Result<WindowSummary, Box<dyn std::error::Error>> {
    let wm = srv.lock().map_err(|_| "server mutex poisoned")?.wm_state();
    Ok(wm
        .windows
        .iter()
        .find(|w| w.app_id == app_id)
        .cloned()
        .ok_or_else(|| format!("{app_id} not mapped"))?)
}

fn composite(srv: &Shared) -> Result<Framebuffer, Box<dyn std::error::Error>> {
    let mut fb = Framebuffer::new(OUT_W, OUT_H, SENTINEL);
    srv.lock()
        .map_err(|_| "server mutex poisoned")?
        .state()
        .composite_shm_windows_only(&mut fb);
    Ok(fb)
}

/// `rect` shrunk by `inset` on every side (window borders are drawn inside the geometry).
fn inner(rect: Rect, inset: u32) -> Result<Rect, Box<dyn std::error::Error>> {
    Ok(Rect {
        x: rect.x + i32::try_from(inset)?,
        y: rect.y + i32::try_from(inset)?,
        width: rect.width.saturating_sub(inset * 2),
        height: rect.height.saturating_sub(inset * 2),
    })
}

fn rect_contains(rect: Rect, x: i32, y: i32) -> Result<bool, Box<dyn std::error::Error>> {
    Ok(x >= rect.x
        && y >= rect.y
        && x < rect.x + i32::try_from(rect.width)?
        && y < rect.y + i32::try_from(rect.height)?)
}

/// Checks every pixel inside the terminal tile (minus its border): the note's fill where the
/// note covers it, otherwise exactly the terminal's latest frame. `note` is the note's
/// `(outer, inner)` rectangle; its border band (between the two) is the note's own border and
/// is not checked here.
fn assert_terminal_tile(
    fb: &Framebuffer,
    tile: Rect,
    note: Option<(Rect, Rect)>,
    cursor: CursorCell,
    focused: bool,
    when: &str,
) -> TestResult {
    let mut wrong = 0_u32;
    let mut first_wrong = None;
    for y in tile.y..tile.y + i32::try_from(tile.height)? {
        for x in tile.x..tile.x + i32::try_from(tile.width)? {
            let expected = match note {
                Some((_, fill)) if rect_contains(fill, x, y)? => argb_to_rgba(NOTE_FILL),
                Some((outer, _)) if rect_contains(outer, x, y)? => continue,
                _ => argb_to_rgba(terminal_pixel(
                    x - tile.x + i32::try_from(BORDER)?,
                    y - tile.y + i32::try_from(BORDER)?,
                    cursor,
                    focused,
                )),
            };
            let got = fb.get_pixel(u32::try_from(x)?, u32::try_from(y)?);
            if got != Some(expected) {
                wrong += 1;
                if first_wrong.is_none() {
                    first_wrong = Some((x, y, got, expected));
                }
            }
        }
    }
    assert_eq!(
        wrong, 0,
        "{when}: {wrong} tile pixels differ from the terminal's latest frame; first {first_wrong:?}"
    );
    Ok(())
}

/// Default `theme.border_px`.
const BORDER: u32 = 2;

fn create_terminal(
    client: &mut Client,
    queue: &mut EventQueue<Client>,
    dir: &Path,
) -> Result<Terminal, Box<dyn std::error::Error>> {
    let qh = queue.handle();
    let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
    let wm_base = client.wm_base.clone().ok_or("no xdg_wm_base")?;
    let shm = client.shm.clone().ok_or("no wl_shm")?;
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, TERM);
    // Like `foot`: ask for server-side decorations before the initial commit.
    let decoration = client
        .decoration_mgr
        .clone()
        .ok_or("no zxdg_decoration_manager_v1")?
        .get_toplevel_decoration(&toplevel, &qh, ());
    decoration.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
    toplevel.set_app_id("foot".to_owned());
    surface.commit();
    queue.roundtrip(client)?;
    let &(_, width, height) = client
        .configures
        .iter()
        .find(|(tag, _, _)| *tag == TERM)
        .ok_or("terminal never got a configure")?;
    assert!(
        width > 0 && height > 0,
        "the first configure already carries the tile size (no 0x0 configure before mapping)"
    );

    let path = dir.join("terminal-pool");
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)?;
    let frame_bytes = width * height * 4;
    file.set_len(u64::try_from(frame_bytes * 2)?)?;
    let pool = shm.create_pool(file.as_fd(), frame_bytes * 2, &qh, ());
    let buffers = (0..2_usize)
        .map(|slot| {
            let offset = i32::try_from(slot).unwrap_or(0) * frame_bytes;
            pool.create_buffer(
                offset,
                width,
                height,
                width * 4,
                wl_shm::Format::Argb8888,
                &qh,
                slot,
            )
        })
        .collect();
    pool.destroy();
    let _ = std::fs::remove_file(&path);
    client.released = [true, true];
    Ok(Terminal {
        surface,
        _xdg: xdg,
        _toplevel: toplevel,
        _decoration: decoration,
        file,
        buffers,
        width,
        height,
    })
}

/// The floating note, created exactly like `trellis-shell --note` (sctk): role, title,
/// `app_id`, then the initial commit with no buffer.
struct Note {
    surface: wl_surface::WlSurface,
    xdg: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
}

fn open_note(
    client: &mut Client,
    queue: &mut EventQueue<Client>,
) -> Result<Note, Box<dyn std::error::Error>> {
    let qh = queue.handle();
    let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
    let wm_base = client.wm_base.clone().ok_or("no xdg_wm_base")?;
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, NOTE);
    toplevel.set_title("Quick note".to_owned());
    toplevel.set_app_id("trellis-note".to_owned());
    surface.commit();
    queue.roundtrip(client)?;
    Ok(Note {
        surface,
        xdg,
        toplevel,
    })
}

impl Note {
    /// Attaches the note's first (solid) buffer of `size`.
    fn show(
        &self,
        client: &mut Client,
        queue: &mut EventQueue<Client>,
        dir: &Path,
        (w, h): (u32, u32),
    ) -> TestResult {
        let qh = queue.handle();
        let shm = client.shm.clone().ok_or("no wl_shm")?;
        let bytes: Vec<u8> = (0..w * h).flat_map(|_| NOTE_FILL.to_le_bytes()).collect();
        let path = dir.join("note-pool");
        std::fs::write(&path, &bytes)?;
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&path)?;
        let pool = shm.create_pool(file.as_fd(), i32::try_from(bytes.len())?, &qh, ());
        let (w, h) = (i32::try_from(w)?, i32::try_from(h)?);
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
        pool.destroy();
        let _ = std::fs::remove_file(&path);
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage_buffer(0, 0, w, h);
        self.surface.commit();
        queue.roundtrip(client)?;
        Ok(())
    }
}

/// A connected client with the terminal mapped, tiled, and drawn (focused).
struct Scene {
    srv: Shared,
    dir: PathBuf,
    _conn: Connection,
    queue: EventQueue<Client>,
    client: Client,
    _keyboard: wl_keyboard::WlKeyboard,
    term: Terminal,
    tile: WindowSummary,
    tile_inner: Rect,
}

impl Scene {
    fn start(srv: Shared, socket: &Path, dir: PathBuf) -> Result<Self, Box<dyn std::error::Error>> {
        let conn = Connection::from_socket(UnixStream::connect(socket)?)?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut client)?;
        let keyboard = client
            .seat
            .clone()
            .ok_or("no wl_seat")?
            .get_keyboard(&qh, ());
        let term = create_terminal(&mut client, &mut queue, &dir)?;
        term.draw(
            &mut client,
            START_CURSOR,
            true,
            &[(0, 0, term.width, term.height)],
        )?;
        queue.roundtrip(&mut client)?;
        let tile = window(&srv, "foot")?;
        assert_eq!(
            (tile.geometry.width, tile.geometry.height),
            (u32::try_from(term.width)?, u32::try_from(term.height)?),
            "the terminal fills its tile"
        );
        let tile_inner = inner(tile.geometry, BORDER)?;
        assert_terminal_tile(
            &composite(&srv)?,
            tile_inner,
            None,
            START_CURSOR,
            true,
            "baseline",
        )?;
        Ok(Self {
            srv,
            dir,
            _conn: conn,
            queue,
            client,
            _keyboard: keyboard,
            term,
            tile,
            tile_inner,
        })
    }

    /// Opens the note and checks nothing about the terminal changed size; the terminal then
    /// redraws its (unfocused) cursor half under the note with partial damage. Returns the
    /// note, its window, and the cursor cell.
    fn open_note_over_terminal(
        &mut self,
    ) -> Result<(Note, WindowSummary, CursorCell), Box<dyn std::error::Error>> {
        let configures_before = self.client.configures.len();
        let note = open_note(&mut self.client, &mut self.queue)?;
        // 1. The terminal was never asked to change size.
        let term_sizes: Vec<(i32, i32)> = self
            .client
            .configures
            .get(configures_before..)
            .unwrap_or_default()
            .iter()
            .filter(|(tag, _, _)| *tag == TERM)
            .map(|&(_, w, h)| (w, h))
            .collect();
        assert!(
            term_sizes
                .iter()
                .all(|&size| size == (self.term.width, self.term.height)),
            "opening a floating window must never resize the tiled terminal; it got {term_sizes:?}"
        );
        let note_win = window(&self.srv, "trellis-note")?;
        assert!(note_win.floating, "the default rule floats the note");
        assert_eq!(
            (note_win.geometry.width, note_win.geometry.height),
            (640, 140),
            "the note keeps its compact strip"
        );
        assert_eq!(
            self.client
                .configures
                .iter()
                .find(|(tag, _, _)| *tag == NOTE)
                .map(|&(_, w, h)| (w, h)),
            Some((640, 140)),
            "the note's very first configure is already its floating size"
        );
        note.show(&mut self.client, &mut self.queue, &self.dir, (640, 140))?;
        assert_eq!(window(&self.srv, "foot")?.geometry, self.tile.geometry);
        assert_eq!(
            self.client
                .keyboard_focus
                .as_ref()
                .map(wayland_client::Proxy::id),
            Some(note.surface.id()),
            "the note takes keyboard focus"
        );

        // The terminal saw `leave`: redraw only the cursor (unfocused), half under the note.
        // The cell the cursor left is damage too, as a real terminal reports it.
        let cursor = CursorCell {
            x: note_win.geometry.x - self.tile.geometry.x + 24,
            y: note_win.geometry.y - self.tile.geometry.y - 16,
            w: 16,
            h: 32,
        };
        self.term.draw(
            &mut self.client,
            cursor,
            false,
            &[
                (
                    START_CURSOR.x,
                    START_CURSOR.y,
                    START_CURSOR.w,
                    START_CURSOR.h,
                ),
                (cursor.x, cursor.y, cursor.w, cursor.h),
            ],
        )?;
        self.queue.roundtrip(&mut self.client)?;
        Ok((note, note_win, cursor))
    }
}

/// Where the terminal's cursor starts (top-left), before it moves under the note.
const START_CURSOR: CursorCell = CursorCell {
    x: 16,
    y: 16,
    w: 16,
    h: 32,
};

/// Animations, rounded corners and shadows off: these checks read whole pixels right after a change.
const fn still(mut config: TrellisConfig) -> TrellisConfig {
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    config.theme.shadow = false;
    config
}

#[test]
fn floating_note_over_a_tiled_terminal_never_resizes_it_or_loses_its_pixels() -> TestResult {
    let dir = runtime_dir();
    let server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-float-0",
        still(TrellisConfig::default()),
        OUT_W,
        OUT_H,
    )?;
    let socket = server.socket_path().to_path_buf();
    let srv = Arc::new(Mutex::new(server));
    let (stop, pump) = spawn_pump(&srv);

    let outcome = (|| -> TestResult {
        let mut scene = Scene::start(Arc::clone(&srv), &socket, dir.clone())?;
        let (note, note_win, cursor) = scene.open_note_over_terminal()?;

        // 2a. Note up, terminal partly covered after a partial-damage commit.
        assert_terminal_tile(
            &composite(&srv)?,
            scene.tile_inner,
            Some((note_win.geometry, inner(note_win.geometry, BORDER)?)),
            cursor,
            false,
            "note up",
        )?;

        // 2b. The note closes; the very next frame, before the terminal redraws.
        note.toplevel.destroy();
        note.xdg.destroy();
        note.surface.destroy();
        scene.queue.roundtrip(&mut scene.client)?;
        assert!(
            window(&srv, "trellis-note").is_err(),
            "the note is unmapped"
        );
        assert_terminal_tile(
            &composite(&srv)?,
            scene.tile_inner,
            None,
            cursor,
            false,
            "first frame after the note closed",
        )?;

        // 2c. Focus comes back; the terminal redraws only its cursor.
        assert_eq!(
            scene
                .client
                .keyboard_focus
                .as_ref()
                .map(wayland_client::Proxy::id),
            Some(scene.term.surface.id()),
            "focus returns to the terminal"
        );
        scene.term.draw(
            &mut scene.client,
            cursor,
            true,
            &[(cursor.x, cursor.y, cursor.w, cursor.h)],
        )?;
        scene.queue.roundtrip(&mut scene.client)?;
        let fb = composite(&srv)?;
        assert_terminal_tile(
            &fb,
            scene.tile_inner,
            None,
            cursor,
            true,
            "after the focus-in redraw",
        )?;
        let mut holes = 0_u32;
        for y in 0..OUT_H {
            for x in 0..OUT_W {
                if fb.get_pixel(x, y) == Some(SENTINEL)
                    && rect_contains(scene.tile.geometry, i32::try_from(x)?, i32::try_from(y)?)?
                {
                    holes += 1;
                }
            }
        }
        assert_eq!(holes, 0, "no hole anywhere in the terminal's tile");
        Ok(())
    })();

    stop.store(true, Ordering::Relaxed);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

/// Maps a bufferless tiled toplevel tagged `tag` (`app_id` `app`) with its initial commit.
fn map_tiled(
    client: &mut Client,
    queue: &mut EventQueue<Client>,
    tag: u32,
    app: &str,
) -> Result<
    (
        wl_surface::WlSurface,
        xdg_surface::XdgSurface,
        xdg_toplevel::XdgToplevel,
    ),
    Box<dyn std::error::Error>,
> {
    let qh = queue.handle();
    let compositor = client.compositor.clone().ok_or("no wl_compositor")?;
    let wm_base = client.wm_base.clone().ok_or("no xdg_wm_base")?;
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, tag);
    toplevel.set_app_id(app.to_owned());
    surface.commit();
    queue.roundtrip(client)?;
    Ok((surface, xdg, toplevel))
}

#[test]
fn floating_note_sends_no_configure_to_windows_it_does_not_concern() -> TestResult {
    const BYSTANDER: u32 = 3;
    const FOCUSED: u32 = 4;
    let dir = runtime_dir();
    let server = HeadlessWaylandServer::bind_in_dir(
        &dir,
        "wayland-trellis-float-1",
        still(TrellisConfig::default()),
        OUT_W,
        OUT_H,
    )?;
    let socket = server.socket_path().to_path_buf();
    let srv = Arc::new(Mutex::new(server));
    let (stop, pump) = spawn_pump(&srv);

    let outcome = (|| -> TestResult {
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let mut queue = conn.new_event_queue();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&queue.handle(), ());
        queue.roundtrip(&mut client)?;
        let _bystander = map_tiled(&mut client, &mut queue, BYSTANDER, "bystander")?;
        let _focused = map_tiled(&mut client, &mut queue, FOCUSED, "focused")?;
        let count = |client: &Client, tag: u32| {
            client
                .configures
                .iter()
                .filter(|(t, _, _)| *t == tag)
                .count()
        };
        let (bystander_before, focused_before) =
            (count(&client, BYSTANDER), count(&client, FOCUSED));

        let note = open_note(&mut client, &mut queue)?;
        note.show(&mut client, &mut queue, &dir, (640, 140))?;
        note.toplevel.destroy();
        note.xdg.destroy();
        note.surface.destroy();
        queue.roundtrip(&mut client)?;
        let wm = srv.lock().map_err(|_| "server mutex poisoned")?.wm_state();
        let focused_id = wm
            .windows
            .iter()
            .find(|w| w.app_id == "focused")
            .map(|w| w.id);
        assert_eq!(
            wm.focused_window_id, focused_id,
            "focus returns after the note"
        );

        assert_eq!(
            count(&client, BYSTANDER) - bystander_before,
            0,
            "a window that is neither resized nor (de)activated gets no configure"
        );
        assert_eq!(
            count(&client, FOCUSED) - focused_before,
            2,
            "the previously focused window hears exactly: deactivated, then activated"
        );
        Ok(())
    })();

    stop.store(true, Ordering::Relaxed);
    let _ = pump.join();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}
