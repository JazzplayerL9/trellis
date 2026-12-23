//! # `trellis-shot` — screenshots of a window or an output, for trusted desktop tools
//!
//! This crate is the client side of Trellis screen capture. It connects to the compositor's
//! **trusted capture socket** (see [`trellis_proto::capture`]; normal Wayland clients cannot
//! see the capture globals at all), asks for one frame with the standard
//! `ext-image-copy-capture-v1` protocol, and returns it as RGBA pixels or a PNG.
//!
//! - A **window** is chosen by its compositor window id, the `id` in
//!   [`trellis_proto::state::WindowSummary`]. The id is found among the
//!   `ext-foreign-toplevel-list-v1` handles by decoding their identifiers with
//!   [`trellis_proto::capture::parse_toplevel_identifier`].
//! - An **output** is chosen by its `wl_output` name (for example `HEADLESS-0`), or the first
//!   output if no name is given.
//!
//! ## What this crate does not do
//! It does not decide whether capture is allowed. The compositor refuses every capture during
//! Privacy Blackout and while the session is locked, and this crate reports that as
//! [`ShotError::Refused`]. It also does not choose *which* window to capture; the
//! `trellis-shot` binary asks the supervisor for the focused window through `trellis-client`.
//!
//! Every wait is bounded by [`CaptureOptions::timeout`], so a stuck compositor cannot hang a
//! caller.

use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd as _;
use std::os::unix::fs::FileExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, event_created_child};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};

/// Default bound on every wait for the compositor.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Wayland display assumed when `WAYLAND_DISPLAY` is unset (the Trellis default).
pub const DEFAULT_WAYLAND_DISPLAY: &str = "wayland-trellis-0";

/// How many times a capture is retried after the source changed size mid-capture.
const MAX_ATTEMPTS: usize = 3;

/// What to capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The window with this compositor window id.
    Window(u64),
    /// The output with this `wl_output` name, or the first output for `None`.
    Output(Option<String>),
}

/// Capture settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureOptions {
    /// Ask for the pointer to be drawn (the compositor honors it for outputs).
    pub paint_cursor: bool,
    /// Upper bound on each wait for the compositor.
    pub timeout: Duration,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            paint_cursor: false,
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

/// A captured image: tightly packed RGBA8 rows, top row first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

impl Image {
    /// The pixel at `(x, y)` as `[r, g, b, a]`, or `None` outside the image.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let index = usize::try_from(y)
            .ok()?
            .checked_mul(usize::try_from(self.width).ok()?)?
            .checked_add(usize::try_from(x).ok()?)?
            .checked_mul(4)?;
        let px = self.rgba.get(index..index.checked_add(4)?)?;
        <[u8; 4]>::try_from(px).ok()
    }
}

/// Why a capture failed.
#[derive(Debug, thiserror::Error)]
pub enum ShotError {
    /// No capture socket exists at the path (no Trellis session, or capture is disabled).
    #[error("no capture socket at {0} (is a Trellis session running?)")]
    NoCaptureSocket(PathBuf),
    /// The capture socket exists but could not be reached.
    #[error("cannot connect to {path}: {source}")]
    Connect {
        /// The socket path.
        path: PathBuf,
        /// The error.
        source: std::io::Error,
    },
    /// The compositor offers no capture globals to this connection.
    #[error("this connection is not offered screen capture (not the trusted capture socket?)")]
    CaptureUnavailable,
    /// No window with this id is mapped.
    #[error("no window with id {0}")]
    NoSuchWindow(u64),
    /// No output with this name exists.
    #[error("no output named {0:?}")]
    NoSuchOutput(String),
    /// The compositor advertises no outputs.
    #[error("the compositor has no outputs")]
    NoOutputs,
    /// The compositor refused: Privacy Blackout is active or the session is locked, or the
    /// source disappeared.
    #[error(
        "the compositor refused the capture (Privacy Blackout, a locked session, or the source went away)"
    )]
    Refused,
    /// The compositor reported a capture failure.
    #[error("capture failed: {0}")]
    Failed(String),
    /// A Wayland protocol or connection error.
    #[error("Wayland error: {0}")]
    Wayland(String),
    /// The compositor did not answer in time.
    #[error("the compositor did not answer within {0:?}")]
    Timeout(Duration),
    /// Local I/O failed (shared-memory buffer, output file).
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// PNG encoding failed.
    #[error("PNG encoding failed: {0}")]
    Png(String),
}

/// The trusted capture socket for this environment: `$XDG_RUNTIME_DIR` (or the Trellis
/// fallback) joined with the capture name of `$WAYLAND_DISPLAY` (default
/// [`DEFAULT_WAYLAND_DISPLAY`]).
///
/// # Errors
/// [`ShotError::Io`] if the runtime directory cannot be determined or the display name is
/// not a valid socket name.
pub fn default_capture_socket() -> Result<PathBuf, ShotError> {
    let display = std::env::var("WAYLAND_DISPLAY")
        .ok()
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_WAYLAND_DISPLAY.to_owned());
    let runtime = trellis_proto::runtime_paths::runtime_base_dir()?;
    trellis_proto::capture::capture_socket_path(&runtime, &display).ok_or_else(|| {
        ShotError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("WAYLAND_DISPLAY {display:?} has no capture socket name"),
        ))
    })
}

/// Converts a `wl_shm` ARGB8888/XRGB8888 buffer (`B, G, R, A|X` bytes) to tight RGBA rows.
///
/// With `opaque` (XRGB8888) the fourth byte is ignored and alpha is `0xff`. Returns `None` if
/// `bytes` is too short for `height` rows of `stride` bytes, or a row does not fit `stride`.
#[must_use]
pub fn shm_to_rgba(
    bytes: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    opaque: bool,
) -> Option<Vec<u8>> {
    let row_bytes = usize::try_from(width).ok()?.checked_mul(4)?;
    if stride < row_bytes {
        return None;
    }
    let rows = usize::try_from(height).ok()?;
    let mut rgba = Vec::with_capacity(row_bytes.checked_mul(rows)?);
    for row in 0..rows {
        let start = row.checked_mul(stride)?;
        let line = bytes.get(start..start.checked_add(row_bytes)?)?;
        for &[b, g, r, a] in line.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[r, g, b, if opaque { 0xff } else { a }]);
        }
    }
    Some(rgba)
}

/// Encodes `image` as an 8-bit RGBA PNG into `writer`.
///
/// # Errors
/// [`ShotError::Png`] if encoding or writing fails.
pub fn write_png<W: Write>(image: &Image, writer: W) -> Result<(), ShotError> {
    let mut encoder = png::Encoder::new(writer, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder
        .write_header()
        .map_err(|e| ShotError::Png(e.to_string()))?;
    png_writer
        .write_image_data(&image.rgba)
        .map_err(|e| ShotError::Png(e.to_string()))?;
    png_writer
        .finish()
        .map_err(|e| ShotError::Png(e.to_string()))
}

/// Captures `target` through the trusted capture socket at `socket`.
///
/// # Errors
/// See [`ShotError`]. A refusal by the compositor (blackout, lock) is [`ShotError::Refused`].
pub fn capture(
    socket: &Path,
    target: &Target,
    options: CaptureOptions,
) -> Result<Image, ShotError> {
    let stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ShotError::NoCaptureSocket(socket.to_path_buf()));
        }
        Err(source) => {
            return Err(ShotError::Connect {
                path: socket.to_path_buf(),
                source,
            });
        }
    };
    let conn = Connection::from_socket(stream).map_err(|e| ShotError::Wayland(e.to_string()))?;
    let mut client = Client {
        conn: conn.clone(),
        queue: conn.new_event_queue(),
        state: State::default(),
        timeout: options.timeout,
    };
    let qh = client.queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    client.roundtrip()?;
    let manager = client
        .state
        .copy_manager
        .clone()
        .ok_or(ShotError::CaptureUnavailable)?;
    let shm = client
        .state
        .shm
        .clone()
        .ok_or(ShotError::CaptureUnavailable)?;
    // Second roundtrip: output names and the window list arrive after binding.
    client.roundtrip()?;

    let source = match target {
        Target::Window(id) => match client.window_source(*id)? {
            Some(source) => source,
            None => {
                // An empty or stale list also happens during blackout or while locked; tell
                // those apart from a wrong id by asking for an output session.
                return Err(if client.output_capture_refused()? {
                    ShotError::Refused
                } else {
                    ShotError::NoSuchWindow(*id)
                });
            }
        },
        Target::Output(name) => client.output_source(name.as_deref())?,
    };
    let options_bits = if options.paint_cursor {
        ext_image_copy_capture_manager_v1::Options::PaintCursors
    } else {
        ext_image_copy_capture_manager_v1::Options::empty()
    };
    client.state.session = SessionEvents::default();
    let session = manager.create_session(&source, options_bits, &qh, ());
    let result = client.capture_frames(&session, &shm);
    session.destroy();
    source.destroy();
    let _ = conn.flush();
    result
}

/// Session constraint events.
#[derive(Debug, Default)]
struct SessionEvents {
    formats: Vec<wl_shm::Format>,
    size: Option<(u32, u32)>,
    done: bool,
    stopped: bool,
}

/// Frame outcome events.
#[derive(Debug, Default)]
struct FrameEvents {
    ready: bool,
    failed: Option<WEnum<FailureReason>>,
}

#[derive(Debug, Default)]
struct State {
    shm: Option<wl_shm::WlShm>,
    copy_manager: Option<ExtImageCopyCaptureManagerV1>,
    output_sources: Option<ExtOutputImageCaptureSourceManagerV1>,
    toplevel_sources: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    toplevel_list: Option<ExtForeignToplevelListV1>,
    outputs: Vec<(wl_output::WlOutput, Option<String>)>,
    toplevels: Vec<(ExtForeignToplevelHandleV1, Option<String>)>,
    session: SessionEvents,
    frame: FrameEvents,
}

struct Client {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    timeout: Duration,
}

impl Client {
    fn roundtrip(&mut self) -> Result<(), ShotError> {
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let qh = self.queue.handle();
        let _cb = self.conn.display().sync(&qh, std::sync::Arc::clone(&done));
        self.dispatch_until(|_| done.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Dispatches events until `cond` holds, bounded by `self.timeout`.
    fn dispatch_until(&mut self, cond: impl Fn(&State) -> bool) -> Result<(), ShotError> {
        let deadline = Instant::now() + self.timeout;
        loop {
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(|e| ShotError::Wayland(e.to_string()))?;
            if cond(&self.state) {
                return Ok(());
            }
            self.conn
                .flush()
                .map_err(|e| ShotError::Wayland(e.to_string()))?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ShotError::Timeout(self.timeout));
            }
            let Some(guard) = self.queue.prepare_read() else {
                continue;
            };
            let timespec = rustix::event::Timespec {
                tv_sec: i64::try_from(remaining.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: i64::from(remaining.subsec_nanos()),
            };
            let ready = {
                let fd = guard.connection_fd();
                let mut fds = [rustix::event::PollFd::new(
                    &fd,
                    rustix::event::PollFlags::IN,
                )];
                match rustix::event::poll(&mut fds, Some(&timespec)) {
                    Ok(n) => n > 0,
                    Err(rustix::io::Errno::INTR) => false,
                    Err(e) => return Err(ShotError::Io(e.into())),
                }
            };
            if ready {
                // `WouldBlock` after a ready poll means the read queued nothing for this
                // queue (say, only a `delete_id`): poll again, as wayland-client's own
                // `blocking_read` does. It is not a failure.
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(e))
                        if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(ShotError::Wayland(e.to_string())),
                }
            }
        }
    }

    fn window_source(&self, id: u64) -> Result<Option<ExtImageCaptureSourceV1>, ShotError> {
        let manager = self
            .state
            .toplevel_sources
            .clone()
            .ok_or(ShotError::CaptureUnavailable)?;
        let handle = self.state.toplevels.iter().find_map(|(handle, ident)| {
            let (window_id, _generation) =
                trellis_proto::capture::parse_toplevel_identifier(ident.as_deref()?)?;
            (window_id == id).then(|| handle.clone())
        });
        let qh = self.queue.handle();
        Ok(handle.map(|h| manager.create_source(&h, &qh, ())))
    }

    fn output_source(&self, name: Option<&str>) -> Result<ExtImageCaptureSourceV1, ShotError> {
        let manager = self
            .state
            .output_sources
            .clone()
            .ok_or(ShotError::CaptureUnavailable)?;
        let output = match name {
            Some(name) => self
                .state
                .outputs
                .iter()
                .find(|(_, n)| n.as_deref() == Some(name))
                .map(|(o, _)| o.clone())
                .ok_or_else(|| ShotError::NoSuchOutput(name.to_owned()))?,
            None => self
                .state
                .outputs
                .first()
                .map(|(o, _)| o.clone())
                .ok_or(ShotError::NoOutputs)?,
        };
        Ok(manager.create_source(&output, &self.queue.handle(), ()))
    }

    /// Whether the compositor stops an output session at once (blackout or lock).
    fn output_capture_refused(&mut self) -> Result<bool, ShotError> {
        let Some(manager) = self.state.copy_manager.clone() else {
            return Ok(false);
        };
        let Ok(source) = self.output_source(None) else {
            return Ok(false);
        };
        self.state.session = SessionEvents::default();
        let session = manager.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::empty(),
            &self.queue.handle(),
            (),
        );
        self.dispatch_until(|s| s.session.done || s.session.stopped)?;
        let refused = self.state.session.stopped;
        session.destroy();
        source.destroy();
        Ok(refused)
    }

    fn capture_frames(
        &mut self,
        session: &ExtImageCopyCaptureSessionV1,
        shm: &wl_shm::WlShm,
    ) -> Result<Image, ShotError> {
        for _attempt in 0..MAX_ATTEMPTS {
            self.dispatch_until(|s| s.session.done || s.session.stopped)?;
            if self.state.session.stopped {
                return Err(ShotError::Refused);
            }
            let (width, height) = self
                .state
                .session
                .size
                .ok_or_else(|| ShotError::Failed("no buffer size advertised".into()))?;
            let format = [wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888]
                .into_iter()
                .find(|f| self.state.session.formats.contains(f))
                .ok_or_else(|| ShotError::Failed("no usable wl_shm format offered".into()))?;
            // Constraints sent from now on are a fresh batch.
            self.state.session.done = false;
            self.state.session.formats.clear();
            // `None`: the constraints changed (new ones are on their way); try again.
            if let Some(image) = self.capture_one(session, shm, (width, height), format)? {
                return Ok(image);
            }
        }
        Err(ShotError::Failed(
            "the source kept changing size during capture".into(),
        ))
    }

    /// One frame. `Ok(None)` means "constraints changed, retry".
    fn capture_one(
        &mut self,
        session: &ExtImageCopyCaptureSessionV1,
        shm: &wl_shm::WlShm,
        (width, height): (u32, u32),
        format: wl_shm::Format,
    ) -> Result<Option<Image>, ShotError> {
        let too_large = || ShotError::Failed(format!("{width}x{height} is too large"));
        let stride = width.checked_mul(4).ok_or_else(too_large)?;
        let len = stride.checked_mul(height).ok_or_else(too_large)?;
        let stride_i32 = i32::try_from(stride).map_err(|_| too_large())?;
        let len_i32 = i32::try_from(len).map_err(|_| too_large())?;
        let (w_i32, h_i32) = (
            i32::try_from(width).map_err(|_| too_large())?,
            i32::try_from(height).map_err(|_| too_large())?,
        );
        let fd = rustix::fs::memfd_create("trellis-shot", rustix::fs::MemfdFlags::CLOEXEC)
            .map_err(std::io::Error::from)?;
        let file = File::from(fd);
        file.set_len(u64::from(len))?;
        let qh = self.queue.handle();
        let pool = shm.create_pool(file.as_fd(), len_i32, &qh, ());
        let buffer = pool.create_buffer(0, w_i32, h_i32, stride_i32, format, &qh, ());
        pool.destroy();

        self.state.frame = FrameEvents::default();
        let frame = session.create_frame(&qh, ());
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, w_i32, h_i32);
        frame.capture();
        let waited = self.dispatch_until(|s| s.frame.ready || s.frame.failed.is_some());
        frame.destroy();
        buffer.destroy();
        waited?;
        match self.state.frame.failed {
            None => {}
            Some(WEnum::Value(FailureReason::BufferConstraints)) => return Ok(None),
            Some(WEnum::Value(FailureReason::Stopped)) => return Err(ShotError::Refused),
            Some(reason) => return Err(ShotError::Failed(format!("{reason:?}"))),
        }
        let mut bytes = vec![0_u8; usize::try_from(len).map_err(|_| too_large())?];
        file.read_exact_at(&mut bytes, 0)?;
        let opaque = format == wl_shm::Format::Xrgb8888;
        let rgba = shm_to_rgba(
            &bytes,
            width,
            height,
            usize::try_from(stride).map_err(|_| too_large())?,
            opaque,
        )
        .ok_or_else(|| ShotError::Failed("captured buffer is truncated".into()))?;
        Ok(Some(Image {
            width,
            height,
            rgba,
        }))
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "wl_output" => {
                    let output = registry.bind(name, version.clamp(1, 4), qh, ());
                    state.outputs.push((output, None));
                }
                "ext_image_copy_capture_manager_v1" => {
                    state.copy_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_output_image_capture_source_manager_v1" => {
                    state.output_sources = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_foreign_toplevel_image_capture_source_manager_v1" => {
                    state.toplevel_sources = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_foreign_toplevel_list_v1" => {
                    state.toplevel_list = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(entry) = state.outputs.iter_mut().find(|(o, _)| o == output)
        {
            entry.1 = Some(name);
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            state.toplevels.push((toplevel, None));
        }
    }

    event_created_child!(State, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                if let Some(entry) = state.toplevels.iter_mut().find(|(h, _)| h == handle) {
                    entry.1 = Some(identifier);
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                state.toplevels.retain(|(h, _)| h != handle);
                handle.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                state.session.size = Some((width, height));
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat {
                format: WEnum::Value(format),
            } => state.session.formats.push(format),
            ext_image_copy_capture_session_v1::Event::Done => state.session.done = true,
            ext_image_copy_capture_session_v1::Event::Stopped => state.session.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Ready => state.frame.ready = true,
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                state.frame.failed = Some(reason);
            }
            _ => {}
        }
    }
}

impl
    Dispatch<
        wayland_client::protocol::wl_callback::WlCallback,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    > for State
{
    fn event(
        _: &mut Self,
        _: &wayland_client::protocol::wl_callback::WlCallback,
        event: wayland_client::protocol::wl_callback::Event,
        done: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(
            event,
            wayland_client::protocol::wl_callback::Event::Done { .. }
        ) {
            done.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

macro_rules! ignore_events {
    ($($ty:ty),* $(,)?) => {$(
        impl Dispatch<$ty, ()> for State {
            fn event(_: &mut Self, _: &$ty, _: <$ty as wayland_client::Proxy>::Event, (): &(),
                     _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    ExtImageCopyCaptureManagerV1,
    ExtOutputImageCaptureSourceManagerV1,
    ExtForeignToplevelImageCaptureSourceManagerV1,
    ExtImageCaptureSourceV1,
);

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn shm_rows_convert_to_rgba_honoring_stride_and_x() -> TestResult {
        // 2x2, stride 12 (4 bytes of padding per row).
        let bytes = [
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0xee, 0xee, 0xee, 0xee, //
            0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0xee, 0xee, 0xee, 0xee,
        ];
        let rgba = shm_to_rgba(&bytes, 2, 2, 12, false).ok_or("convert")?;
        assert_eq!(
            rgba,
            vec![
                0x03, 0x02, 0x01, 0x04, 0x07, 0x06, 0x05, 0x08, //
                0x13, 0x12, 0x11, 0x14, 0x17, 0x16, 0x15, 0x18,
            ]
        );
        let opaque = shm_to_rgba(&bytes, 2, 2, 12, true).ok_or("convert")?;
        assert_eq!(opaque.get(3), Some(&0xff));
        assert_eq!(opaque.get(15), Some(&0xff));
        assert_eq!(opaque.first(), Some(&0x03));
        // Too short, or a stride smaller than a row.
        assert_eq!(
            shm_to_rgba(bytes.get(..19).ok_or("slice")?, 2, 2, 12, false),
            None
        );
        assert!(shm_to_rgba(bytes.get(..20).ok_or("slice")?, 2, 2, 12, false).is_some());
        assert_eq!(shm_to_rgba(&bytes, 2, 2, 7, false), None);
        assert!(shm_to_rgba(&bytes, 2, 2, 8, false).is_some());
        Ok(())
    }

    #[test]
    fn pixels_are_looked_up_in_bounds_only() {
        let image = Image {
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };
        assert_eq!(image.pixel(0, 0), Some([1, 2, 3, 4]));
        assert_eq!(image.pixel(1, 0), Some([5, 6, 7, 8]));
        assert_eq!(image.pixel(2, 0), None);
        assert_eq!(image.pixel(0, 1), None);
    }

    #[test]
    fn png_round_trips() -> TestResult {
        let image = Image {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 128],
        };
        let mut out = Vec::new();
        write_png(&image, &mut out)?;
        let decoder = png::Decoder::new(std::io::Cursor::new(out));
        let mut reader = decoder.read_info()?;
        let mut buf = vec![0; reader.output_buffer_size().ok_or("size")?];
        let info = reader.next_frame(&mut buf)?;
        assert_eq!((info.width, info.height), (2, 1));
        assert_eq!(buf.get(..info.buffer_size()), Some(image.rgba.as_slice()));
        // Mismatched data length is an error, not a panic.
        let bad = Image {
            width: 2,
            height: 2,
            rgba: vec![0; 4],
        };
        assert!(write_png(&bad, Vec::new()).is_err());
        Ok(())
    }

    #[test]
    fn missing_socket_is_reported_as_no_session() {
        let path =
            std::env::temp_dir().join(format!("trellis-shot-absent-{}.sock", std::process::id()));
        assert!(matches!(
            capture(&path, &Target::Output(None), CaptureOptions::default()),
            Err(ShotError::NoCaptureSocket(p)) if p == path
        ));
    }
}
