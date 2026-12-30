//! Where the bar's picture of the desktop comes from: tags, window title, privacy, settings.
//!
//! The bar draws from a [`LiveShellState`] and does not know who fills it. A [`DesktopSource`]
//! does. There is one so far, [`TrellisSource`]: the supervisor, which knows everything the bar
//! can show. One made of the standard protocols (`ext-workspace-v1`,
//! `ext-foreign-toplevel-list-v1`) would let the bar run under another compositor; it would know
//! less, and says so in its [`Caps`], so that the bar leaves a part out instead of guessing.
//!
//! A source only tells. What the bar can ask for (another layout, for one) goes to Trellis's
//! compositor by a way of its own (`layer_shell/requests.rs`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use trellis_proto::config::{BarConfig, BarModule};

use crate::ipc_client::{LiveShellState, spawn_ipc_thread};

/// What a source can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// Which tags are shown, occupied and urgent, and the layout.
    pub tags: bool,
    /// The title of the focused window.
    pub title: bool,
}

impl Caps {
    /// Everything the bar can show.
    pub const ALL: Self = Self {
        tags: true,
        title: true,
    };

    /// Takes the parts out of `bar` that the source cannot fill.
    pub fn limit(self, bar: &mut BarConfig) {
        bar.modules.retain(|module| match module {
            BarModule::Tags => self.tags,
            BarModule::WindowTitle => self.title,
            BarModule::AiStatus | BarModule::Clock | BarModule::Tray => true,
        });
    }
}

impl Default for Caps {
    fn default() -> Self {
        Self::ALL
    }
}

/// Called after each change of the shared state that can be seen.
pub type OnChange = Box<dyn Fn() + Send + Sync>;

/// Keeps a [`LiveShellState`] up to date.
pub trait DesktopSource: Send {
    /// What this source can tell. Asked once, before [`Self::start`].
    fn caps(&self) -> Caps;

    /// Starts to fill `shared`, on a thread of its own, for as long as the program runs. Must
    /// not block, and must call `on_change` after a change rather than at intervals.
    fn start(self: Box<Self>, shared: Arc<Mutex<LiveShellState>>, on_change: OnChange);
}

/// The Trellis supervisor (see [`crate::ipc_client`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrellisSource {
    /// The supervisor's socket.
    pub socket: PathBuf,
}

impl DesktopSource for TrellisSource {
    fn caps(&self) -> Caps {
        Caps::ALL
    }

    fn start(self: Box<Self>, shared: Arc<Mutex<LiveShellState>>, on_change: OnChange) {
        spawn_ipc_thread(self.socket, shared, on_change);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_leaves_out_what_the_source_cannot_tell() {
        let full = BarConfig::default();
        let limited = |caps: Caps| {
            let mut bar = full.clone();
            caps.limit(&mut bar);
            bar
        };
        assert_eq!(limited(Caps::ALL), full);
        assert!(full.has_module(BarModule::Tags) && full.has_module(BarModule::WindowTitle));

        let title_only = limited(Caps {
            tags: false,
            title: true,
        });
        assert!(!title_only.has_module(BarModule::Tags));
        assert!(title_only.has_module(BarModule::WindowTitle));
        assert_eq!(title_only.modules.len() + 1, full.modules.len());
    }
}
