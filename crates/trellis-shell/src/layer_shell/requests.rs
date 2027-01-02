//! What the bar asks Trellis's compositor for: one line in a private file per kind of request
//! (stay awake, the chat, another layout), which the compositor takes away.

use std::path::{Path, PathBuf};

use smithay_client_toolkit::seat::pointer::BTN_LEFT;
use trellis_proto::night_light::trigger_path;
use trellis_proto::runtime_paths::write_private_atomic;

use super::{LayerBarState, LayerShellClient};

impl LayerShellClient {
    /// Lets the bar send requests to the compositor that writes `status`
    /// ([`trellis_proto::stay_awake::status_path`]). Without this, clicks on the cup and on the
    /// layout's picture do nothing.
    pub fn set_stay_awake_status(&mut self, status: &Path) {
        let runtime_dir = status.parent().and_then(Path::parent);
        self.state.runtime_dir = runtime_dir.map(Path::to_path_buf);
    }
}

impl LayerBarState {
    /// Whether there is a compositor that takes requests. Only Trellis's reports whether it
    /// stays awake.
    pub(super) fn compositor_listens(&self) -> bool {
        self.runtime_dir.is_some() && self.awake_status().is_some()
    }

    /// A press at logical `x`; `false` if it is not on the night light's moon. Only the left
    /// button does something.
    pub(super) fn night_press(&mut self, x: f64, button: u32) -> bool {
        let on_it = |(x0, x1): (u32, u32)| x >= f64::from(x0) && x < f64::from(x1);
        if !self.hit_regions.night.is_some_and(on_it) {
            return false;
        }
        let mark = self.shared.lock().ok().and_then(|guard| guard.night);
        if let Some(mark) = mark.filter(|_| button == BTN_LEFT) {
            self.ask_compositor(trigger_path, mark.click().as_str());
        }
        true
    }

    /// Writes `text` to the file `path_in` names in the runtime directory. `false` if that is
    /// not possible.
    pub(super) fn ask_compositor(&mut self, path_in: fn(&Path) -> PathBuf, text: &str) -> bool {
        let Some(path) = self.runtime_dir.as_deref().map(path_in) else {
            return false;
        };
        if let Err(err) = write_private_atomic(&path, text.as_bytes()) {
            tracing::warn!(error = %err, path = %path.display(), "could not ask the compositor");
            return false;
        }
        // The compositor looks for the file whenever a client wakes it: this commit does.
        self.draw();
        true
    }
}
