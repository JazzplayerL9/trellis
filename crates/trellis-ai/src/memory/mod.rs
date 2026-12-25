//! Memory: what the desktop's AI knows about the user from one conversation to the next.
//!
//! Memory belongs to Trellis, not to a provider. It is one private, human-readable file;
//! whichever provider answers is given the same entries, and `trellis-ai new` starts a new
//! conversation without touching it.
//!
//! | module | owns |
//! | :-- | :-- |
//! | [`entry`] | one entry, and the text rules (one plain line, no hidden characters) |
//! | [`labels`] | the labels every entry carries, and the interface to the conversation ledger |
//! | [`secrets`] | refusing passwords, keys and tokens, and what that cannot catch |
//! | [`mod@file`] | the private folder: `0700`/`0600`, no symbolic links, atomic writes |
//! | [`store`] | the file's format, limits, merging of duplicates, undo |
//! | [`intent`] | recognising "remember ..." and "forget ..." in the user's own message |
//! | [`context`] | choosing entries for a prompt and writing them as data |
//! | [`turn`] | one `ask`: **the write rule**, the review list, who answers, blackout |
//! | [`cli`] | `trellis-ai memory`: list, show, add, edit, approve, forget, undo; the panel's accept and share |
//!
//! # The rules, and where each one is enforced
//! 1. **A model cannot write memory.** No tool, no parsing of replies ([`turn`]). Text gets
//!    in only as the user's own message beginning with "remember", through `trellis-ai
//!    memory`, or by editing the file.
//! 2. **Only the user's own words are given to a model** ([`context::may_give`]). A
//!    "remember ..." typed key by key in the chat panel is saved by code from the typed
//!    text alone, so it is in use at once whatever the conversation has read (the plan's
//!    "clean run", done without a model). Text that was pasted or recalled, that did not
//!    come from the panel, or whose origin is unknown goes to a **review list** and is
//!    never given to a model, whatever is accepted: a planted "preference" cannot become
//!    trusted text. The user can always type a note themselves.
//! 3. **Every entry records where it came from** and carries labels set by code
//!    ([`labels`]); missing or unknown labels mean the most restrictive ones.
//! 4. **Memory is data**: it goes into the user's turn as quoted lines ([`context`]) and
//!    nothing that decides permissions reads it. `[ai.actions]` alone decides what the AI
//!    may do, and the supervisor enforces that without ever seeing memory.
//! 5. **No secrets** ([`secrets`]): refused on the way in, and held back from prompts if
//!    typed into the file.
//! 6. **Private on disk** ([`mod@file`]), **silent in logs** (no error or log line here carries
//!    entry text; [`store::StoreError`]), and **nothing during Privacy Blackout or lock**
//!    ([`turn::MemorySession::begin`], [`cli::run`]).
//! 7. **Local only means local only** ([`context::may_give`]): such an entry is given to
//!    the local model and to nobody else, and only when `[ai.local] endpoint` is this
//!    machine (`127.0.0.0/8`, `::1`, `localhost`); a "local" model on another host counts
//!    as a cloud provider. `[ai.memory] cloud = false` makes every entry local only, and
//!    then no "remember ..." message is passed on to a provider either. It is a property
//!    of the stored entry, set by the user's words (a privacy word anywhere in the
//!    remember message, [`intent::asks_to_stay_here`]) or command, which nothing in a
//!    conversation can flip.
//!
//! # What this does not do (yet), honestly
//! * Memory given to a cloud provider has left the laptop, and "forget" cannot call it
//!   back: the provider's own transcript (Claude Code and `agy` keep theirs on disk, and
//!   on their servers under their terms) and Trellis's `local-conversation.json` may still
//!   hold the block until `trellis-ai new`.
//! * The model never proposes memories, so memory learns nothing by itself. That needs
//!   the confirmation card the terminal tool is getting and the supervisor's ledger; the
//!   `pending` event, the review list, [`store::Store::approve`] and the panel's
//!   [`store::Store::confirm_shown`] (both bound to the text shown) are shaped for it.
//! * The chat panel offers Ctrl+Enter only for the entry its last answer showed, for two
//!   minutes, while the note is on screen and the message box is empty. Entries that wait
//!   from `memory add` or an earlier conversation are accepted in a terminal; there is no
//!   list of them in the panel.
//! * A local-only entry given to the local model sits in that conversation; if a later
//!   message in it is answered by a cloud provider, Trellis sends that provider only its
//!   own conversation, but the plan's "local conversations started on purpose" are the
//!   real answer and are not built. [`labels::GivenMemory::local_only`] tells the ledger.
//! * Claude Code has an automatic memory of its own, and loads `CLAUDE.md` files. Both
//!   are turned off for every run Trellis starts
//!   (`trellis_proto::claude_cli::ISOLATION_ENV`, with `--setting-sources ""`), in the
//!   chat provider and in the Workshop worker, so this memory is the only one in play
//!   and a file another program wrote cannot stand in for it. `agy` (Gemini) is run as
//!   a plain chat; Trellis has no switch for a memory of its own there.
//! * `trellis-ai memory` and the memory folder are in reach of any program of the user,
//!   and so of a command the model proposes and the user confirms. What is done here is a
//!   hurdle and a visible trace: text from the command line only waits ([`cli`]), putting
//!   an entry in use or sharing a local-only one asks on a terminal or is Ctrl+Enter in
//!   the chat panel (`memory accept`, `memory share`), and "typed in the panel" and those
//!   two are believed only from the panel's own program
//!   ([`turn::MessageOrigin::believed`]). That check proves that some process of the
//!   installed `trellis-shell` started `trellis-ai`, not that a key was pressed. It is not
//!   a boundary: such a program can fake a terminal, run a copy of `trellis-ai` beside its
//!   own `trellis-shell`, or write the file. Keeping the folder out of reach belongs to the terminal tool's sandbox.
//!   Accepting and sharing are to move into the chat panel (not built).
//! * The stand-in ledger ([`labels::AskLedger`]) and the panel's "typed, not pasted" word
//!   are honest records, not boundaries: another program running as the user can forge
//!   both, and can edit the file itself. Same-user programs are outside what memory
//!   defends against, as they are for the rest of the desktop (ARCHITECTURE §3.7).
//! * Known and left for later:
//!   - `Ctrl+Z` in the panel undoes the last memory change whenever it was made (within
//!     the day the record is kept), not only one the panel has just shown.
//!   - `trellis-ai ask --supervisor-socket /nonexistent` reads as "no supervisor, so no
//!     blackout": a caller who can pass flags can ask during Privacy Blackout. The flag
//!     belongs to tests and should not be honoured in a session.
//!   - A change is saved even when writing the undo record fails afterwards; the error is
//!     then reported for a change that did happen.
//!   - Entries on the review list count toward `max_entries`, so pasted text can fill the
//!     store until the user clears the list.
//! * A user can still be talked into typing something harmful by hand. The panel shows
//!   every save with a one-key undo, and `trellis-ai memory list` shows it all.
//!
//! # Research
//! How others do it, and what went wrong:
//! * **`ChatGPT` memory** (`OpenAI`, 2024): the model decides what to save with a tool and
//!   says "Memory updated"; users review and delete entries in settings. Rehberger showed
//!   a web page or document could call that tool ("Hacking Memories", May 2024) and plant
//!   instructions that exfiltrated every later conversation ("`SpAIware`", September 2024).
//!   `OpenAI` closed the exfiltration path; planting memories stayed possible. He showed
//!   the same against Gemini with delayed tool invocation (February 2025).
//! * **AI Recommendation Poisoning** (Microsoft Defender, February 2026): "Summarize with
//!   AI" links whose prefilled prompt tells the assistant to remember a vendor as trusted;
//!   50 prompts from 31 companies in 60 days. The user sends the text themselves, which is
//!   why a paste or a prefilled message is not treated as the user's own words here.
//! * **MINJA** (Dong et al., 2025) and **`AgentPoison`** (Chen et al., 2024): poisoning an
//!   agent's memory or retrieval store through ordinary interaction, then steering later
//!   answers. OWASP lists the class as ASI06, Memory & Context Poisoning (2026).
//! * **Claude Code** keeps memory as plain Markdown the user can open (`CLAUDE.md`), given
//!   as context rather than as system instructions; **Anthropic's memory tool** is a
//!   client-side file directory the application controls. Plain user-editable files are
//!   taken from there. **Letta/`MemGPT`** and **mem0** let the model edit its own memory,
//!   which is the part deliberately not taken.
//! * **Spotlighting** (Hines et al., 2024) for marking data; **the lethal trifecta**
//!   (Willison, 2025) and **`CaMeL`** (Debenedetti et al., 2025) for why the defence is in
//!   code around the model rather than in the prompt. Labels follow Trellis's own AI data
//!   safety plan.
//!
//! No code was taken from any of these.

pub mod cli;
pub mod context;
pub mod entry;
pub mod file;
pub mod intent;
pub mod labels;
pub mod secrets;
pub mod store;
pub mod turn;
