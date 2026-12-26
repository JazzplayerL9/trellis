//! # trellis-speak
//!
//! The built-in voice for spoken AI replies. It loads the speech model once, stays resident
//! while the chat panel is in use, and plays each sentence as soon as it is handed over.
//!
//! ## Without the voice
//! `default-features = false` leaves out the model, ONNX Runtime and every other dependency. What
//! remains works on text and samples of any speech program: [`units`], [`pieces`], [`quiet`],
//! [`lexicon`] and [`player`] (`examples/spell_out.rs`). With the `voice` feature the program needs
//! `pw-cat` and the model files (see [`settings`]), but no Trellis session.
//!
//! The crate is not API-stable: pin the version.
//!
//! ## Why a process of its own
//! Starting a speech program for every reply cost 2.5 s before the first sound, nearly all of it
//! loading the model. The model also takes a few hundred MB and brings ONNX Runtime with it,
//! neither of which belongs in `trellis-shell`: here they go away with the process, after a few
//! idle minutes ([`worker::IDLE_EXIT`]).
//!
//! ## What it owns
//! - [`settings`] and [`lexicon`]: the user's voice (`~/.config/cadenzia/say.conf`) and
//!   pronunciations (`lexicon.tsv`), the same files `trellis-say` reads. Changes are heard from
//!   the next sentence on.
//! - [`units`]: quantities said in words, `0.4mm` as "0.4 millimeters".
//! - [`pieces`]: cutting a sentence of a reply so the first sound comes early and the rest is
//!   ready in time. Announcements (`--say`) are not cut: they start later instead.
//! - [`quiet`]: trimming the silence where a sentence was cut.
//! - [`player`]: feeding audio to a player process in real time, and silencing it at once.
//! - [`worker`]: the queue between requests, the model and the player.
//! - [`measure`]: `--measure`, what a listener would have noticed.
//! - [`share`]: being the session's only voice, so the panel and `trellis-say` never talk over
//!   each other.
//!
//! ## What it does not own
//! What to say. The panel sends plain sentences ([`trellis_proto::speech`]) and decides about
//! privacy, muting and replies. This process has no network access code and never records.
//!
//! ## Research (Rule #5); see `ATTRIBUTION.md`
//! - `cadenzia` (MIT): the synthesis itself, and the idea of its `live_stream` example that a
//!   reply is spoken clause by clause while it is still being written.
//! - Speech Dispatcher: output modules are resident processes per synthesizer, told `STOP` on a
//!   pipe; a stop drops the queue as well as the current sentence.
//! - `pw-cat` (`PipeWire`, MIT): plays raw samples from stdin. It reads whole buffers and blocks
//!   until they are full, which is why [`player`] keeps it fed with silence between sentences.

pub mod lexicon;
#[cfg(feature = "voice")]
pub mod measure;
pub mod pieces;
pub mod player;
pub mod quiet;
#[cfg(feature = "voice")]
pub mod settings;
#[cfg(feature = "voice")]
pub mod share;
pub mod units;
#[cfg(feature = "voice")]
pub mod worker;
