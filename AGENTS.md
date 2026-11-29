# AGENTS.md — Contributor & Model-Handoff Operating Guide

This file exists so **any human developer or any AI model** can drop into `TrellisDesktop` cold, understand the exact state of the repository in under two minutes, and continue building safely without duplicating work or violating architectural invariants.

---

## 1. Mandatory Startup Checklist (Read First!)
Before modifying any code:
1. Read [`STATUS.md`](./STATUS.md) from top to bottom — specifically **Active Work in Progress**, **Next Up (Ordered TODO)**, **Known Blockers / Environment Notes**, and the latest **Session Handoff Log** entry.
2. Read [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md) for the subsystem you are touching so you respect crate boundaries (especially compositor vs. shell separation and Privacy Blackout boundaries).
3. Run the verification baseline to confirm a clean starting point:
   ```bash
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo doc --workspace --no-deps
   ```

---

## 2. Engineering Rules & Modus Operandi

### Rule #1: Code Reads Like a Manual
- Every crate root (`lib.rs` / `main.rs`) MUST have module-level `//!` documentation explaining **what the crate owns, why it exists, what it intentionally does NOT own, and how it fits into Trellis**.
- Every public module, struct, enum, variant, trait, and function MUST have `///` rustdoc explaining **why** and **how**, invariants, edge cases, and `# Errors` / `# Panics` sections where applicable.
- `missing_docs = "warn"` is enabled workspace-wide and treated as an error in CI/Clippy checks.

### Rule #2: If There's a Way to Break It, Someone's Gonna Break It
- **No panics in production code:** Workspace lints warn/deny `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `indexing_slicing`, `dbg_macro`, `print_stdout`, `print_stderr`, `pedantic`, and `nursery`.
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
- Before implementing any new desktop subsystem from scratch (compositor protocols, layer-shell, idle/lock/logind suspend, SNI tray, PipeWire mixer, Polkit, XDG portals, bootloader A/B), **research how mature Linux desktops solved the edge cases first**—specifically surveying **GNOME (Mutter/Shell)**, **KDE (KWin/Plasma)**, **Hyprland**, **XFCE**, **Niri**, **COSMIC**, and **`dwl`**.
- Record the borrowed insights, trade-offs, and upstream attribution in the crate's `//!` docs and [`ATTRIBUTION.md`](./ATTRIBUTION.md) (respecting our **MIT** license compatibility policy: never copy GPL/AGPL code into this MIT repository without explicit maintainer review).

### Rule #6: Versioned, Swappable Module Interfaces
- Every crate boundary and IPC wire contract MUST expose a well-defined, semantically versioned interface (`trellis_proto::contracts::CURRENT_PROTOCOL_VERSION` and trait contracts like `CompositorBackend` / `ConfigStore`).
- Never silently accept incompatible protocol versions; negotiate versions explicitly in `Hello` handshakes and return structured `incompatible_protocol` errors so modules can be swapped, mocked, or upgraded independently.

### Rule #7: Self-Test in an Isolated Headless Sandbox (Never Touch the User's Live Desktop)
- Always run desktop tests inside an isolated temporary `XDG_RUNTIME_DIR`, temporary `config.toml`, and dedicated headless Wayland display (`trellis-comp --headless` once Smithay backend lands in Phase 1.3b) so neither automated tests nor AI agents can disrupt the user's real Wayland session.
- Prefer automated interaction testing via virtual input (`virtual-keyboard-v1` / `virtual-pointer-v1`), `wlr-screencopy` PNG visual verification, and `AccessKit` / `egui_kittest` semantic UI assertions.

### Rule #8: Branching Strategy (`dev` → `main`)
- All day-to-day development happens on the **`dev`** branch (or short-lived feature branches merged into `dev`).
- **Never commit work-in-progress directly to `main`.** Only merge `dev` into `main` when a milestone is complete and passes the full verification suite (`cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`, `cargo mutants`, and Miri on pure-Rust crates).

---

## 3. Mandatory Handoff Protocol (Before Stopping or Switching Models!)
Whenever you finish a milestone, hit a stopping point, or approach context/token limits:
1. Run:
   ```bash
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
   ```
   *(If `cargo mutants` is installed and you touched pure logic crates like `trellis-proto` or `trellis-comp`, run `cargo mutants -p <crate>` and record any surviving mutants in `STATUS.md`.)*
2. Update [`STATUS.md`](./STATUS.md):
   - Move finished tasks to **Completed**.
   - Update **Active Work in Progress** with exact file paths, partial states, or failing tests (if stopping mid-task).
   - Keep **Next Up (Ordered TODO)** sharply actionable.
   - Append a concise entry to **Session Handoff Log** (date, agent/model or author, what changed, verification output, and exact next recommended step).
3. Commit clean, atomic checkpoints to Git when appropriate so `git log` mirrors `STATUS.md`.
