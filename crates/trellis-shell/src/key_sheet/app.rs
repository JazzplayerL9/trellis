//! The window's process: reads the list, shows it, and ends when it is closed. It holds no
//! rules; see [`super::model`] and [`super::view`].

use std::io::{IsTerminal as _, Read as _};
use std::path::Path;
use std::sync::Arc;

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
use trellis_proto::key_sheet::{KEY_SHEET_NAMESPACE, KeySheet, MAX_SHEET_BYTES, decode};

use super::model::Model;
use super::view::View;
use crate::chat::editor::Motion;
use crate::chat::handlers::axis_lines;
use crate::chat::keyboard::Keyboard;
use crate::chat::keys::Command;
use crate::layer_shell::MAX_BUFFER_SCALE;
use crate::lock_screen::load_user_config_or_default;
use crate::text::TextRenderer;
use crate::theme::ResolvedTheme;

/// Why the window could not be shown.
#[derive(Debug, Error)]
pub enum KeySheetError {
    /// Nobody handed over a list.
    #[error("the list of shortcuts comes from trellis-comp: press Super+S in a Trellis session")]
    NoList,
    /// Connecting to the compositor, or something it lacks.
    #[error("connecting to Wayland: {0}")]
    Connect(String),
    /// The event loop, the connection or a buffer broke.
    #[error("the shortcut window's event loop: {0}")]
    Loop(String),
}

struct App {
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    layer: LayerSurface,
    pool: Option<SlotPool>,
    handle: LoopHandle<'static, Self>,
    keyboard: Keyboard,
    keyboard_device: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    /// Part of a row the wheel or touchpad has scrolled and that was not shown yet.
    scrolled: f64,
    scale: u32,
    /// The surface's size in logical pixels, once the compositor gave it.
    size: Option<(u32, u32)>,
    border: u32,
    dirty: bool,
    exit: bool,
    model: Model,
    view: Option<View>,
    theme: ResolvedTheme,
    text: Arc<TextRenderer>,
}

impl App {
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
                    app.perform(&command);
                }
                TimeoutAction::ToDuration(interval)
            };
            // Without the timer a held key counts once.
            let _ = self
                .handle
                .insert_source(Timer::from_duration(delay), repeat);
        }
        self.perform(&command);
    }

    fn perform(&mut self, command: &Command) {
        let page = self.view.as_ref().map_or(1, |view| view.metrics.visible);
        let page = isize::try_from(page).unwrap_or(1).max(2) - 1;
        match command {
            Command::Close => self.exit = true,
            Command::Insert(text) => {
                self.model.insert(text);
                self.filtered();
            }
            Command::Delete(motion) => {
                self.model.delete(matches!(motion, Motion::WordLeft));
                self.filtered();
            }
            Command::Up => self.scroll(-1),
            Command::Down => self.scroll(1),
            Command::Page(true) => self.scroll(-page),
            Command::Page(false) => self.scroll(page),
            Command::Edge(true) | Command::Move(Motion::LineStart) => self.scroll(isize::MIN),
            Command::Edge(false) | Command::Move(Motion::LineEnd) => self.scroll(isize::MAX),
            _ => {}
        }
    }

    fn filtered(&mut self) {
        if let Some(view) = &mut self.view {
            view.filtered(&self.text, &self.model);
        }
        self.dirty = true;
    }

    fn scroll(&mut self, rows: isize) {
        self.dirty |= self.view.as_mut().is_some_and(|view| view.scroll(rows));
    }

    fn wheel(&mut self, lines: f64) {
        self.scrolled += lines;
        let whole = self.scrolled.trunc();
        self.scrolled -= whole;
        // A cast saturates, and a turn of the wheel is a few rows.
        #[allow(clippy::cast_possible_truncation)]
        self.scroll(whole as isize);
    }

    fn clicked(&mut self, (x, y): (f64, f64)) {
        let at = (x * f64::from(self.scale), y * f64::from(self.scale));
        let on_panel = |view: &View| view.metrics.panel.contains(at);
        self.exit |= !self.view.as_ref().is_some_and(on_panel);
    }

    /// Lays out again for another size or scale.
    fn resized(&mut self) {
        self.view = None;
        self.dirty = true;
    }

    fn draw(&mut self) -> Result<(), String> {
        let Some(size) = self.size else {
            return Ok(());
        };
        self.dirty = false;
        let pixels = |side: u32| side.max(1).saturating_mul(self.scale);
        let (width, height) = (pixels(size.0), pixels(size.1));
        let view = self.view.get_or_insert_with(|| {
            View::new(
                (width, height),
                self.scale,
                self.border,
                &self.theme,
                &self.text,
                &self.model,
            )
        });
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
        view.draw(
            canvas,
            (width, height),
            &self.theme,
            &self.text,
            &self.model,
        );
        let surface = self.layer.wl_surface();
        surface.set_buffer_scale(int(self.scale)?);
        surface.damage_buffer(0, 0, wide, high);
        buffer.attach_to(surface).map_err(|err| err.to_string())?;
        self.layer.commit();
        Ok(())
    }
}

/// Reads the list the compositor wrote.
fn read_sheet() -> Option<KeySheet> {
    let input = std::io::stdin();
    if input.is_terminal() {
        return None;
    }
    // One byte more than allowed, so that a longer one is refused and not cut.
    let limit = u64::try_from(MAX_SHEET_BYTES).unwrap_or(u64::MAX) + 1;
    let mut json = String::new();
    input.lock().take(limit).read_to_string(&mut json).ok()?;
    decode(&json)
}

/// Shows the list on stdin until it is closed.
///
/// # Errors
/// [`KeySheetError`] if there is no list, or the window cannot start or loses the compositor.
pub fn run_key_sheet(wayland_socket: Option<&Path>) -> Result<(), KeySheetError> {
    let sheet = read_sheet().ok_or(KeySheetError::NoList)?;
    let mut event_loop: EventLoop<'static, App> =
        EventLoop::try_new().map_err(|err| KeySheetError::Loop(err.to_string()))?;
    let mut app = connect(wayland_socket, &event_loop, Model::new(sheet))?;
    while !app.exit {
        if app.dirty {
            app.draw().map_err(KeySheetError::Loop)?;
        }
        event_loop
            .dispatch(None, &mut app)
            .map_err(|err| KeySheetError::Loop(err.to_string()))?;
    }
    Ok(())
}

fn connect(
    wayland_socket: Option<&Path>,
    event_loop: &EventLoop<'static, App>,
    model: Model,
) -> Result<App, KeySheetError> {
    let failed = |err: &dyn std::fmt::Display| KeySheetError::Connect(err.to_string());
    let conn = crate::wayland_connect::connect(wayland_socket).map_err(KeySheetError::Connect)?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn).map_err(|err| failed(&err))?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|err| failed(&err))?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|err| failed(&err))?;
    let layer = layer_shell.create_layer_surface(
        &qh,
        compositor.create_surface(&qh),
        Layer::Overlay,
        Some(KEY_SHEET_NAMESPACE),
        None,
    );
    layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
    layer.set_exclusive_zone(-1);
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
        keyboard: Keyboard::default(),
        keyboard_device: None,
        pointer: None,
        scrolled: 0.0,
        scale: 1,
        size: None,
        border: u32::from(config.theme.border_px).max(1),
        dirty: false,
        exit: false,
        model,
        view: None,
        theme: ResolvedTheme::current(&config.theme),
        text: TextRenderer::system(&config.theme.font_family),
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
    app.scale = buffer_scale(scale.unwrap_or(1));
    app.layer.commit();
    WaylandSource::new(conn, queue)
        .insert(event_loop.handle())
        .map_err(|err| KeySheetError::Loop(err.to_string()))?;
    Ok(app)
}

fn buffer_scale(factor: i32) -> u32 {
    u32::try_from(factor)
        .unwrap_or(1)
        .clamp(1, MAX_BUFFER_SCALE)
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        factor: i32,
    ) {
        let scale = buffer_scale(factor);
        if scale != self.scale {
            self.scale = scale;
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

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}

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

impl LayerShellHandler for App {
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

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl SeatHandler for App {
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

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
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

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            match &event.kind {
                PointerEventKind::Press { .. } => self.clicked(event.position),
                PointerEventKind::Axis { vertical, .. } => self.wheel(axis_lines(vertical)),
                _ => {}
            }
        }
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_pointer!(App);
delegate_layer!(App);
delegate_registry!(App);
