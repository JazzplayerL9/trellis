//! # `trellis-draw`: text, shapes and icons without a GPU
//!
//! Draws into a plain byte slice in the layout of `wl_shm`'s `Argb8888`, which is what a bar, a
//! lock screen or a notification hands to a Wayland compositor. Any other use of such a slice
//! works too; `examples/card.rs` writes a PNG file.
//!
//! ## What it owns
//! - [`canvas`]: [`Canvas`](canvas::Canvas), bounds-checked fills, blending, rounded rectangles.
//! - [`text`] (feature `text`, default): [`TextRenderer`](text::TextRenderer), which finds a font,
//!   shapes, measures, shortens and draws one line of text, with anti-aliasing and fallback fonts.
//! - [`pixel_font`]: a small built-in font for when no other can be loaded, so that a surface
//!   never shows nothing.
//! - [`icon`]: decoding and scaling icons (PNG, `StatusNotifierItem` pixmaps) and finding them in
//!   the freedesktop icon themes.
//!
//! ## What it does not own
//! Windows, layout and input: the caller brings the buffer and decides what goes where. There is
//! no line wrapping, no right-to-left text, no colour emoji and no SVG.
//!
//! ## What it needs
//! Nothing at build time. At run time `fc-match` (fontconfig) finds the configured font; without
//! it a few usual font paths are tried, then the built-in font is used. No Wayland, no toolkit
//! and no other crate of Trellis. Colours are [`Color32`], the type `egui` uses.
//!
//! Nothing here panics or writes outside the slice, whatever the sizes. The crate is not
//! API-stable: pin the version.

pub mod canvas;
pub mod icon;
pub mod pixel_font;
#[cfg(feature = "text")]
pub mod text;

pub use ecolor::Color32;

/// Largest integer buffer scale surfaces are drawn at (matches `display.scale`'s cap).
pub const MAX_BUFFER_SCALE: u32 = 4;
