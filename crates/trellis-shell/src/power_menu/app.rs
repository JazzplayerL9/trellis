//! The menu's process: one event loop over the Wayland connection and the compositor's lines on
//! stdin. It holds no rules; see [`super::model`].

use std::io::{BufRead as _, Read as _, Write as _};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::EventLoop;
use smithay_client_toolkit::reexports::calloop::channel;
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
    KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm, registry_handlers,
};
use thiserror::Error;
use trellis_proto::power_menu::{MAX_LINE_BYTES, MenuReply, POWER_MENU_NAMESPACE, decode, encode};

use super::model::{Effect, Input, Model};
use super::view::{Metrics, draw, width_for};
use crate::layer_shell::MAX_BUFFER_SCALE;
use crate::lock_screen::load_user_config_or_default;
use crate::text::TextRenderer;
use crate::theme::ResolvedTheme;

/// The left pointer button.
const BTN_LEFT: u32 = 0x110;

/// Clicks this soon after a page appeared were meant for what was there before it: the second
/// half of a double click on "Restart" must not answer the question that follows.
const CLICK_GRACE: Duration = Duration::from_millis(500);

/// Why the menu could not run.
#[derive(Debug, Error)]
pub enum PowerMenuError {
    /// Connecting to the compositor, or something it lacks.
    #[error("connecting to Wayland: {0}")]
    Connect(String),
    /// The event loop, the connection or the pipe broke.
    #[error("the power menu's event loop: {0}")]
    Loop(String),
}

struct App {
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    layer: LayerSurface,
    pool: Option<SlotPool>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    /// Where the pointer was last seen on the surface; `None` until it enters.
    pointer_at: Option<(f64, f64)>,
    /// When the page shown now appeared.
    page_since: Instant,
    scale: u32,
    /// The logical size asked for, and the one the compositor gave.
    asked: (u32, u32),
    given: Option<(u32, u32)>,
    dirty: bool,
    exit: bool,
    model: Model,
    metrics: Metrics,
    theme: ResolvedTheme,
    text: Arc<TextRenderer>,
}

impl App {
    fn act(&mut self, effect: &Effect) {
        self.dirty = true;
        match effect {
            Effect::None => {}
            Effect::Close => self.exit = true,
            Effect::Send(request) => {
                let sent = encode(request)
                    .map_err(std::io::Error::other)
                    .and_then(|line| {
                        let mut out = std::io::stdout().lock();
                        out.write_all(line.as_bytes())?;
                        out.flush()
                    });
                // Nobody listens any more: nothing can be done from here.
                self.exit |= sent.is_err();
            }
        }
    }

    fn key(&mut self, code: u32) {
        if let Some(input) = Input::from_evdev(code) {
            let effect = self.model.input(input);
            self.act(&effect);
        }
    }

    fn moved(&mut self, (x, y): (f64, f64)) {
        // Only a pointer that moves selects; one that was there before the menu does not.
        if self.pointer_at.replace((x, y)) == Some((x, y)) {
            return;
        }
        if let Some(row) = self.metrics.row_at(&self.model, y)
            && !self.model.waiting()
            && row != self.model.selected()
        {
            self.model.point_at(row);
            self.dirty = true;
        }
    }

    fn clicked(&mut self, (_, y): (f64, f64)) {
        if let Some(row) = self.metrics.row_at(&self.model, y)
            && !self.model.waiting()
            && self.page_since.elapsed() >= CLICK_GRACE
        {
            self.model.point_at(row);
            let effect = self.model.input(Input::Accept);
            self.act(&effect);
        }
    }

    /// Asks for the size the page needs, or draws it if that is the size it has.
    fn update(&mut self) -> Result<(), String> {
        let Some(given) = self.given else {
            return Ok(());
        };
        self.dirty = false;
        let wanted = (self.asked.0, self.metrics.height(&self.model));
        if wanted != self.asked {
            self.asked = wanted;
            self.layer.set_size(wanted.0, wanted.1);
            self.layer.commit();
            // Drawn when the new size is confirmed.
            return Ok(());
        }
        let pixels = |side: u32| side.max(1).saturating_mul(self.scale);
        let (width, height) = (pixels(given.0), pixels(given.1));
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
        draw(
            canvas,
            (width, height),
            self.scale,
            self.metrics,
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

/// Shows the menu until something is picked or it is cancelled.
///
/// # Errors
/// [`PowerMenuError`] if the menu cannot start or loses the compositor.
pub fn run_power_menu(wayland_socket: Option<&Path>) -> Result<(), PowerMenuError> {
    let mut event_loop: EventLoop<'static, App> =
        EventLoop::try_new().map_err(|err| PowerMenuError::Loop(err.to_string()))?;
    let (sender, replies) = channel::channel();
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        let limit = u64::try_from(MAX_LINE_BYTES).unwrap_or(u64::MAX);
        loop {
            let mut line = String::new();
            match input.by_ref().take(limit).read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            if let Some(reply) = decode::<MenuReply>(&line)
                && sender.send(reply).is_err()
            {
                return;
            }
        }
    });
    let mut app = connect(wayland_socket, &event_loop)?;
    event_loop
        .handle()
        .insert_source(replies, |event, &mut (), app| match event {
            channel::Event::Msg(reply) => {
                if reply != MenuReply::Ping {
                    app.page_since = Instant::now();
                }
                let effect = app.model.reply(reply);
                app.act(&effect);
            }
            // The compositor is gone, or done with this menu.
            channel::Event::Closed => app.exit = true,
        })
        .map_err(|err| PowerMenuError::Loop(err.to_string()))?;
    while !app.exit {
        if app.dirty {
            app.update().map_err(PowerMenuError::Loop)?;
        }
        event_loop
            .dispatch(None, &mut app)
            .map_err(|err| PowerMenuError::Loop(err.to_string()))?;
    }
    Ok(())
}

fn connect(
    wayland_socket: Option<&Path>,
    event_loop: &EventLoop<'static, App>,
) -> Result<App, PowerMenuError> {
    let failed = |err: &dyn std::fmt::Display| PowerMenuError::Connect(err.to_string());
    let conn = crate::wayland_connect::connect(wayland_socket).map_err(PowerMenuError::Connect)?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn).map_err(|err| failed(&err))?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|err| failed(&err))?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|err| failed(&err))?;
    let layer = layer_shell.create_layer_surface(
        &qh,
        compositor.create_surface(&qh),
        Layer::Overlay,
        Some(POWER_MENU_NAMESPACE),
        None,
    );
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    let config = load_user_config_or_default();
    let mut app = App {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        shm: Shm::bind(&globals, &qh).map_err(|err| failed(&err))?,
        layer,
        pool: None,
        keyboard: None,
        pointer: None,
        pointer_at: None,
        page_since: Instant::now(),
        scale: 1,
        asked: (0, 0),
        given: None,
        dirty: false,
        exit: false,
        model: Model::default(),
        metrics: Metrics::from_config(&config),
        theme: ResolvedTheme::current(&config.theme),
        text: TextRenderer::system(&config.theme.font_family),
    };
    // Seat, output size and scale first, so the first frame is right.
    for _ in 0..2 {
        queue.roundtrip(&mut app).map_err(|err| failed(&err))?;
    }
    let screens: Vec<_> = app
        .output_state
        .outputs()
        .filter_map(|output| app.output_state.info(&output))
        .collect();
    let scale = screens.iter().map(|info| info.scale_factor).max();
    app.scale = u32::try_from(scale.unwrap_or(1))
        .unwrap_or(1)
        .clamp(1, MAX_BUFFER_SCALE);
    let screen_width = screens
        .iter()
        .filter_map(|info| u32::try_from(info.logical_size?.0).ok())
        .min()
        .unwrap_or(1280);
    app.asked = (width_for(screen_width), app.metrics.height(&app.model));
    app.layer.set_size(app.asked.0, app.asked.1);
    app.layer.commit();
    WaylandSource::new(conn, queue)
        .insert(event_loop.handle())
        .map_err(|err| PowerMenuError::Loop(err.to_string()))?;
    Ok(app)
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        factor: i32,
    ) {
        self.scale = u32::try_from(factor)
            .unwrap_or(1)
            .clamp(1, MAX_BUFFER_SCALE);
        self.dirty = true;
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
        let or_asked = |given: u32, asked: u32| if given == 0 { asked } else { given };
        self.given = Some((
            or_asked(configure.new_size.0, self.asked.0),
            or_asked(configure.new_size.1, self.asked.1),
        ));
        self.dirty = true;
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
            Capability::Keyboard if self.keyboard.is_none() => {
                self.keyboard = Some(seat.get_keyboard(qh, ()));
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
                if let Some(keyboard) = self.keyboard.take() {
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
        // Keys already down when the menu gets the keyboard come with `Enter` and count for
        // nothing.
        if let wl_keyboard::Event::Key {
            key,
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
            ..
        } = event
        {
            app.key(key);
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
            match event.kind {
                PointerEventKind::Enter { .. } => self.pointer_at = Some(event.position),
                PointerEventKind::Motion { .. } => self.moved(event.position),
                PointerEventKind::Press {
                    button: BTN_LEFT, ..
                } => self.clicked(event.position),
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
