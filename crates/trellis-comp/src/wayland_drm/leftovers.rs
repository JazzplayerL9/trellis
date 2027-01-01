//! Takes the screen over from the login screen, or from the compositor before a reload.
//!
//! What they leave behind must go, such as the picture of a mouse pointer, which the hardware
//! draws above everything. Smithay's reset does that by switching every screen off, and switching
//! a laptop's panel off and on again takes a second or two. If the one screen there is runs
//! already, only the leftovers are removed and it stays on.
//!
//! # Rules
//! - **When in doubt, the full reset:** several screens, one that is off, a kernel that refuses,
//!   or a start after a crash, which this might have caused.
//! - A screen that stays on has to keep its CRTC too ([`running_crtc`]): moving it to another one
//!   leaves the old one running with no screen, which the kernel does not accept.
//!
//! # Research
//! - **niri** (`src/backend/tty.rs`, `OutputDevice::cleanup_mismatching_resources`; GPL-3.0, read,
//!   no code taken): starts without a reset, and removes all planes but the primary ones.
//! - **COSMIC** (`src/backend/kms/device.rs`; GPL-3.0, read, no code taken): starts without one.
//! - **Anvil** (`anvil/src/udev.rs`, MIT): resets, as Trellis did until now.

use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmDeviceNotifier};
use smithay::reexports::drm::control::atomic::AtomicModeReq;
use smithay::reexports::drm::control::{
    AtomicCommitFlags, Device as ControlDevice, PlaneType, connector, crtc, plane, property,
};
use tracing::{info, warn};

use super::DrmBackendError;

/// One connector as it was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Found {
    /// A screen is plugged in.
    connected: bool,
    /// It is switched on.
    running: bool,
}

/// Whether the screen may stay on: there is one, it runs, and nothing else does.
fn may_stay_on(connectors: &[Found]) -> bool {
    let only = |wanted: fn(&Found) -> bool| {
        let mut found = connectors.iter().filter(|c| wanted(c));
        found.next().is_some_and(|c| c.connected && c.running) && found.next().is_none()
    };
    only(|c| c.connected) && only(|c| c.running)
}

/// The CRTC that drives `connector` now.
pub(super) fn running_crtc(
    drm: &impl ControlDevice,
    connector: &connector::Info,
) -> Option<crtc::Handle> {
    let encoder = drm.get_encoder(connector.current_encoder()?).ok()?;
    let crtc = encoder.crtc()?;
    drm.get_crtc(crtc).ok()?.mode().map(|_| crtc)
}

/// Opens the graphics device behind `fd` and clears what was left behind, keeping the screen on if
/// that is safe. `gently` is whether to try that at all.
pub(super) fn open(
    fd: DrmDeviceFd,
    gently: bool,
) -> Result<(DrmDevice, DrmDeviceNotifier), DrmBackendError> {
    let (mut drm, notifier) = DrmDevice::new(fd, false)
        .map_err(|err| DrmBackendError::Graphics(format!("DrmDevice::new failed: {err}")))?;
    remove(&mut drm, gently)?;
    Ok((drm, notifier))
}

/// Removes what was left behind.
fn remove(drm: &mut DrmDevice, gently: bool) -> Result<(), DrmBackendError> {
    if gently && drm.is_atomic() {
        match remove_planes(drm) {
            Ok(true) => {
                info!("took the running screen over without switching it off");
                return Ok(());
            }
            Ok(false) => {}
            Err(err) => warn!(error = %err, "the screen has to be switched off and on"),
        }
    }
    drm.reset_state()
        .map_err(|err| DrmBackendError::Graphics(format!("DRM reset_state failed: {err}")))
}

/// Takes every plane but the primary ones off the screen. `false`: the screen may not stay on, and
/// nothing was done.
fn remove_planes(drm: &DrmDevice) -> std::io::Result<bool> {
    let mut found = Vec::new();
    for handle in drm.resource_handles()?.connectors() {
        let info = drm.get_connector(*handle, false)?;
        found.push(Found {
            connected: info.state() == connector::State::Connected,
            running: running_crtc(drm, &info).is_some(),
        });
    }
    if !may_stay_on(&found) {
        return Ok(false);
    }
    let mut request = AtomicModeReq::new();
    for plane in drm.plane_handles()? {
        let missing = || std::io::Error::other("a plane lacks a property");
        let kind = value(drm, plane, "type")?.ok_or_else(missing)?;
        if kind.1 == PlaneType::Primary as u64 {
            continue;
        }
        let (screen, _) = value(drm, plane, "CRTC_ID")?.ok_or_else(missing)?;
        let (picture, _) = value(drm, plane, "FB_ID")?.ok_or_else(missing)?;
        request.add_property(plane, screen, property::Value::CRTC(None));
        request.add_property(plane, picture, property::Value::Framebuffer(None));
    }
    // Without leave to switch the screen: should that be needed, this fails.
    drm.atomic_commit(AtomicCommitFlags::empty(), request)?;
    Ok(true)
}

/// The property `name` of `plane` and its value.
fn value(
    drm: &DrmDevice,
    plane: plane::Handle,
    name: &str,
) -> std::io::Result<Option<(property::Handle, u64)>> {
    for (handle, value) in &drm.get_properties(plane)? {
        if drm.get_property(*handle)?.name().to_bytes() == name.as_bytes() {
            return Ok(Some((*handle, *value)));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_running_screen_stays_on() {
        let found = |connected, running| Found { connected, running };
        let (on, off, empty) = (found(true, true), found(true, false), found(false, false));
        assert!(may_stay_on(&[on]));
        assert!(may_stay_on(&[empty, on, empty]));
        assert!(!may_stay_on(&[]));
        assert!(!may_stay_on(&[off]));
        assert!(!may_stay_on(&[on, off]), "the second one has to start");
        assert!(!may_stay_on(&[on, on]));
        assert!(!may_stay_on(&[on, found(false, true)]), "unplugged, but on");
    }
}
