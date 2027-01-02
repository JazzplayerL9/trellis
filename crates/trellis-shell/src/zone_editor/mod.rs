//! The editor for zones (`trellis-shell --zones LAYOUT OUTPUT`): places for windows, drawn on the
//! screen they are for.
//!
//! `trellis-comp` starts it for `Super+Shift+Z` and for "Edit zones" in the bar's list of layouts.
//! It covers what the bar leaves to windows, so each zone is drawn where its windows will be.
//!
//! - [`model`]: the zones, the chosen one, and what keys and buttons do. Pure.
//! - [`view`]: where things are, and drawing. Pure.
//! - Here: which file it is about, and writing it.
//!
//! # Which file
//! If the workspace has zones from a file of the user's, that file is edited. Otherwise it is
//! `my_zones.toml`, which begins as the built-in three columns. What was in the file before is kept
//! beside it with `.before` at the end. Saving asks the compositor to use the layout on the output
//! ([`trellis_proto::layout_request`]), as the bar's list does; it has no other way to change
//! anything.
//!
//! # Research (Rule #0)
//! `KWin` (`TileDelegate.qml` of its tile editor; GPL, behaviour only): edited over the real screen,
//! zones are cut in two or removed by buttons, and borders are dragged. New here: everything works
//! by keys too, changes can be taken back, and nothing is changed before it is saved.

pub mod model;
pub mod view;

use std::path::{Path, PathBuf};

use thiserror::Error;
use trellis_layout::layouts::{ZONES, Zones};
use trellis_layout_script::{folder, zone_file};
use trellis_proto::LayoutId;
use trellis_proto::layout_request::{
    LayoutChange, LayoutRequest, ZONE_EDITOR_NAMESPACE, layout_request_path,
};
use trellis_proto::runtime_paths::{runtime_base_dir, write_private_atomic};
use trellis_proto::xdg::{BaseDir, trellis_path};

use crate::chat::keys::{Command, Mods};
use crate::overlay_window::{Covers, Look, Overlay, OverlayError, PointerDid, Then, run};
use model::{Action, Model};
use view::{Panel, Shown, draw, percent};

/// The left pointer button.
const BTN_LEFT: u32 = 0x110;

/// The set of a user who has none yet.
const OWN: LayoutId = LayoutId::literal("my_zones");

/// Why there was no editor.
#[derive(Debug, Error)]
pub enum ZoneEditorError {
    /// Neither `XDG_CONFIG_HOME` nor `HOME` says where settings are.
    #[error("there is no folder for settings")]
    NoFolder,
    /// The window.
    #[error(transparent)]
    Window(#[from] OverlayError),
}

/// The set that is edited, and where it is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The layout.
    pub id: LayoutId,
    /// What the menu calls it.
    pub name: String,
    /// The file.
    pub file: PathBuf,
}

impl Target {
    /// What to edit for a workspace with the layout `current`, if the user's layouts are in `dir`.
    #[must_use]
    pub fn of(dir: &Path, current: LayoutId) -> (Self, Zones) {
        // A file cannot take the place of a built-in set.
        let current = Some(current).filter(|id| *id != ZONES);
        for id in current.into_iter().chain([OWN]) {
            if let Some((file, zones)) = folder::zones_of(dir, id) {
                let name = zones.name().to_owned();
                return (Self { id, name, file }, zones);
            }
        }
        let own = Self {
            id: OWN,
            name: "My zones".to_owned(),
            file: dir.join(format!("{OWN}.toml")),
        };
        (own, Zones::default())
    }

    /// Writes the zones of `model` down. A file that says something else is kept beside it.
    ///
    /// # Errors
    /// If it cannot be written; then the file is as before.
    pub fn save(&self, model: &Model) -> std::io::Result<()> {
        // The user may keep the real file elsewhere.
        let file = self
            .file
            .canonicalize()
            .unwrap_or_else(|_| self.file.clone());
        let text = zone_file::write(&self.name, model.zones());
        match std::fs::read(&file) {
            Ok(before) if before == text.as_bytes() => return Ok(()),
            Ok(before) => {
                let mut kept = file.clone().into_os_string();
                kept.push(".before");
                write_private_atomic(Path::new(&kept), &before)?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let Some(dir) = file.parent() {
                    std::fs::create_dir_all(dir)?;
                }
            }
            Err(err) => return Err(err),
        }
        write_private_atomic(&file, text.as_bytes())
    }
}

struct Editor {
    target: Target,
    output: String,
    model: Model,
    panel: Option<Panel>,
    size: (u32, u32),
    words: String,
    button: Option<Action>,
    problem: Option<String>,
}

impl Editor {
    fn act(&mut self, action: Action) -> Then {
        match action {
            Action::Cancel => Then::Close,
            Action::Save => match self.save() {
                Ok(()) => Then::Close,
                Err(err) => {
                    self.problem = Some(format!("It could not be saved: {err}"));
                    Then::Draw
                }
            },
            _ => {
                self.model.act(action);
                Then::Draw
            }
        }
    }

    fn save(&self) -> std::io::Result<()> {
        self.target.save(&self.model)?;
        let runtime = runtime_base_dir().map_err(std::io::Error::other)?;
        let request = LayoutRequest {
            change: LayoutChange::Set(self.target.id),
            output: self.output.clone(),
        };
        // The window closes now, which makes the compositor look.
        write_private_atomic(&layout_request_path(&runtime), request.encode().as_bytes())
    }
}

impl Overlay for Editor {
    fn key(&mut self, command: &Command, mods: Mods, _: &Look) -> Then {
        self.problem = None;
        let outside = self.model.key(command, mods);
        outside.map_or(Then::Draw, |action| self.act(action))
    }

    fn pointer(&mut self, did: PointerDid, look: &Look) -> Then {
        let on_panel = |at| self.panel.as_ref().and_then(|panel| panel.hit(at));
        match did {
            PointerDid::Move(at) => {
                let hit = on_panel(at).filter(|_| !self.model.is_dragging());
                let button = hit.flatten();
                let other = std::mem::replace(&mut self.button, button) != button;
                let (at, reach) = percent(at, self.size, look.scale);
                let moved = if hit.is_some() {
                    self.model.point_away()
                } else {
                    self.model.point(at, reach)
                };
                Then::draw_if(other || moved)
            }
            PointerDid::Press(at, BTN_LEFT) => match on_panel(at) {
                Some(Some(action)) => {
                    self.problem = None;
                    self.act(action)
                }
                Some(None) => Then::Stay,
                None => {
                    let (at, reach) = percent(at, self.size, look.scale);
                    self.model.press(at, reach);
                    Then::Draw
                }
            },
            PointerDid::Release(_, BTN_LEFT) => {
                self.model.release();
                Then::Draw
            }
            PointerDid::Press(..) | PointerDid::Release(..) | PointerDid::Scroll(_) => Then::Stay,
        }
    }

    fn resized(&mut self) {
        self.panel = None;
    }

    fn draw(&mut self, pixels: &mut [u8], size: (u32, u32), look: &Look) {
        self.size = size;
        let panel = self.panel.get_or_insert_with(|| Panel::new(size, look));
        let shown = Shown {
            model: &self.model,
            button: self.button,
            words: &self.words,
            problem: self.problem.as_deref(),
        };
        draw(pixels, size, look, panel, &shown);
    }
}

/// Edits the zones of `layout`, or a set of the user's own, for `output`, until it is saved or left.
///
/// # Errors
/// [`ZoneEditorError`] if there is no folder for it, or the window cannot start or loses the
/// compositor.
pub fn run_zone_editor(
    wayland_socket: Option<&Path>,
    layout: LayoutId,
    output: String,
) -> Result<(), ZoneEditorError> {
    let dir = trellis_path(BaseDir::Config, "layouts").ok_or(ZoneEditorError::NoFolder)?;
    let (target, zones) = Target::of(&dir, layout);
    let words = format!(
        "{}: drag a border, or click a place and split it. Keys: arrows choose, Shift+arrow \
         moves a border.",
        target.name
    );
    let editor = Editor {
        target,
        output,
        model: Model::new(zones.zones().to_vec()),
        panel: None,
        size: (1, 1),
        words,
        button: None,
        problem: None,
    };
    run(
        wayland_socket,
        ZONE_EDITOR_NAMESPACE,
        Covers::WorkArea,
        editor,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_file_is_edited_or_a_new_one() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("trellis-zone-editor-{}", std::process::id()));
        let (target, zones) = Target::of(&dir, LayoutId::TILE);
        assert_eq!((target.id, &zones), (OWN, &Zones::default()));
        let mut model = Model::new(zones.zones().to_vec());
        target.save(&model)?;
        assert!(!dir.join("my_zones.toml.before").exists());
        model.act(Action::Start(2));
        target.save(&model)?;
        target.save(&model)?;
        assert!(std::fs::read_to_string(dir.join("my_zones.toml.before"))?.contains("w = 25"));

        // From now on it goes on with that one.
        let (again, zones) = Target::of(&dir, ZONES);
        assert_eq!(again, target);
        assert_eq!(zones.zones().len(), 4);
        // A set with a name of its own keeps it, also with a hyphen in the file's name.
        let one = "name = \"Wide\"\n[[zone]]\nx = 0\ny = 0\nw = 50\nh = 100\n";
        std::fs::write(dir.join("very-wide.toml"), one)?;
        let (wide, _) = Target::of(&dir, LayoutId::literal("very_wide"));
        assert_eq!(wide.name, "Wide");
        assert_eq!(wide.file, dir.join("very-wide.toml"));
        std::fs::remove_dir_all(&dir)
    }
}
