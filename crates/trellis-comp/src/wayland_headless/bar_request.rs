//! What the bar asks the compositor for: a file in the private runtime directory, taken away
//! and acted on once. The bar's next commit wakes the compositor to look for it.
//!
//! [`take`] is shared with the chat ([`super::chat_panel`]). The other request here is another
//! layout for one output, the editor for its zones or the list of shortcuts ([`trellis_proto::layout_request`]): it can
//! say nothing else, the names in it are checked, and it is thrown away while the session is locked.
//!
//! Who can send one: any program of this user that reaches the runtime directory, as with
//! `trellis-awake`. It is no AI action and no MCP tool, and the sandbox hides the directory.

use std::path::Path;
use std::time::{Duration, Instant};

use tracing::warn;
use trellis_proto::layout_request::{
    LayoutChange, LayoutRequest, MAX_LAYOUT_REQUEST_BYTES, layout_request_path,
};
use trellis_proto::runtime_paths::verify_private_dir;

use super::HeadlessWaylandServer;
use crate::stay_awake::take_capped;

/// How old a request may be when it is noticed. An older one was made for a compositor that is
/// gone.
pub(super) const REQUEST_LASTS: Duration = Duration::from_secs(5);

/// Takes the request at `path` away and returns what it says. `None` if there is none, and for
/// one in a folder others can write to, an old one, or one longer than `limit` bytes.
pub(super) fn take(path: &Path, limit: u64) -> Option<String> {
    let found = std::fs::symlink_metadata(path).ok()?;
    if let Some(dir) = path.parent()
        && let Err(err) = verify_private_dir(dir)
    {
        warn!(error = %err, "ignoring a request from the bar in a non-private directory");
        return None;
    }
    let text = take_capped(path, limit);
    let fresh = found
        .modified()
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < REQUEST_LASTS));
    if !fresh {
        return None;
    }
    text.inspect_err(|err| warn!(error = %err, "ignoring an unreadable request from the bar"))
        .ok()
}

impl HeadlessWaylandServer {
    /// Gives an output the layout chosen in the bar. Cheap when nothing was; called once per
    /// pump.
    pub(super) fn take_layout_request(&mut self) {
        let Some(runtime_dir) = self.socket_path.parent() else {
            return;
        };
        let Some(text) = take(&layout_request_path(runtime_dir), MAX_LAYOUT_REQUEST_BYTES) else {
            return;
        };
        if self.state.session_locked {
            return;
        }
        let Some(request) = LayoutRequest::parse(&text) else {
            warn!("ignoring a request for a layout that is not one");
            return;
        };
        if request.change == LayoutChange::EditZones {
            if !self.zone_editor_open() {
                self.toggle_zone_editor();
            }
            return;
        }
        if request.change == LayoutChange::ShowKeys {
            if !self.key_sheet_open() {
                self.toggle_key_sheet();
            }
            return;
        }
        // It may be one that was written a moment ago.
        self.read_layout_folder(Instant::now());
        if self.state.core.change_layout(&request) {
            self.state.after_core_change();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use trellis_proto::runtime_paths::write_private_atomic;
    use trellis_proto::{LayoutId, TrellisConfig};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Rig {
        dir: PathBuf,
        server: HeadlessWaylandServer,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
            let name = format!("trellis-bar-request-{tag}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir)?;
            let config = TrellisConfig::default();
            let server =
                HeadlessWaylandServer::bind_in_dir(&dir, "wayland-trellis-r-0", config, 800, 600)?;
            Ok(Self { dir, server })
        }

        fn layout(&self) -> LayoutId {
            self.server.state.core.primary_output_view().1
        }

        fn output(&self) -> String {
            let wm = self.server.wm_state();
            wm.focused_output.unwrap_or_default()
        }

        /// Writes `text` where the bar does, and has the compositor look.
        fn ask(&mut self, text: &str) -> Result<LayoutId, Box<dyn std::error::Error>> {
            let path = layout_request_path(&self.dir);
            write_private_atomic(&path, text.as_bytes())?;
            self.server.pump_once()?;
            assert!(!path.exists(), "taken away: {text:?}");
            Ok(self.layout())
        }
    }

    #[test]
    fn an_output_gets_the_layout_asked_for() -> TestResult {
        let mut rig = Rig::new("set")?;
        let out = rig.output();
        assert_eq!(rig.layout(), LayoutId::TILE);
        assert_eq!(rig.ask(&format!("set fair {out}\n"))?.as_str(), "fair");
        // Another name of `monocle`.
        assert_eq!(rig.ask(&format!("set max {out}\n"))?, LayoutId::MONOCLE);
        assert_eq!(rig.ask(&format!("set tile {out}\n"))?, LayoutId::TILE);
        assert_eq!(rig.ask(&format!("next {out}\n"))?.as_str(), "tile_left");
        assert_eq!(rig.ask(&format!("previous {out}\n"))?, LayoutId::TILE);
        Ok(())
    }

    #[test]
    fn anything_else_changes_nothing() -> TestResult {
        let mut rig = Rig::new("bad")?;
        let out = rig.output();
        for text in [
            String::new(),
            format!("set nonesuch {out}\n"),
            "set fair HDMI-A-9\n".to_owned(),
            "next HDMI-A-9\n".to_owned(),
            format!("lock {out}\n"),
            format!("set fair {out}{}\n", " ".repeat(300)),
        ] {
            assert_eq!(rig.ask(&text)?, LayoutId::TILE, "{text:?}");
        }
        Ok(())
    }

    #[test]
    fn a_request_is_forgotten_when_locked_or_old_or_from_a_stranger() -> TestResult {
        use std::os::unix::fs::PermissionsExt as _;
        let mut rig = Rig::new("no")?;
        let fair = format!("set fair {}\n", rig.output());
        rig.server.state.session_locked = true;
        assert_eq!(rig.ask(&fair)?, LayoutId::TILE);
        // Nor is it done after the unlock.
        rig.server.state.session_locked = false;
        rig.server.pump_once()?;
        assert_eq!(rig.layout(), LayoutId::TILE);
        // Made before this compositor ran.
        let path = layout_request_path(&rig.dir);
        write_private_atomic(&path, fair.as_bytes())?;
        let long_ago = std::time::SystemTime::now()
            .checked_sub(REQUEST_LASTS)
            .ok_or("the clock is at its start")?;
        std::fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(long_ago)?;
        rig.server.pump_once()?;
        assert!(!path.exists());
        assert_eq!(rig.layout(), LayoutId::TILE);
        // In a folder where others may write.
        write_private_atomic(&path, fair.as_bytes())?;
        let shared = path.parent().ok_or("no folder")?;
        std::fs::set_permissions(shared, std::fs::Permissions::from_mode(0o777))?;
        rig.server.pump_once()?;
        assert_eq!(rig.layout(), LayoutId::TILE);
        Ok(())
    }
}
