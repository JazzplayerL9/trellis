//! What a backend that sleeps between events needs from the server: descriptors that become
//! readable when a client wants something, and whether anything with a short deadline is
//! going on. The rules for using them are in the `--drm` backend's `wake` module.

use std::os::fd::{AsFd as _, OwnedFd};

use super::{HeadlessWaylandServer, HeadlessWaylandState};

impl HeadlessWaylandState {
    /// Whether a screen capture is waiting to be rendered.
    #[must_use]
    pub fn has_pending_captures(&self) -> bool {
        self.capture_object_counts().pending > 0
    }
}

impl HeadlessWaylandServer {
    /// Duplicates of every descriptor that becomes readable when a Wayland client has
    /// something for the server: the display's own poll descriptor (requests from connected
    /// clients), the listening socket, and the trusted capture socket if it is bound.
    ///
    /// They are for waiting only. Reading is still done by [`Self::pump_once`], which accepts
    /// every pending connection and dispatches every pending request, so a level-triggered
    /// wait on these is quiet again after one pump. Call it after
    /// [`Self::enable_capture_socket`], or that socket is not included.
    ///
    /// # Errors
    /// Returns the OS error if a descriptor cannot be duplicated.
    pub fn wake_fds(&mut self) -> std::io::Result<Vec<OwnedFd>> {
        let mut fds = vec![
            self.display.backend().poll_fd().try_clone_to_owned()?,
            self.listener.as_fd().try_clone_to_owned()?,
        ];
        if let Some((listener, _)) = &self.capture_listener {
            fds.push(listener.as_fd().try_clone_to_owned()?);
        }
        if let Some(keeper) = &self.clipboard_listener {
            fds.push(keeper.listener().as_fd().try_clone_to_owned()?);
        }
        Ok(fds)
    }
}
