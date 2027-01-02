//! Pasting text from the clipboard, for every surface of the shell that has a text field.
//!
//! What goes into these fields can end up with an AI provider, and cannot be taken back then. So
//! a copy that a password manager marked as secret is refused, as the clipboard list does.

use std::io::Read as _;
use std::os::fd::OwnedFd;

use smithay_client_toolkit::data_device_manager::data_device::DataDevice;

/// The format by which password managers mark a copy (`KeePassXC`, `KWallet`).
const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";

/// Text formats offered and accepted on the clipboard, best first.
pub const TEXT_MIMES: [&str; 4] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "TEXT",
];

/// What to tell the user of a [`Paste::Secret`].
pub const SECRET_NOTICE: &str = "Not pasted: your password manager marked it as secret";

/// What came of asking for the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paste {
    /// The text is on its way.
    Coming,
    /// There is no text on the clipboard.
    Nothing,
    /// It is marked as a password.
    Secret,
}

/// Asks for the text on the clipboard, at most `limit` bytes of it. `done` gets it, on a thread
/// of its own: the program it comes from may be slow, or this very process.
pub fn paste(
    device: Option<&DataDevice>,
    limit: usize,
    done: impl FnOnce(String) + Send + 'static,
) -> Paste {
    let Some(offer) = device.and_then(|device| device.data().selection_offer()) else {
        return Paste::Nothing;
    };
    let offers = |format: &str| offer.with_mime_types(|all| all.iter().any(|one| one == format));
    if offers(PASSWORD_HINT) {
        return Paste::Secret;
    }
    let format = TEXT_MIMES.into_iter().find(|format| offers(format));
    let Some(Ok(pipe)) = format.map(|format| offer.receive(format.to_owned())) else {
        return Paste::Nothing;
    };
    let file = std::fs::File::from(OwnedFd::from(pipe));
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let limit = u64::try_from(limit).unwrap_or(u64::MAX);
        if file.take(limit).read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
            done(String::from_utf8_lossy(&bytes).into_owned());
        }
    });
    Paste::Coming
}

/// The Wayland handlers of a surface that pastes, and neither copies nor takes what is dragged.
macro_rules! delegate_paste {
    ($app:ty) => {
        const _: () = {
            use smithay_client_toolkit::data_device_manager::WritePipe;
            use smithay_client_toolkit::data_device_manager::data_device::DataDeviceHandler;
            use smithay_client_toolkit::data_device_manager::data_offer::{
                DataOfferHandler, DragOffer,
            };
            use smithay_client_toolkit::data_device_manager::data_source::DataSourceHandler;
            use smithay_client_toolkit::reexports::client::protocol::wl_data_device::WlDataDevice;
            use smithay_client_toolkit::reexports::client::protocol::wl_data_device_manager::DndAction;
            use smithay_client_toolkit::reexports::client::protocol::wl_data_source::WlDataSource;
            use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
            use smithay_client_toolkit::reexports::client::{Connection as C, QueueHandle as Q};

            impl DataDeviceHandler for $app {
                fn enter(
                    &mut self,
                    _: &C,
                    _: &Q<Self>,
                    _: &WlDataDevice,
                    _: f64,
                    _: f64,
                    _: &WlSurface,
                ) {
                }
                fn leave(&mut self, _: &C, _: &Q<Self>, _: &WlDataDevice) {}
                fn motion(&mut self, _: &C, _: &Q<Self>, _: &WlDataDevice, _: f64, _: f64) {}
                fn selection(&mut self, _: &C, _: &Q<Self>, _: &WlDataDevice) {}
                fn drop_performed(&mut self, _: &C, _: &Q<Self>, _: &WlDataDevice) {}
            }

            impl DataOfferHandler for $app {
                fn source_actions(
                    &mut self,
                    _: &C,
                    _: &Q<Self>,
                    _: &mut DragOffer,
                    _: DndAction,
                ) {
                }
                fn selected_action(
                    &mut self,
                    _: &C,
                    _: &Q<Self>,
                    _: &mut DragOffer,
                    _: DndAction,
                ) {
                }
            }

            impl DataSourceHandler for $app {
                fn accept_mime(
                    &mut self,
                    _: &C,
                    _: &Q<Self>,
                    _: &WlDataSource,
                    _: Option<String>,
                ) {
                }
                fn send_request(
                    &mut self,
                    _: &C,
                    _: &Q<Self>,
                    _: &WlDataSource,
                    _: String,
                    _: WritePipe,
                ) {
                }
                fn cancelled(&mut self, _: &C, _: &Q<Self>, _: &WlDataSource) {}
                fn dnd_dropped(&mut self, _: &C, _: &Q<Self>, _: &WlDataSource) {}
                fn dnd_finished(&mut self, _: &C, _: &Q<Self>, _: &WlDataSource) {}
                fn action(&mut self, _: &C, _: &Q<Self>, _: &WlDataSource, _: DndAction) {}
            }
        };
        smithay_client_toolkit::delegate_data_device!($app);
    };
}
pub(crate) use delegate_paste;
