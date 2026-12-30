//! The window's process: shows what the keeper sends, sends back what the user chose, and
//! ends when the keeper closes the socket. It holds no rules; see [`super::model`] and
//! [`super::view`].

use std::io::{ErrorKind, Read as _, Write as _};
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::generic::Generic;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{
    EventLoop, Interest, LoopHandle, Mode, PostAction,
};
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
use trellis_proto::clipboard_list::{CLIPBOARD_LIST_NAMESPACE, FromWindow, Incoming};

use super::model::Model;
use super::view::{Fonts, Hit, Screen, View};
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
pub enum ClipboardListError {
    /// Nobody handed over a socket to the keeper.
    #[error("the clipboard list comes from trellis-clip: press Super+V in a Trellis session")]
    NoList,
    /// Nobody handed over a connection to the compositor.
    #[error("the clipboard list is started by trellis-comp, which connects it to itself")]
    NoConnection,
    /// Connecting to the compositor, or something it lacks.
    #[error("connecting to Wayland: {0}")]
    Connect(String),
    /// The event loop, the connection or a buffer broke.
    #[error("the clipboard list's event loop: {0}")]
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
    mono: Arc<TextRenderer>,
    /// The socket to the keeper; `None` for a window that only says a sentence.
    keeper: Option<UnixStream>,
    /// Something was chosen that ends the list: nothing more is asked for, and the keeper
    /// closes the socket when it is done.
    chosen: bool,
    /// Where the pointer was when the shortcut was pressed, logical.
    pointer_at: (u32, u32),
}

impl App {
    fn key_pressed(&mut self, code: u32) {
        let shift = self.keyboard.sym(code).is_some_and(|(_, mods)| mods.shift);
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
        if shift && matches!(command, Command::Delete(Motion::Right)) {
            let all = self.model.clear();
            self.say(all);
            return;
        }
        self.perform(&command);
    }

    fn perform(&mut self, command: &Command) {
        let page = self.view.as_ref().map_or(1, View::page);
        let page = isize::try_from(page).unwrap_or(1);
        let said = match command {
            Command::Close => {
                self.exit = true;
                return;
            }
            Command::Send if self.keeper.is_none() => {
                self.exit = true;
                return;
            }
            Command::Send => self.model.take(),
            Command::Insert(text) => self.model.insert(text),
            // `Delete` is for the entries, `Backspace` for what was typed.
            Command::Delete(Motion::Right) => self.model.remove(),
            Command::Delete(motion) => self.model.delete(matches!(motion, Motion::WordLeft)),
            Command::Up => self.model.step(-1),
            Command::Down => self.model.step(1),
            Command::Page(true) => self.model.step(page.saturating_neg()),
            Command::Page(false) => self.model.step(page),
            Command::Edge(true) | Command::Move(Motion::LineStart) => self.model.go_to(0),
            Command::Edge(false) | Command::Move(Motion::LineEnd) => self.model.go_to(usize::MAX),
            _ => return,
        };
        self.say(said);
    }

    /// Tells the keeper, and shows where the user is now.
    fn say(&mut self, said: Option<FromWindow>) {
        if let Some(said) = said.filter(|_| !self.chosen) {
            self.chosen = matches!(said, FromWindow::Take(_) | FromWindow::Clear);
            let sent = self.keeper.as_ref().map(|mut keeper| {
                // A few bytes; a keeper that does not take them is not there any more.
                keeper.write_all(&said.to_bytes())
            });
            self.exit |= !matches!(sent, Some(Ok(())));
        }
        self.follow();
    }

    fn follow(&mut self) {
        if let Some(view) = &mut self.view {
            view.follow(&self.model);
        }
        self.dirty = true;
    }

    /// Reads what the keeper sent. Its end of the socket closed is the end of the window.
    fn hear(&mut self, mut keeper: &UnixStream, incoming: &mut Incoming) {
        let mut some = [0_u8; 16 * 1024];
        loop {
            match keeper.read(&mut some) {
                Ok(0) => self.exit = true,
                Ok(count) => {
                    incoming.push(some.get(..count).unwrap_or_default());
                    continue;
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                Err(_) => self.exit = true,
            }
            break;
        }
        loop {
            match incoming.next_to_window() {
                Ok(Some(said)) => {
                    // The panel is as large as the first list needs, and stays like that.
                    let _ = self.model.hear(said);
                    self.follow();
                }
                Ok(None) => return,
                Err(_) => {
                    self.exit = true;
                    return;
                }
            }
        }
    }

    fn wheel(&mut self, lines: f64) {
        self.scrolled += lines;
        let whole = self.scrolled.trunc();
        self.scrolled -= whole;
        // A cast saturates, and a turn of the wheel is a few rows.
        #[allow(clippy::cast_possible_truncation)]
        let said = self.model.step(whole as isize);
        self.say(said);
    }

    fn clicked(&mut self, (x, y): (f64, f64)) {
        let at = (x * f64::from(self.scale), y * f64::from(self.scale));
        let Some(view) = &self.view else {
            return;
        };
        let said = match view.hit(at) {
            Hit::Outside => {
                self.exit = true;
                return;
            }
            Hit::Panel => return,
            Hit::Clear => self.model.clear(),
            Hit::Entry(id) => self.model.take_this(id),
        };
        self.say(said);
    }

    /// Lays out again for another size or scale.
    fn resized(&mut self) {
        self.view = None;
        self.dirty = true;
    }

    fn draw(&mut self) -> Result<(), String> {
        let Some(size) = self.size.filter(|_| self.model.is_ready()) else {
            // The first picture has the list in it.
            self.dirty = false;
            return Ok(());
        };
        self.dirty = false;
        let pixels = |side: u32| side.max(1).saturating_mul(self.scale);
        let (width, height) = (pixels(size.0), pixels(size.1));
        let fonts = Fonts {
            text: &self.text,
            mono: &self.mono,
        };
        let view = self.view.get_or_insert_with(|| {
            let (x, y) = self.pointer_at;
            let screen = Screen {
                size: (width, height),
                scale: self.scale,
                pointer: (x.saturating_mul(self.scale), y.saturating_mul(self.scale)),
            };
            View::new(screen, self.border, &self.theme, fonts, &self.model)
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
        view.draw(canvas, (width, height), &self.theme, fonts, &self.model);
        let surface = self.layer.wl_surface();
        surface.set_buffer_scale(int(self.scale)?);
        surface.damage_buffer(0, 0, wide, high);
        buffer.attach_to(surface).map_err(|err| err.to_string())?;
        self.layer.commit();
        Ok(())
    }
}

/// The socket to the keeper: standard input, moved to a descriptor that no program started
/// from here (`fc-match`) inherits.
fn keepers_socket() -> Option<UnixStream> {
    let input = std::io::stdin().as_fd().try_clone_to_owned().ok()?;
    let socket = UnixStream::from(input);
    // Fails for anything but a connected socket.
    socket.peer_addr().ok()?;
    let nothing = std::fs::File::open("/dev/null").ok()?;
    rustix::stdio::dup2_stdin(&nothing).ok()?;
    socket.set_nonblocking(true).ok()?;
    Some(socket)
}

/// Shows the list until something is chosen or it is closed. With `say`, it shows only that
/// sentence. `at` is where the pointer is, in logical pixels.
///
/// # Errors
/// [`ClipboardListError`] if there is no list, or the window cannot start or loses the
/// compositor.
pub fn run_clipboard_list(at: (u32, u32), say: Option<String>) -> Result<(), ClipboardListError> {
    let (model, keeper) = match say {
        Some(sentence) => (Model::saying(sentence), None),
        None => (
            Model::default(),
            Some(keepers_socket().ok_or(ClipboardListError::NoList)?),
        ),
    };
    let failed = |err: &dyn std::fmt::Display| ClipboardListError::Loop(err.to_string());
    let mut event_loop: EventLoop<'static, App> =
        EventLoop::try_new().map_err(|err| failed(&err))?;
    let mut app = connect(&event_loop, model)?;
    app.pointer_at = at;
    if let Some(keeper) = keeper {
        app.keeper = Some(keeper.try_clone().map_err(|err| failed(&err))?);
        let mut incoming = Incoming::default();
        let source = Generic::new(keeper, Interest::READ, Mode::Level);
        event_loop
            .handle()
            .insert_source(source, move |_, keeper, app| {
                app.hear(keeper, &mut incoming);
                Ok(PostAction::Continue)
            })
            .map_err(|err| failed(&err))?;
    }
    while !app.exit {
        if app.dirty {
            app.draw().map_err(ClipboardListError::Loop)?;
        }
        event_loop
            .dispatch(None, &mut app)
            .map_err(|err| failed(&err))?;
    }
    Ok(())
}

/// Connects on the socket that was handed over (`$WAYLAND_SOCKET`), and nowhere else: whoever
/// listens at a path could be anybody, and would see the list.
fn connect(event_loop: &EventLoop<'static, App>, model: Model) -> Result<App, ClipboardListError> {
    let failed = |err: &dyn std::fmt::Display| ClipboardListError::Connect(err.to_string());
    if std::env::var_os("WAYLAND_SOCKET").is_none() {
        return Err(ClipboardListError::NoConnection);
    }
    let conn = Connection::connect_to_env().map_err(|err| failed(&err))?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn).map_err(|err| failed(&err))?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|err| failed(&err))?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|err| failed(&err))?;
    let layer = layer_shell.create_layer_surface(
        &qh,
        compositor.create_surface(&qh),
        Layer::Overlay,
        Some(CLIPBOARD_LIST_NAMESPACE),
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
        mono: TextRenderer::system("monospace"),
        keeper: None,
        chosen: false,
        pointer_at: (0, 0),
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
        .map_err(|err| ClipboardListError::Loop(err.to_string()))?;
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
