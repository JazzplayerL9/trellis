//! The chat panel (`Super+Space`, `trellis-shell --chat`): ask the desktop's AI from anywhere.
//!
//! A panel on the right edge, a `top` layer surface that gets the keyboard when it opens and
//! shares it (`on_demand`): clicking a window or a focus chord hands the keyboard over while the
//! panel stays open, drawn dimmed. Clicking it or `Super+Space` hands it back. `Super+Space` or
//! Escape in the focused panel closes it and the previous window gets the keyboard.
//!
//! # How it fits together
//! `trellis-comp` handles the chord and signals the resident panel process over a datagram
//! socket, or starts it ([`trellis_proto::chat_signal`]). The panel runs `trellis-ai ask
//! --events` for each question and shows the [`trellis_proto::ai_events`] it prints. It never
//! talks to a model, a tool or the network itself. For what the AI proposes it has a
//! connection to the supervisor of its own ([`confirm`]).
//!
//! | module | owns |
//! | :-- | :-- |
//! | [`app`] | the process: event loop, surface, what each action does |
//! | `handlers` | Wayland protocol events |
//! | [`control`] | one instance per display, the signal socket |
//! | [`model`] | the conversation and its rules |
//! | [`selection`] | selecting text with the mouse, to copy it |
//! | [`editor`], [`keys`], [`keyboard`] | the message box, key bindings, xkb and repeat |
//! | [`clean`], [`markdown`], [`layout`], [`render`] | from untrusted text to pixels |
//! | [`runner`], [`group`] | running and stopping `trellis-ai` with everything it started |
//! | [`confirm`], `card` | what the AI proposes: the user's decision, how it is shown |
//! | [`listen`], `listening` | push to talk: recording, local recognition; its place in the panel |
//! | `hold` | talking approves nothing |
//! | [`typed`], `web_notes` | web lookups: what the user typed for one, what they see of it |
//! | [`voice`] | speaking replies (`[ai.voice]`), with the built-in voice or a command |
//! | [`workshop`] | `/workshop FOLDER` and `/chat`: which kind of conversation this is |
//! | [`sentences`], [`resident`] | sentences of a reply as they complete; the `trellis-speak` process |
//!
//! # Privacy
//! During Privacy Blackout the panel opens only to say so: the conversation is hidden, nothing
//! can be sent, and a reply that was running has been stopped. `trellis-ai` checks for itself as
//! well, before every provider. When the session locks the panel closes and a
//! running reply is stopped. Conversations are kept in memory only (what a provider
//! remembers is `trellis-ai`'s business), and message contents are never logged. Replies are
//! untrusted text: escape sequences are removed ([`clean`]), links are shown but never opened.
//!
//! # Research (Rule #5); see `ATTRIBUTION.md`
//! - `SwayNotificationCenter` (GPL-3.0, behaviour only): a resident daemon with a hidden
//!   control centre that a client toggles, on a layer surface with exclusive keyboard focus, so
//!   its keys work without a click. Trellis uses the same shape.
//! - `fuzzel` (MIT, behaviour only): `wl_shm` drawing with no toolkit, key repeat on the
//!   client with the compositor's `repeat_info`, a newer key taking the repeat over.
//! - niri, sway and Hyprland give `on_demand` layer surfaces the keyboard when they map or are
//!   clicked and take it when a window is focused; see `trellis-comp`'s `layer_shell.rs`.
//! - GNOME Shell and KDE `KRunner` close their modal panels on Escape and on the chord that
//!   opened them, and hand focus back to the window that had it.
//! - `egui`/`eframe` (used by the drawer) was not used here: it brings up `wgpu` first, which
//!   takes far longer than drawing this panel in software.

pub mod app;
mod card;
pub use trellis_proto::clean_text as clean;
pub mod confirm;
pub mod control;
pub mod editor;
pub mod fonts;
pub mod group;
pub(crate) mod handlers;
pub mod hold;
pub mod input_layout;
pub mod keyboard;
pub mod keys;
pub mod layout;
pub mod listen;
mod listening;
pub mod markdown;
pub mod model;
pub mod offer;
mod outgoing;
pub mod presence;
mod quiet;
pub mod render;
pub mod resident;
pub mod runner;
pub mod selection;
pub mod sentences;
mod settings;
pub mod thread;
mod thread_bar;
pub mod typed;
pub mod voice;
mod web_notes;
pub mod workshop;

pub use app::{ChatError, run_chat_panel};
