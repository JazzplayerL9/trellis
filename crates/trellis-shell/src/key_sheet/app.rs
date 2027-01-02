//! The list as a window ([`crate::overlay_window`]): reads it, and turns keys and the pointer into
//! what the model and the view do. It holds no rules; see [`super::model`] and [`super::view`].

use std::io::{IsTerminal as _, Read as _};
use std::path::Path;

use thiserror::Error;
use trellis_proto::key_sheet::{KEY_SHEET_NAMESPACE, KeySheet, MAX_SHEET_BYTES, decode};

use super::model::Model;
use super::view::View;
use crate::chat::editor::Motion;
use crate::chat::keys::{Command, Mods};
use crate::overlay_window::{Covers, Look, Overlay, OverlayError, PointerDid, Then, run};

/// Why the window could not be shown.
#[derive(Debug, Error)]
pub enum KeySheetError {
    /// Nobody handed over a list.
    #[error("the list of shortcuts comes from trellis-comp: press Super+S in a Trellis session")]
    NoList,
    /// The window.
    #[error(transparent)]
    Window(#[from] OverlayError),
}

struct Sheet {
    model: Model,
    view: Option<View>,
    /// Part of a row the wheel or touchpad has scrolled and that was not shown yet.
    scrolled: f64,
}

impl Sheet {
    fn filtered(&mut self, look: &Look) -> Then {
        if let Some(view) = &mut self.view {
            view.filtered(&look.text, &self.model);
        }
        Then::Draw
    }

    fn scroll(&mut self, rows: isize) -> Then {
        Then::draw_if(self.view.as_mut().is_some_and(|view| view.scroll(rows)))
    }

    fn wheel(&mut self, lines: f64) -> Then {
        self.scrolled += lines;
        let whole = self.scrolled.trunc();
        self.scrolled -= whole;
        // A cast saturates, and a turn of the wheel is a few rows.
        #[allow(clippy::cast_possible_truncation)]
        self.scroll(whole as isize)
    }
}

impl Overlay for Sheet {
    fn key(&mut self, command: &Command, _: Mods, look: &Look) -> Then {
        let page = self.view.as_ref().map_or(1, |view| view.metrics.visible);
        let page = isize::try_from(page).unwrap_or(1).max(2) - 1;
        match command {
            Command::Close => Then::Close,
            Command::Insert(text) => {
                self.model.insert(text);
                self.filtered(look)
            }
            Command::Delete(motion) => {
                self.model.delete(matches!(motion, Motion::WordLeft));
                self.filtered(look)
            }
            Command::Up => self.scroll(-1),
            Command::Down => self.scroll(1),
            Command::Page(true) => self.scroll(-page),
            Command::Page(false) => self.scroll(page),
            Command::Edge(true) | Command::Move(Motion::LineStart) => self.scroll(isize::MIN),
            Command::Edge(false) | Command::Move(Motion::LineEnd) => self.scroll(isize::MAX),
            _ => Then::Stay,
        }
    }

    fn pointer(&mut self, did: PointerDid, _: &Look) -> Then {
        match did {
            PointerDid::Press(at, _) => {
                let on_panel = |view: &View| view.metrics.panel.contains(at);
                if self.view.as_ref().is_some_and(on_panel) {
                    Then::Stay
                } else {
                    Then::Close
                }
            }
            PointerDid::Scroll(lines) => self.wheel(lines),
            PointerDid::Move(_) | PointerDid::Release(..) => Then::Stay,
        }
    }

    /// Lays out again for another size or scale.
    fn resized(&mut self) {
        self.view = None;
    }

    fn draw(&mut self, pixels: &mut [u8], size: (u32, u32), look: &Look) {
        let view = self.view.get_or_insert_with(|| {
            View::new(
                size,
                look.scale,
                look.border,
                &look.theme,
                &look.text,
                &self.model,
            )
        });
        view.draw(pixels, size, &look.theme, &look.text, &self.model);
    }
}

/// Reads the list the compositor wrote.
fn read_sheet() -> Option<KeySheet> {
    let input = std::io::stdin();
    if input.is_terminal() {
        return None;
    }
    // One byte more than allowed, so that a longer one is refused and not cut.
    let limit = u64::try_from(MAX_SHEET_BYTES).unwrap_or(u64::MAX) + 1;
    let mut json = String::new();
    input.lock().take(limit).read_to_string(&mut json).ok()?;
    decode(&json)
}

/// Shows the list on stdin until it is closed.
///
/// # Errors
/// [`KeySheetError`] if there is no list, or the window cannot start or loses the compositor.
pub fn run_key_sheet(wayland_socket: Option<&Path>) -> Result<(), KeySheetError> {
    let sheet = Sheet {
        model: Model::new(read_sheet().ok_or(KeySheetError::NoList)?),
        view: None,
        scrolled: 0.0,
    };
    run(wayland_socket, KEY_SHEET_NAMESPACE, Covers::Screen, sheet)?;
    Ok(())
}
