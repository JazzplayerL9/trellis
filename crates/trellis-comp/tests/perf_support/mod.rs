//! A real `wayland-client` with file-backed `wl_shm` pools it can repaint in part, damage in
//! any way (honestly or not), shrink under the server's feet, and count frame callbacks on,
//! against a headless server pumped on its own thread. Shared by the performance tests.
//!
//! Everything lives in a private temporary directory; nothing touches the host session.

#![allow(
    dead_code,
    reason = "each test binary uses its own part of this harness"
)]
#![allow(missing_docs, reason = "test harness")]

use std::collections::HashMap;
use std::os::fd::AsFd as _;
use std::os::unix::fs::FileExt as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use trellis_comp::{CapturedShmBuffer, HeadlessWaylandServer};
use trellis_proto::TrellisConfig;
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

pub type TestResult = Result<(), Box<dyn std::error::Error>>;
pub type Fallible<T> = Result<T, Box<dyn std::error::Error>>;
pub type Shared = Arc<Mutex<HeadlessWaylandServer>>;

/// `true` if `cond`, else an error naming `what`.
pub fn check(cond: bool, what: impl Into<String>) -> TestResult {
    if cond {
        Ok(())
    } else {
        Err(what.into().into())
    }
}

/// A small deterministic generator (xorshift64*), so a failing case can be replayed from its
/// seed.
pub struct Rng(pub u64);

impl Rng {
    pub const fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A value in `0..below` (`0` if `below` is `0`).
    pub const fn below(&mut self, below: u32) -> u32 {
        if below == 0 {
            return 0;
        }
        let value = self.next() >> 33;
        #[allow(clippy::cast_possible_truncation, reason = "reduced below a u32 first")]
        let reduced = (value % below as u64) as u32;
        reduced
    }

    /// A value in `low..=high`.
    pub fn range(&mut self, low: i32, high: i32) -> i32 {
        let span = u32::try_from(i64::from(high) - i64::from(low) + 1).unwrap_or(1);
        low.saturating_add(i32::try_from(self.below(span)).unwrap_or(0))
    }
}

#[derive(Default)]
pub struct Client {
    pub compositor: Option<wl_compositor::WlCompositor>,
    pub shm: Option<wl_shm::WlShm>,
    pub wm_base: Option<xdg_wm_base::XdgWmBase>,
    pub viewporter: Option<wp_viewporter::WpViewporter>,
    pub lock_manager: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    pub output: Option<wl_output::WlOutput>,
    pending_size: HashMap<u32, (i32, i32)>,
    /// The newest complete configure per window tag: `(serial, width, height)`.
    pub configures: HashMap<u32, (u32, i32, i32)>,
    /// `wl_callback.done` events per surface tag.
    pub frames_done: HashMap<u32, u32>,
    /// The newest lock-surface configure: `(serial, width, height)`.
    pub lock_configure: Option<(u32, u32, u32)>,
    pub locked: bool,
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
                "wp_viewporter" => state.viewporter = Some(registry.bind(name, 1, qh, ())),
                "wl_output" => state.output = Some(registry.bind(name, 1, qh, ())),
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(registry.bind(name, 1, qh, ()));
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
    wl_output::WlOutput,
    wp_viewporter::WpViewporter,
    wp_viewport::WpViewport,
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
);

impl Dispatch<wl_callback::WlCallback, u32> for Client {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. }) {
            *state.frames_done.entry(*tag).or_default() += 1;
        }
    }
}

impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, ext_session_lock_v1::Event::Locked) {
            state.locked = true;
        }
    }
}

impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            state.lock_configure = Some((serial, width, height));
        }
    }
}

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

impl Dispatch<xdg_surface::XdgSurface, u32> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            let (w, h) = state.pending_size.get(tag).copied().unwrap_or((0, 0));
            state.configures.insert(*tag, (serial, w, h));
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
            state.pending_size.insert(*tag, (width, height));
        }
    }
}

/// A damage request as a client makes it: possibly negative, huge or plain wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Damage {
    /// `wl_surface.damage_buffer`.
    Buffer(i32, i32, i32, i32),
    /// `wl_surface.damage` (surface coordinates).
    Surface(i32, i32, i32, i32),
}

/// A set of same-sized `wl_buffer`s in one file-backed pool, and what the client believes
/// each holds (ARGB words, row-major, no padding).
pub struct Pool {
    pub file: std::fs::File,
    pub buffers: Vec<wl_buffer::WlBuffer>,
    pub width: i32,
    pub height: i32,
    /// Bytes per row in the pool (may exceed `width * 4`).
    pub stride: i32,
    pub pixels: Vec<Vec<u32>>,
}

impl Pool {
    fn slot_offset(&self, slot: usize) -> Fallible<u64> {
        Ok(u64::try_from(slot)? * u64::try_from(self.stride)? * u64::try_from(self.height)?)
    }

    /// Sets the pixels of `rect` (clipped to the buffer) in `slot` to `argb`, in the pool
    /// file and in [`Self::pixels`].
    pub fn fill(&mut self, slot: usize, rect: (i32, i32, i32, i32), argb: u32) -> TestResult {
        let (x, y, w, h) = rect;
        let x0 = x.clamp(0, self.width);
        let y0 = y.clamp(0, self.height);
        let x1 = x.saturating_add(w).clamp(x0, self.width);
        let y1 = y.saturating_add(h).clamp(y0, self.height);
        if x1 == x0 {
            return Ok(());
        }
        let row: Vec<u8> = std::iter::repeat_n(argb.to_le_bytes(), usize::try_from(x1 - x0)?)
            .flatten()
            .collect();
        let base = self.slot_offset(slot)?;
        let width = usize::try_from(self.width)?;
        for yy in y0..y1 {
            let at =
                base + u64::try_from(yy)? * u64::try_from(self.stride)? + u64::try_from(x0)? * 4;
            self.file.write_all_at(&row, at)?;
            let pixels = self.pixels.get_mut(slot).ok_or("no such slot")?;
            let start = usize::try_from(yy)? * width + usize::try_from(x0)?;
            let end = start + usize::try_from(x1 - x0)?;
            pixels
                .get_mut(start..end)
                .ok_or("row out of range")?
                .fill(argb);
        }
        Ok(())
    }

    /// Makes `slot` hold what `from` holds (a double-buffering client repainting from its
    /// previous frame).
    pub fn copy_slot(&mut self, from: usize, slot: usize) -> TestResult {
        let source = self.pixels.get(from).ok_or("no such slot")?.clone();
        let width = usize::try_from(self.width)?;
        let base = self.slot_offset(slot)?;
        for (yy, row) in source.chunks(width).enumerate() {
            let bytes: Vec<u8> = row.iter().flat_map(|px| px.to_le_bytes()).collect();
            let at = base + u64::try_from(yy)? * u64::try_from(self.stride)?;
            self.file.write_all_at(&bytes, at)?;
        }
        *self.pixels.get_mut(slot).ok_or("no such slot")? = source;
        Ok(())
    }

    /// What a full, correct copy of `slot` looks like as tightly packed RGBA bytes. With
    /// `opaque`, alpha is forced to 255 (an `Xrgb8888` buffer).
    pub fn rgba(&self, slot: usize, opaque: bool) -> Fallible<Vec<u8>> {
        Ok(self
            .pixels
            .get(slot)
            .ok_or("no such slot")?
            .iter()
            .flat_map(|px| {
                let [b, g, r, a] = px.to_le_bytes();
                [r, g, b, if opaque { 255 } else { a }]
            })
            .collect())
    }
}

/// A toplevel window of the test client.
pub struct Win {
    pub tag: u32,
    pub surface: wl_surface::WlSurface,
    pub xdg: xdg_surface::XdgSurface,
    pub toplevel: xdg_toplevel::XdgToplevel,
}

pub struct Rig {
    pub srv: Shared,
    stop: Arc<AtomicBool>,
    pump: Option<std::thread::JoinHandle<()>>,
    pub dir: PathBuf,
    pub conn: Connection,
    pub queue: EventQueue<Client>,
    pub client: Client,
    next_tag: u32,
    next_pool: u32,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(pump) = self.pump.take() {
            let _ = pump.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn runtime_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!(
        "trellis-wl-perf-{name}-{}-{nanos}",
        std::process::id()
    ))
}

impl Rig {
    /// A headless server with a physical `out_w` x `out_h` output at `scale`, and a connected
    /// client. Layout transactions wait 30 s, so they end only when the test makes them.
    pub fn start(
        name: &str,
        config: TrellisConfig,
        (out_w, out_h): (u32, u32),
        scale: u32,
    ) -> Fallible<Self> {
        let dir = runtime_dir(name);
        let mut server = HeadlessWaylandServer::bind_in_dir_scaled(
            &dir,
            "wayland-perf-test",
            config,
            out_w,
            out_h,
            scale,
        )?;
        server.set_layout_transaction_timeout(Duration::from_secs(30));
        let socket = server.socket_path().to_path_buf();
        let srv: Shared = Arc::new(Mutex::new(server));
        let stop = Arc::new(AtomicBool::new(false));
        let (srv_bg, stop_bg) = (Arc::clone(&srv), Arc::clone(&stop));
        let pump = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok(mut s) = srv_bg.lock() {
                    let _ = s.pump_once();
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let conn = Connection::from_socket(UnixStream::connect(&socket)?)?;
        let mut queue = conn.new_event_queue();
        let mut client = Client::default();
        let _registry = conn.display().get_registry(&queue.handle(), ());
        queue.roundtrip(&mut client)?;
        Ok(Self {
            srv,
            stop,
            pump: Some(pump),
            dir,
            conn,
            queue,
            client,
            next_tag: 1,
            next_pool: 0,
        })
    }

    pub fn server(&self) -> Result<MutexGuard<'_, HeadlessWaylandServer>, String> {
        self.srv
            .lock()
            .map_err(|_| "server mutex poisoned".to_owned())
    }

    pub fn roundtrip(&mut self) -> TestResult {
        self.queue.roundtrip(&mut self.client)?;
        // One more pump so the server has ticked after the client's last request.
        self.queue.roundtrip(&mut self.client)?;
        Ok(())
    }

    /// Creates a toplevel and makes its initial commit (it maps and gets a configure).
    pub fn open(&mut self, app_id: &str) -> Fallible<Win> {
        let qh = self.queue.handle();
        let tag = self.next_tag;
        self.next_tag += 1;
        let compositor = self.client.compositor.clone().ok_or("no wl_compositor")?;
        let wm_base = self.client.wm_base.clone().ok_or("no xdg_wm_base")?;
        let surface = compositor.create_surface(&qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, &qh, tag);
        let toplevel = xdg.get_toplevel(&qh, tag);
        toplevel.set_app_id(app_id.to_owned());
        surface.commit();
        self.roundtrip()?;
        Ok(Win {
            tag,
            surface,
            xdg,
            toplevel,
        })
    }

    /// Acks the newest configure of `win`, if it has one that was not acked yet.
    pub fn ack(&mut self, win: &Win) {
        if let Some((serial, _, _)) = self.client.configures.remove(&win.tag) {
            win.xdg.ack_configure(serial);
        }
    }

    /// The size of the newest configure of `win` not yet acked.
    pub fn configured_size(&self, win: &Win) -> Fallible<(i32, i32)> {
        let (_, w, h) = self
            .client
            .configures
            .get(&win.tag)
            .copied()
            .ok_or("no pending configure")?;
        Ok((w, h))
    }

    /// `slots` buffers of `width` x `height` in one new pool, each row padded by `pad`
    /// bytes, all pixels zero.
    pub fn pool(
        &mut self,
        (width, height): (i32, i32),
        slots: usize,
        pad: i32,
        format: wl_shm::Format,
    ) -> Fallible<Pool> {
        let qh = self.queue.handle();
        let shm = self.client.shm.clone().ok_or("no wl_shm")?;
        let stride = width * 4 + pad;
        let slot_len = stride * height;
        let total = slot_len * i32::try_from(slots)?;
        self.next_pool += 1;
        let path = self.dir.join(format!("pool-{}", self.next_pool));
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.set_len(u64::try_from(total)?)?;
        let pool = shm.create_pool(file.as_fd(), total, &qh, ());
        let mut buffers = Vec::new();
        for slot in 0..slots {
            let offset = slot_len * i32::try_from(slot)?;
            buffers.push(pool.create_buffer(offset, width, height, stride, format, &qh, ()));
        }
        pool.destroy();
        let _ = std::fs::remove_file(&path);
        let count = usize::try_from(width * height)?;
        Ok(Pool {
            file,
            buffers,
            width,
            height,
            stride,
            pixels: vec![vec![0; count]; slots],
        })
    }

    /// Attaches `slot` of `pool` (or nothing new, with `None`), sends `damage` as given, and
    /// commits.
    pub fn commit(
        &mut self,
        win: &Win,
        attach: Option<(&Pool, usize)>,
        damage: &[Damage],
    ) -> TestResult {
        self.commit_surface(&win.surface, attach, damage)
    }

    pub fn commit_surface(
        &mut self,
        surface: &wl_surface::WlSurface,
        attach: Option<(&Pool, usize)>,
        damage: &[Damage],
    ) -> TestResult {
        if let Some((pool, slot)) = attach {
            let buffer = pool.buffers.get(slot).ok_or("no such slot")?;
            surface.attach(Some(buffer), 0, 0);
        }
        for request in damage {
            match *request {
                Damage::Buffer(x, y, w, h) => surface.damage_buffer(x, y, w, h),
                Damage::Surface(x, y, w, h) => surface.damage(x, y, w, h),
            }
        }
        surface.commit();
        self.roundtrip()
    }

    /// Asks for a frame callback on `win`'s surface (counted in [`Client::frames_done`]
    /// under the window's tag); takes effect with the next commit.
    pub fn request_frame(&self, win: &Win) {
        let _ = win.surface.frame(&self.queue.handle(), win.tag);
    }

    pub fn frames_done(&self, win: &Win) -> u32 {
        self.client.frames_done.get(&win.tag).copied().unwrap_or(0)
    }

    /// The core's id of window `app_id`.
    pub fn window_id(&self, app_id: &str) -> Fallible<u64> {
        let wm = self.server()?.wm_state();
        Ok(wm
            .windows
            .iter()
            .find(|w| w.app_id == app_id)
            .map(|w| w.id)
            .ok_or_else(|| format!("{app_id} not mapped"))?)
    }

    /// A copy of the frame the compositor would draw for window `app_id` right now.
    pub fn stored(&self, app_id: &str) -> Fallible<CapturedShmBuffer> {
        let id = self.window_id(app_id)?;
        let server = self.server()?;
        Ok(server
            .state()
            .window_shm_buffer(id)
            .cloned()
            .ok_or_else(|| format!("{app_id} has no wl_shm frame"))?)
    }
}
