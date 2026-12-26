//! # trellis-speak
//!
//! The built-in voice for spoken AI replies. It loads the speech model once, stays resident
//! while the chat panel is in use, and plays each sentence as soon as it is handed over. The same
//! program lists, changes and tries out the voices it can speak with.
//!
//! ## Why a process of its own
//! Starting a speech program for every reply cost 2.5 s before the first sound, nearly all of it
//! loading the model. The model also takes a few hundred MB and brings ONNX Runtime with it,
//! neither of which belongs in `trellis-shell`: here they go away with the process, after a few
//! idle minutes ([`worker::IDLE_EXIT`]).
//!
//! ## What it owns
//! - [`profile`], [`built_in`], [`cast`]: what makes a voice, those that come with the program, and
//!   the model's own.
//! - [`voices`], [`store`]: the user's choice and changes, their file (`voices.toml`) and undo.
//! - [`style`]: a voice's way of talking, for the AI, if the user switched that on.
//! - [`command`]: `trellis-speak list`, `use`, `set`, `sample` and the rest.
//! - [`effect`], [`pitch`]: the robot effect. It needs only samples.
//! - [`settings`] and [`lexicon`]: what a running voice goes by: the chosen voice, or that of
//!   `~/.config/cadenzia/say.conf`, and pronunciations (`lexicon.tsv`). Changes are heard from the
//!   next sentence on.
//! - [`files`]: whether the speech model is there.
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
//! ## Pieces
//! Without the `engine` feature (on by default) there is no speech model in the build and
//! `worker` and `measure` are left out: enough to choose voices, ask a running one to speak, or
//! use the effect (`examples/robot_effect.rs`). `trellis-settings` does that. Nothing here needs
//! the rest of Trellis to run.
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

pub mod built_in;
pub mod cast;
pub mod command;
pub mod effect;
pub mod files;
pub mod lexicon;
#[cfg(feature = "engine")]
pub mod measure;
pub mod pieces;
pub mod pitch;
pub mod player;
pub mod profile;
pub mod quiet;
pub mod settings;
pub mod share;
pub mod store;
pub mod style;
#[cfg(test)]
mod testing;
pub mod units;
pub mod voices;
#[cfg(feature = "engine")]
pub mod worker;
