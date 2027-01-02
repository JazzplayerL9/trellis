//! A window over the screen that a small program shows until it is done: one surface, one keyboard,
//! one pointer, one event loop.
//!
//! What it shows and what keys do is an [`Overlay`]. Used by the list of shortcuts
//! ([`crate::key_sheet`]) and the editor for zones ([`crate::zone_editor`]).
//!
//! The next picture is drawn when the compositor has shown the last one, so a pointer that moves
//! faster than the screen costs no more than one picture each time.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{EventLoop, LoopHandle};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{
    wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface,
};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, QueueHandle, WEnum};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm, registry_handlers,
};
use thiserror::Error;

use crate::chat::handlers::axis_lines;
use crate::chat::keyboard::Keyboard;
use crate::chat::keys::{Command, Mods};
use crate::layer_shell::MAX_BUFFER_SCALE;
use crate::lock_screen::load_user_config_or_default;
use crate::text::TextRenderer;
use crate::theme::ResolvedTheme;

/// Draw again after this time even if the compositor has not said that it showed the last picture.
const SHOWN_LIMIT: Duration = Duration::from_millis(100);

/// Why the window could not be shown.
#[derive(Debug, Error)]
pub enum OverlayError {
    /// Connecting to the compositor, or something it lacks.
    #[error("connecting to Wayland: {0}")]
    Connect(String),
    /// The event loop, the connection or a buffer broke.
    #[error("the window's event loop: {0}")]
    Loop(String),
}

/// What of the screen the window covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Covers {
    /// All of it.
    Screen,
    /// What the bar leaves to windows.
    WorkArea,
}

/// What happens after an [`Overlay`] was told something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Then {
    /// Nothing.
    Stay,
    /// It is drawn again.
    Draw,
    /// The window closes.
    Close,
}

impl Then {
    /// [`Self::Draw`] if something changed.
    #[must_use]
    pub const fn draw_if(changed: bool) -> Self {
        if changed { Self::Draw } else { Self::Stay }
    }
}

/// Something the pointer did. Points are in buffer pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerDid {
    /// It is here now.
    Move((f64, f64)),
    /// This button went down.
    Press((f64, f64), u32),
    /// This button went up.
    Release((f64, f64), u32),
    /// The wheel or a touchpad moved by this many lines, down if positive.
    Scroll(f64),
}

/// How things look on the screen it is on.
#[derive(Debug)]
pub struct Look {
    /// Buffer pixels for one logical pixel.
    pub scale: u32,
    /// The border of the user's windows, in logical pixels, at least 1.
    pub border: u32,
    /// The colors.
    pub theme: ResolvedTheme,
    /// The font.
    pub text: Arc<TextRenderer>,
}

/// What a window shows and does.
pub trait Overlay {
    /// A key was pressed, or repeats.
    fn key(&mut self, command: &Command, mods: Mods, look: &Look) -> Then;

    /// The pointer did something on the window.
    fn pointer(&mut self, did: PointerDid, look: &Look) -> Then;

    /// The window has another size or scale; the next thing is [`Self::draw`].
    fn resized(&mut self) {}

    /// Draws over all of `pixels` (`Argb8888`, `size` in pixels).
    fn draw(&mut self, pixels: &mut [u8], size: (u32, u32), look: &Look);
}

struct App<W> {
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    layer: LayerSurface,
    pool: Option<SlotPool>,
    handle: LoopHandle<'static, Self>,
    queue: QueueHandle<Self>,
    keyboard: Keyboard,
    keyboard_device: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    /// The surface's size in logical pixels, once the compositor gave it.
    size: Option<(u32, u32)>,
    dirty: bool,
    /// When the last picture was handed over, until it was shown.
    handed_over: Option<Instant>,
    exit: bool,
    look: Look,
    shown: W,
}

impl<W: Overlay + 'static> App<W> {
    fn key_pressed(&mut self, code: u32) {
        let Some(command) = self.keyboard.command(code) else {
            return;
        };
        if let Some((press, delay, interval)) = self.keyboard.pressed(code, &command) {
            let repeat = move |_, (): &mut (), app: &mut Self| {
                let Some(code) = app.keyboard.repeating(press) else {
                    return TimeoutAction::Drop;
                };
                if let Some(command) = app.keyboard.command(code) {
                    app.perform(code, &command);
                }
                TimeoutAction::ToDuration(interval)
            };
            // Without the timer a held key counts once.
            let _ = self
                .handle
                .insert_source(Timer::from_duration(delay), repeat);
        }
        self.perform(code, &command);
    }

    fn perform(&mut self, code: u32, command: &Command) {
        let mods = self.keyboard.sym(code).map(|(_, mods)| mods);
        let then = self
            .shown
            .key(command, mods.unwrap_or_default(), &self.look);
        self.follow(then);
    }

    fn pointer_did(&mut self, did: PointerDid) {
        let then = self.shown.pointer(did, &self.look);
        self.follow(then);
    }

    const fn follow(&mut self, then: Then) {
        match then {
            Then::Stay => {}
            Then::Draw => self.dirty = true,
            Then::Close => self.exit = true,
        }
    }

    fn resized(&mut self) {
        self.shown.resized();
        self.dirty = true;
    }

    /// Whether to wait before the next picture is drawn, and how long at most.
    fn wait(&self) -> Option<Duration> {
        let left = SHOWN_LIMIT.checked_sub(self.handed_over?.elapsed())?;
        (!left.is_zero()).then_some(left)
    }

    fn draw(&mut self) -> Result<(), String> {
        let Some(size) = self.size else {
            return Ok(());
        };
        self.dirty = false;
        let pixels = |side: u32| side.max(1).saturating_mul(self.look.scale);
        let (width, height) = (pixels(size.0), pixels(size.1));
        let int = |value: u32| i32::try_from(value).map_err(|err| err.to_string());
        let (wide, high) = (int(width)?, int(height)?);
        let stride = int(width.saturating_mul(4))?;
        let bytes = u64::from(width)
            .saturating_mul(u64::from(height))
            .saturating_mul(4);
        let bytes = usize::try_from(bytes).map_err(|err| err.to_string())?;
        if self.pool.is_none() {
            self.pool = Some(SlotPool::new(bytes, &self.shm).map_err(|err| err.to_string())?);
        }
        let Some(pool) = &mut self.pool else {
            return Ok(());
        };
        let (buffer, canvas) = pool
            .create_buffer(wide, high, stride, wl_shm::Format::Argb8888)
            .map_err(|err| err.to_string())?;
        self.shown.draw(canvas, (width, height), &self.look);
        let surface = self.layer.wl_surface();
        surface.set_buffer_scale(int(self.look.scale)?);
        surface.damage_buffer(0, 0, wide, high);
        surface.frame(&self.queue, surface.clone());
        buffer.attach_to(surface).map_err(|err| err.to_string())?;
        self.layer.commit();
        self.handed_over = Some(Instant::now());
        Ok(())
    }
}

/// Shows `overlay` until it says [`Then::Close`] or the compositor closes it, and gives it back.
/// `namespace` is the name of the surface.
///
/// # Errors
/// [`OverlayError`] if the window cannot start or loses the compositor.
pub fn run<W: Overlay + 'static>(
    wayland_socket: Option<&Path>,
    namespace: &str,
    covers: Covers,
    overlay: W,
) -> Result<W, OverlayError> {
    let mut event_loop: EventLoop<'static, App<W>> =
        EventLoop::try_new().map_err(|err| OverlayError::Loop(err.to_string()))?;
    let mut app = connect(wayland_socket, &event_loop, namespace, covers, overlay)?;
    while !app.exit {
        let wait = app.wait().filter(|_| app.dirty);
        if app.dirty && wait.is_none() {
            app.draw().map_err(OverlayError::Loop)?;
        }
        event_loop
            .dispatch(wait, &mut app)
            .map_err(|err| OverlayError::Loop(err.to_string()))?;
    }
    Ok(app.shown)
}

fn connect<W: Overlay + 'static>(
    wayland_socket: Option<&Path>,
    event_loop: &EventLoop<'static, App<W>>,
    namespace: &str,
    covers: Covers,
    shown: W,
) -> Result<App<W>, OverlayError> {
    let failed = |err: &dyn std::fmt::Display| OverlayError::Connect(err.to_string());
    let conn = crate::wayland_connect::connect(wayland_socket).map_err(OverlayError::Connect)?;
    let (globals, mut queue) = registry_queue_init::<App<W>>(&conn).map_err(|err| failed(&err))?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|err| failed(&err))?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|err| failed(&err))?;
    let layer = layer_shell.create_layer_surface(
        &qh,
        compositor.create_surface(&qh),
        Layer::Overlay,
        Some(namespace),
        None,
    );
    layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
    layer.set_exclusive_zone(match covers {
        Covers::Screen => -1,
        Covers::WorkArea => 0,
    });
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    let config = load_user_config_or_default();
    let mut app = App {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        shm: Shm::bind(&globals, &qh).map_err(|err| failed(&err))?,
        layer,
        pool: None,
        handle: event_loop.handle(),
        queue: qh,
        keyboard: Keyboard::default(),
        keyboard_device: None,
        pointer: None,
        size: None,
        dirty: false,
        handed_over: None,
        exit: false,
        look: Look {
            scale: 1,
            border: u32::from(config.theme.border_px).max(1),
            theme: ResolvedTheme::current(&config.theme),
            text: TextRenderer::system(&config.theme.font_family),
        },
        shown,
    };
    // Seat, output and scale first, so the first frame is right.
    for _ in 0..2 {
        queue.roundtrip(&mut app).map_err(|err| failed(&err))?;
    }
    let scale = app
        .output_state
        .outputs()
        .filter_map(|output| Some(app.output_state.info(&output)?.scale_factor))
        .max();
    app.look.scale = buffer_scale(scale.unwrap_or(1));
    app.layer.commit();
    WaylandSource::new(conn, queue)
        .insert(event_loop.handle())
        .map_err(|err| OverlayError::Loop(err.to_string()))?;
    Ok(app)
}

fn buffer_scale(factor: i32) -> u32 {
    u32::try_from(factor)
        .unwrap_or(1)
        .clamp(1, MAX_BUFFER_SCALE)
}

impl<W: Overlay + 'static> CompositorHandler for App<W> {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        factor: i32,
    ) {
        let scale = buffer_scale(factor);
        if scale != self.look.scale {
            self.look.scale = scale;
            self.resized();
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.handed_over = None;
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl<W: Overlay + 'static> LayerShellHandler for App<W> {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if self.size.replace(configure.new_size) == Some(configure.new_size) {
            self.dirty = true;
        } else {
            self.resized();
        }
    }
}

impl<W: Overlay + 'static> OutputHandler for App<W> {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl<W: Overlay + 'static> ShmHandler for App<W> {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl<W: Overlay + 'static> SeatHandler for App<W> {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Keyboard if self.keyboard_device.is_none() => {
                self.keyboard_device = Some(seat.get_keyboard(qh, ()));
            }
            Capability::Pointer if self.pointer.is_none() => {
                self.pointer = self.seat_state.get_pointer(qh, &seat).ok();
            }
            _ => {}
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Keyboard => {
                self.keyboard.release_all();
                if let Some(keyboard) = self.keyboard_device.take() {
                    keyboard.release();
                }
            }
            Capability::Pointer => {
                if let Some(pointer) = self.pointer.take() {
                    pointer.release();
                }
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl<W: Overlay + 'static> Dispatch<wl_keyboard::WlKeyboard, ()> for App<W> {
    fn event(
        app: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => app.keyboard.load_keymap(fd, size),
            wl_keyboard::Event::Leave { .. } => app.keyboard.release_all(),
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => app
                .keyboard
                .set_modifiers(mods_depressed, mods_latched, mods_locked, group),
            wl_keyboard::Event::RepeatInfo { rate, delay } => app.keyboard.set_repeat(rate, delay),
            // Keys already down when the window gets the keyboard come with `Enter` and count
            // for nothing.
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => app.key_pressed(key),
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Released),
                ..
            } => app.keyboard.released(key),
            _ => {}
        }
    }
}

impl<W: Overlay + 'static> PointerHandler for App<W> {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            let scale = f64::from(self.look.scale);
            let at = (event.position.0 * scale, event.position.1 * scale);
            match &event.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                    self.pointer_did(PointerDid::Move(at));
                }
                PointerEventKind::Press { button, .. } => {
                    self.pointer_did(PointerDid::Press(at, *button));
                }
                PointerEventKind::Release { button, .. } => {
                    self.pointer_did(PointerDid::Release(at, *button));
                }
                PointerEventKind::Axis { vertical, .. } => {
                    self.pointer_did(PointerDid::Scroll(axis_lines(vertical)));
                }
                PointerEventKind::Leave { .. } => {}
            }
        }
    }
}

impl<W: Overlay + 'static> ProvidesRegistryState for App<W> {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(@<W: Overlay + 'static> App<W>);
delegate_output!(@<W: Overlay + 'static> App<W>);
delegate_shm!(@<W: Overlay + 'static> App<W>);
delegate_seat!(@<W: Overlay + 'static> App<W>);
delegate_pointer!(@<W: Overlay + 'static> App<W>);
delegate_layer!(@<W: Overlay + 'static> App<W>);
delegate_registry!(@<W: Overlay + 'static> App<W>);
