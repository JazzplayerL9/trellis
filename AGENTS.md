# AGENTS.md — Contributor & Model-Handoff Operating Guide

This file exists so **any human developer or any AI model** can drop into `TrellisDesktop` cold, understand the exact state of the repository in under two minutes, and continue building safely without duplicating work or violating architectural invariants.

---

## 1. Mandatory Startup Checklist (Read First!)
Before modifying any code:
1. Read [`STATUS.md`](./STATUS.md) **down to the end of the newest Session Handoff Log entry**: **Active Work in Progress**, **Next Up (Ordered TODO)**, **Known Blockers / Environment Notes**, and the latest entry. Older entries live in [`docs/SESSION_LOG_ARCHIVE.md`](./docs/SESSION_LOG_ARCHIVE.md); read them only when relevant.
2. Check `git log --oneline -15` against the log: any commit newer than the latest log entry is unlogged work from an interrupted session. Log it before starting new work.
3. Read [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md) for the subsystem you are touching so you respect crate boundaries (especially compositor vs. shell separation and Privacy Blackout boundaries). It describes the *target* design; STATUS.md says what exists.
4. Run the verification gate to confirm a clean starting point:
   ```bash
   ./scripts/verify.sh     # crate boundaries, package recipe, fmt, clippy (also without features), tests, rustdoc
   ```

---

## 2. Engineering Rules & Modus Operandi

### Rule #0: Take the Best Behavior There Is, and Credit It
- This rule comes before all others. For **every behavior and every bug fix**, not only new subsystems, first read how the popular Linux desktops do it: **KDE**, **GNOME**, **Hyprland**, **Awesome**, **sway**, **niri**. Read their source, not your memory.
- Decide which does it best, say why, and model Trellis on it. Start with Awesome and Hyprland for tiling, with KDE for how a whole desktop fits together.
- Credit it in [`ATTRIBUTION.md`](./ATTRIBUTION.md). Code may be reused only where the license allows it (Hyprland BSD-3-Clause, sway MIT, each with its notice). Awesome, KWin, GNOME and niri are GPL: model the behavior, copy no code. Rule #5 has the details for new subsystems.

### Rule #1: Code Reads Like a Manual
- Every crate root (`lib.rs` / `main.rs`) MUST have module-level `//!` documentation explaining **what the crate owns, why it exists, what it intentionally does NOT own, and how it fits into Trellis**.
- Every public module, struct, enum, variant, trait, and function MUST have `///` rustdoc explaining **why** and **how**, invariants, edge cases, and `# Errors` / `# Panics` sections where applicable.
- `missing_docs = "warn"` is enabled workspace-wide and treated as an error in CI/Clippy checks.

### Rule #2: If There's a Way to Break It, Someone's Gonna Break It
- **No panics, anywhere:** Workspace lints warn on `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, `dbg_macro`, `print_stdout`, `print_stderr`, `pedantic`, and `nursery`, and `./scripts/verify.sh` turns every warning into an error. **This applies to tests too:** test functions return `Result` and use `?` / `ok_or(..)?`; do not add `#[allow(clippy::unwrap_used)]`. The only tolerated `unreachable!` is one forced by an external trait signature with no fallible return (currently Smithay's `XwmHandler::xwm_state`), with its invariant documented at the call site.
- **Prefer total, fallible APIs:** Use typed `thiserror` errors, `.get(...)`, saturating/checked arithmetic, bounded buffers, and explicit schema validation before state mutation.
- **Test adversarially:** Write unit and integration tests for malformed inputs, boundary values (`0`, `u32::MAX`, empty strings, duplicate IDs, zero-size rectangles, disconnect-while-focused, invalid regex, corrupted TOML, oversized IPC frames, Privacy Mode bypass attempts).
- **Mutation-testing mindset (`cargo mutants`):** Tests must assert *exact behavior and invariants* (not just `is_ok()`), so flipping a `<` to `<=`, deleting a guard clause, or swapping a bitmask causes a test failure.
- **Undefined-behavior verification (`cargo +nightly miri test`):** Run Miri over pure-Rust crates (`trellis-proto`, `trellis-comp` core) whenever touching bitwise math, parsers, ring buffers, or any `unsafe` boundary to catch UB, aliasing, or out-of-bounds bugs early.

### Rule #3: Rust 2024 Edition & Latest Compatible Crates
- All workspace crates use `edition.workspace = true` (**Rust 2024 Edition**).
- Declare shared dependencies in root `Cargo.toml` under `[workspace.dependencies]` at the latest compatible versions.

### Rule #4: Tone & Documentation Honesty
- Keep all docs **cautiously optimistic and factually grounded**. Clearly distinguish what is implemented and verified today vs. planned in later phases. Never overclaim security or resilience guarantees that are not yet tested.

### Rule #5: Research First (Learn From GNOME, KDE, Hyprland, XFCE, Niri, COSMIC & `dwl`)
- Before implementing any new desktop subsystem from scratch (compositor protocols, layer-shell, popups, XWayland, idle/lock/logind suspend, focus policy, input handling, session save/restore and reload, SNI tray, PipeWire mixer, Polkit, XDG portals, bootloader A/B), **research how mature Linux desktops solved the edge cases first**—specifically surveying **GNOME (Mutter/Shell)**, **KDE (KWin/Plasma)**, **Hyprland**, **XFCE**, **Niri**, **COSMIC**, and **`dwl`**.
- Record the borrowed insights, trade-offs, and upstream attribution in the crate's `//!` docs and [`ATTRIBUTION.md`](./ATTRIBUTION.md) (respecting our **MIT** license compatibility policy: never copy GPL/AGPL code into this MIT repository without explicit maintainer review).
- **Definition of done for a new subsystem:** an `ATTRIBUTION.md` row and a module-level `//!` research note. A subsystem without them is not finished.

### Rule #6: Versioned, Swappable Module Interfaces
- Every crate boundary and IPC wire contract MUST expose a well-defined, semantically versioned interface (`trellis_proto::contracts::CURRENT_PROTOCOL_VERSION` and trait contracts like `CompositorBackend` / `ConfigStore`).
- Never silently accept incompatible protocol versions; negotiate versions explicitly in `Hello` handshakes and return structured `incompatible_protocol` errors so modules can be swapped, mocked, or upgraded independently.

### Rule #7: Self-Test in an Isolated Headless Sandbox (Never Touch the User's Live Desktop)
- Always run desktop tests inside an isolated temporary runtime directory, temporary config, and a dedicated `HeadlessWaylandServer` (see `crates/trellis-comp/tests/`) so neither automated tests nor AI agents can disrupt the user's real session.
- Tests must never touch host-global state: no `systemctl --user set-environment`, no host `shpool` sessions, no real D-Bus system bus / PipeWire / bootloader files. Features with host side effects take an explicit opt-in that only live backends enable (e.g. `enable_xwayland(export_display_to_systemd)`, `set_terminal_persistence`).
- Prefer real-client end-to-end tests: a `wayland-client` driving the headless server, pixel checks on the composited frame (`composite_shm_overlays`), and simulated input via `HeadlessWaylandServer::{simulate_key, handle_pointer_*}`. When a test passes on the first run, break the code under test once to confirm it can fail.

### Rule #8: Branching Strategy (`dev` → `main`)
- All day-to-day development happens on the **`dev`** branch (or short-lived feature branches merged into `dev`).
- **Never commit work-in-progress directly to `main`.** Only merge `dev` into `main` when a milestone is complete and passes the full verification suite (`./scripts/verify.sh`, `cargo mutants`, and Miri on pure-Rust crates).

### Rule #9: Commit and Log As You Go
- Gate every commit on the verify script's **own** exit code: `./scripts/verify.sh && git commit ...` (not on a `grep` of its output, which hides failures).
- After every commit, append one line under the current session's STATUS.md log entry (`<hash> <what changed>`). Never finish two features without a log line: sessions end abruptly (token limits), and unlogged work is effectively lost to the next agent.
- Never push or merge to `main` without the user's go-ahead.

### Rule #10: Follow the Desktop Standards
- If most desktops follow a standard for something, so does Trellis: Wayland protocols (`wayland-protocols`, then the `wlr` ones), freedesktop.org specifications (desktop entries, icons, notifications, MIME defaults, autostart, portals, base directories), and the usual D-Bus interfaces. Look for one before designing anything of our own.
- An interface of our own is for what no standard covers, or covers without a guarantee we need (such as an approval bound to a real click). Say in its module docs which standard was looked at and what it lacks.
- Where Trellis has both, the standard one works by itself: other bars, lock screens and tools run on our compositor, and our shell runs on other compositors with whatever they offer.
- A standard never weakens a safety rule. Capture, input and clipboard protocols go through the same lock and Privacy Blackout gates as everything else.

### Rule #11: Usable in Pieces
- Take it all, take pieces, take one thing: logic that isn't tied to one program goes into a crate that works without the rest of Trellis running, with documentation and an example.
- Pieces may share a common crate (`trellis-proto`); keep it light. Don't split off what nobody would use alone.
- A new crate, or a new dependency between crates, needs a line in `scripts/check-deps.sh`; a new program needs one in `packaging/arch/PKGBUILD`. `verify.sh` checks both.

### Rule #12: Easy by Default
- People want things done for them. Every feature works without setup where it can, sets itself up with one confirmation where it can't, and is found without reading the documentation.
- Measure it: count the steps (keys, clicks, commands, files edited, things to know beforehand) from wanting something to having it, for the first time and for every time after. Put the numbers in the hand-over, and lower them before adding options.
- A default is what most people want. Options come second, behind "Advanced", and everything can be undone or set back to its default.
- When something is missing or fails, say what happened in plain words and offer to fix it, instead of naming a file to edit.
- Easy never means unasked: approvals, privacy and anything that costs money or leaves the computer stay visible and are the user's choice. Make those one clear question.

### Rule #13: Nothing Lives on One Computer
- The tracker is the [`handoff` branch](https://github.com/JazzplayerL9/trellis/tree/handoff): status, to-do in order of priority, decisions, builders' notes, plans. Anyone, with any AI model or none, must be able to continue from it alone.
- A new wish, decision, merge or finished piece changes the tracker in the same sitting. Unfinished work is saved to `wip/*` branches at every milestone.
- All of it is public: thinking and planning belong there. Personal files, quotes and opinions do not, nor private addresses, keys, home paths or places. Look before uploading.

---

## 3. Mandatory Handoff Protocol (Before Stopping or Switching Models!)
Whenever you finish a milestone, hit a stopping point, or approach context/token limits:
1. Run `./scripts/verify.sh` (must exit 0).
   For every pure-logic file you changed in `trellis-proto` or `trellis-comp` (`workspace.rs`, `layout.rs`, `tags.rs`, `rules.rs`, `privacy.rs`, `reload.rs`, `persistence.rs`, ...), run `cargo mutants -f <file> -- --offline` and record caught/missed in STATUS.md, or write `mutants NOT RUN: <reason>`. "Not installed" is not a reason: `cargo install cargo-mutants`.
2. Doc-drift check: did this change make the README status table, ROADMAP checkboxes, ARCHITECTURE "implemented vs. *(planned)*" markers, or crate `//!` module maps wrong? Fix them in the same session.
3. Update [`STATUS.md`](./STATUS.md):
   - Move finished tasks to **Completed**.
   - Update **Active Work in Progress** with exact file paths, partial states, or failing tests (if stopping mid-task).
   - Keep **Next Up (Ordered TODO)** sharply actionable.
   - Append a concise entry to **Session Handoff Log** (date, agent/model or author, what changed, verification output, and exact next recommended step).
4. Commit clean, atomic checkpoints to Git so `git log` mirrors `STATUS.md`. Move Session Log entries older than the newest five into `docs/SESSION_LOG_ARCHIVE.md` to keep STATUS.md cheap to read.
