//! A lock screen that tries to copy and paste.

use std::os::unix::net::UnixStream;

use trellis_comp::HeadlessWaylandServer;
use wayland_client::protocol::{
    wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
    wl_keyboard, wl_output, wl_registry, wl_seat, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, event_created_child};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1::{self, ExtSessionLockManagerV1},
    ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
    ext_session_lock_v1::{self, ExtSessionLockV1},
};

use super::{KEY_A, TEXT, TestResult, check};

/// A lock screen that tries to copy and paste.
#[derive(Default)]
pub struct Locker {
    manager: Option<ExtSessionLockManagerV1>,
    compositor: Option<wl_compositor::WlCompositor>,
    output: Option<wl_output::WlOutput>,
    seat: Option<wl_seat::WlSeat>,
    data: Option<wl_data_device_manager::WlDataDeviceManager>,
    /// The serial of the last key press it got.
    key: Option<u32>,
    pub offered: bool,
    pub cancelled: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Locker {
    fn event(
        locker: &mut Self,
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
                "ext_session_lock_manager_v1" => {
                    locker.manager = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_compositor" => locker.compositor = Some(registry.bind(name, 4, qh, ())),
                "wl_output" => locker.output = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => locker.seat = Some(registry.bind(name, 5, qh, ())),
                "wl_data_device_manager" => locker.data = Some(registry.bind(name, 3, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<ExtSessionLockManagerV1, ()> for Locker {
    fn event(
        _: &mut Self,
        _: &ExtSessionLockManagerV1,
        _: ext_session_lock_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtSessionLockV1, ()> for Locker {
    fn event(
        _: &mut Self,
        _: &ExtSessionLockV1,
        _: ext_session_lock_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtSessionLockSurfaceV1, ()> for Locker {
    fn event(
        _: &mut Self,
        surface: &ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure { serial, .. } = event {
            surface.ack_configure(serial);
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Locker {
    fn event(
        locker: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key { serial, .. } = event {
            locker.key = Some(serial);
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Locker {
    fn event(
        locker: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        locker.offered |= matches!(event, wl_data_device::Event::DataOffer { .. });
    }

    event_created_child!(Locker, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_source::WlDataSource, ()> for Locker {
    fn event(
        locker: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        locker.cancelled |= matches!(event, wl_data_source::Event::Cancelled);
    }
}

wayland_client::delegate_noop!(Locker: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(Locker: ignore wl_surface::WlSurface);
wayland_client::delegate_noop!(Locker: ignore wl_output::WlOutput);
wayland_client::delegate_noop!(Locker: ignore wl_seat::WlSeat);
wayland_client::delegate_noop!(Locker: ignore wl_data_device_manager::WlDataDeviceManager);
wayland_client::delegate_noop!(Locker: ignore wl_data_offer::WlDataOffer);

/// The locked session; [`Lock::open`] unlocks it.
pub struct Lock {
    connection: Connection,
    queue: EventQueue<Locker>,
    pub locker: Locker,
    object: Option<ExtSessionLockV1>,
    device: Option<wl_data_device::WlDataDevice>,
}

impl Lock {
    fn settle(&mut self, server: &mut HeadlessWaylandServer) -> TestResult {
        for _ in 0..4 {
            self.connection.flush()?;
            server.pump_once()?;
            if let Some(guard) = self.queue.prepare_read() {
                let _ = guard.read_without_dispatch();
            }
            self.queue.dispatch_pending(&mut self.locker)?;
        }
        Ok(())
    }

    pub fn close(server: &mut HeadlessWaylandServer) -> Result<Self, Box<dyn std::error::Error>> {
        Self::ask(server)?.wait(server)
    }

    /// Sends the request to lock; the compositor has not looked at it yet.
    pub fn ask(server: &mut HeadlessWaylandServer) -> Result<Self, Box<dyn std::error::Error>> {
        let stream = UnixStream::connect(server.socket_path())?;
        let connection = Connection::from_socket(stream)?;
        let queue = connection.new_event_queue();
        let qh = queue.handle();
        let _registry = connection.display().get_registry(&qh, ());
        let mut this = Self {
            connection,
            queue,
            locker: Locker::default(),
            object: None,
            device: None,
        };
        this.settle(server)?;
        let manager = this.locker.manager.as_ref().ok_or("no lock manager")?;
        this.object = Some(manager.lock(&qh, ()));
        this.connection.flush()?;
        Ok(this)
    }

    /// Waits until the session is locked, after [`Self::ask`].
    pub fn wait(
        mut self,
        server: &mut HeadlessWaylandServer,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        self.settle(server)?;
        check(server.state().is_session_locked(), "not locked")?;
        Ok(self)
    }

    /// Puts up the surface that gets the keyboard.
    pub fn show(&mut self, server: &mut HeadlessWaylandServer) -> TestResult {
        let qh = self.queue.handle();
        let locker = &self.locker;
        let compositor = locker.compositor.as_ref().ok_or("no compositor")?;
        let (output, seat) = (locker.output.as_ref(), locker.seat.as_ref());
        let surface = compositor.create_surface(&qh, ());
        let lock = self.object.as_ref().ok_or("no lock")?;
        let seat = seat.ok_or("no seat")?;
        let _ = seat.get_keyboard(&qh, ());
        let data = locker.data.as_ref().ok_or("no data device manager")?;
        // Before the surface, so that it is there when the lock screen gets the keyboard.
        self.device = Some(data.get_data_device(seat, &qh, ()));
        let _ = lock.get_lock_surface(&surface, output.ok_or("no output")?, &qh, ());
        self.settle(server)
    }

    pub fn press_a_key(&mut self, server: &mut HeadlessWaylandServer) -> TestResult {
        server.inject_evdev_key(KEY_A, true)?;
        server.inject_evdev_key(KEY_A, false)?;
        self.settle(server)
    }

    /// Copies, for the key it just got.
    pub fn copy(&mut self, server: &mut HeadlessWaylandServer) -> TestResult {
        let serial = self.locker.key.ok_or("the lock screen got no key")?;
        let data = self.locker.data.as_ref().ok_or("no data device manager")?;
        let source = data.create_data_source(&self.queue.handle(), ());
        source.offer(TEXT.to_owned());
        let device = self.device.as_ref().ok_or("no device")?;
        device.set_selection(Some(&source), serial);
        self.settle(server)
    }

    pub fn open(mut self, server: &mut HeadlessWaylandServer) -> TestResult {
        self.object.take().ok_or("no lock")?.unlock_and_destroy();
        self.settle(server)?;
        check(!server.state().is_session_locked(), "still locked")
    }
}
