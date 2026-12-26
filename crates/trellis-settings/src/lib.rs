//! # trellis-settings
//!
//! The settings window. It has one page so far, "Voice": choose who speaks with one click and
//! hear it, try a sentence of your own, and change the voice under "Advanced".
//!
//! ## What it owns
//! - [`page`]: what a page is, and the window around it.
//! - [`controls`]: a control for any [`trellis_proto::settings_field::Field`]. A later page is a
//!   list of fields from the configuration's schema, and needs no control of its own.
//! - [`voice`]: the voice page: what it does ([`voice::VoicePage`]) apart from how it looks.
//! - [`look`]: the colours of `trellis.toml`.
//!
//! ## What it does not own
//! The settings themselves. The voices, their limits and their file are `trellis-speak`'s, which
//! has the same commands for the terminal. It speaks through the `trellis-speak` program and
//! downloads through `trellis-voice-setup`, so neither the speech model nor network code is in
//! here. It runs without the rest of Trellis, on any desktop.
//!
//! ## Rules for pages
//! - One click does it. What a click changes is saved at once and can be undone, so there is no
//!   "Save" and no question first.
//! - What most people never need is behind "Advanced", and every value there can be set back.
//! - What is missing is offered, not explained.
//!
//! ## Research (Rule #5); see `ATTRIBUTION.md`
//! - GNOME's Human Interface Guidelines and KDE's System Settings: changes in GNOME apply at once,
//!   KDE has an "Apply" button and marks what differs from the default. This does the first, and
//!   takes the mark from the second.

pub mod controls;
pub mod look;
pub mod page;
pub mod voice;
