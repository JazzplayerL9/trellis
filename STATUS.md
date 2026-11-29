# Trellis Desktop — Live Status & Model Handoff Log

> **Purpose:** Single source of truth for human developers and AI models picking up work mid-stream. Always read this file and [`AGENTS.md`](./AGENTS.md) first, and update this file before ending any session.

---

## Current Phase
**Phase 1 — Minimal `dwl`-Style Rust Core, Hot-Reload Supervisor & Live `egui` Bar** *(Core Foundation Complete; Smithay Live Backend + Layer-Shell Surface Next)*

## Active Work in Progress
- None — clean handoff checkpoint reached! All 4 Phase 1 crates compile with zero Clippy warnings (`pedantic` + `nursery` + no `unwrap`/`expect`/`panic`/indexing + `missing_docs`), pass 43 unit & integration tests, generate clean rustdoc, and achieve 100% mutation kill rate on `PrivacyGate` and `TagMask`.

## Completed
- [x] Full architectural blueprint finalized in [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md) and roadmap in [`docs/ROADMAP.md`](./docs/ROADMAP.md)
- [x] Git repo initialized at `/home/zajones/Projects/TrellisDesktop` with remote `git@github.com:JazzplayerL9/trellis.git`
- [x] Engineering & model-handoff rules documented in [`README.md`](./README.md), [`AGENTS.md`](./AGENTS.md), and [`CONTRIBUTING.md`](./CONTRIBUTING.md) (including Rule #2 adversarial testing, Rule #5 Research-First surveying GNOME/KDE/Hyprland/XFCE/Niri/COSMIC/`dwl`, Rule #6 Versioned Swappable Contracts, and Rule #7 Isolated Headless Sandbox Self-Testing)
- [x] Workspace `Cargo.toml` configured for **Rust 2024 Edition** (`rust-version = "1.95"`) with harsh workspace Clippy lints and latest compatible crate versions
- [x] **`trellis-proto`** (`crates/trellis-proto`):
  - Declarative `TrellisConfig` (`theme`, `bar` with reorderable `BarModule`s, `tiling`, `input`, `privacy`, regex `rules`, `autostart`), strict semantic validation, and `schemars` JSON Schema generation
  - Versioned swappable contracts (`contracts.rs`: `CURRENT_PROTOCOL_VERSION = 0.1.0`, `ProtocolVersion::accepts_client`, `ConfigStore`, `CompositorBackend`)
  - Reactive State Graph (`StateSnapshot`, `StateDelta`, `WmState`, `PrivacyState`, `AiStatusState`, bounded `HealthRingBuffer`)
  - Bounded newline-delimited JSON IPC (`MAX_IPC_FRAME_BYTES = 1 MiB`)
  - 15 adversarial unit tests passing
- [x] **`trellis-supervisor`** (`crates/trellis-supervisor`):
  - `SupervisorBroker` with in-memory TOML validation before swap, previous-config retention on error, and structured health event emission
  - Async Unix socket server with bounded streaming line reader (OOM defense), SemVer `Hello` handshake enforcement (`incompatible_protocol`), role-based Privacy Blackout gate, and instant AI/MCP socket severance on blackout
  - `notify` parent-directory config watcher + safe fallback to defaults on corrupt startup config
  - 4 async Unix-socket integration tests passing
- [x] **`trellis-comp`** (`crates/trellis-comp`):
  - Pure-Rust `dwl`-modeled core (`TagMask`, overflow-safe `layout::solve_layout` + `center_rect`, `CompiledRuleSet` + auto-float dialogs/PiP, `PrivacyGate` with independent hotkey/lock triggers & post-blackout clipboard mask, `CompositorCore` with smart dock/undock origin recall, named scratchpads, terminal window swallowing, urgency indicators, `CompositorBackend` impl)
  - 19 unit tests passing; **`cargo mutants` on `privacy.rs` + `tags.rs`: 49 caught, 0 missed (7 unviable)**
- [x] **`trellis-shell`** (`crates/trellis-shell`):
  - Event-driven `egui 0.37` + `eframe` (`wgpu 30`) status bar displaying 1–9 tags (selected/occupied/urgent), `dwl` layout symbol, focused window title, Privacy Blackout badge, AI Status & Quota pill, health warning badge, and clock
  - Live `ResolvedTheme` conversion with corrupted-hex fallback + reconnecting supervisor IPC client
  - 5 unit tests passing
- [x] `systemd/` login manager session templates (`trellis.desktop`, `trellis-session.target`, `trellis-supervisor.service`, `trellis-shell.service`)

## Next Up (Ordered TODO)
1. **Run `cargo mutants`** on the remaining pure logic modules (`trellis-proto/src/config.rs`, `trellis-proto/src/contracts.rs`, `trellis-comp/src/layout.rs`, `trellis-comp/src/rules.rs`, `trellis-comp/src/workspace.rs`) and add tests for any missed mutants.
2. **Research-First (Rule #5) for Phase 1.3b (`trellis-comp` Smithay Backend):** Survey how **Niri**, **COSMIC (`cosmic-comp`)**, **Hyprland**, **GNOME Mutter**, **KDE KWin**, and **`dwl`** handle Smithay/wlroots nested dev mode, headless virtual outputs, `wlr-layer-shell-v1`, `xdg-decoration-unstable-v1`, and `libinput` hotplug; document findings in `docs/RESEARCH_COMPOSITOR.md`.
3. **Wire Smithay into `trellis-comp` (Phase 1.3b):**
   - Fetch latest compatible `smithay` crate (requires network for initial `cargo fetch`).
   - Implement `--headless` (virtual Wayland display + off-screen virtual output + `wlr-screencopy` PNG capture) FIRST so agents and CI can self-test Trellis in an isolated `/tmp/trellis-test-*` `XDG_RUNTIME_DIR` without ever touching the user's live desktop!
   - Implement `--nested` (`winit` dev window) and feature-gated `--drm` (`libseat` / DRM/KMS).
4. **Build Isolated Self-Test Harness (`trellis-test-harness` / integration test):**
   - Boot `trellis-supervisor` + `trellis-comp --headless` + `trellis-shell` in a throwaway `XDG_RUNTIME_DIR`.
   - Simulate keystrokes/pointer actions, hot-reload `config.toml`, toggle Privacy Blackout, capture PNG screenshots via `wlr-screencopy`, and assert UI state via `AccessKit` / `egui_kittest`.
   - Save compelling real screenshots to `docs/screenshots/` and embed them in `README.md`.
5. **Upgrade `trellis-shell` Surface to `wlr-layer-shell-v1` (Phase 1.4b):**
   - Research COSMIC / Waybar / Hyprpanel layer-shell anchoring & multi-monitor bar spawning, then add `smithay-client-toolkit` layer-shell backend alongside the existing `eframe` preview runner.

## Known Blockers / Environment Notes
- **Host toolchain:** `rustc 1.100.1` (Edition 2024), `cargo-mutants 27.1.0`, `nightly-x86_64-unknown-linux-gnu` with `miri` + `rust-src` installed and sysroot cached (`~/.cache/miri`), Arch Linux.
- **Branching policy:** Develop on `dev`; merge into `main` only after an adequately tested milestone.
- **Installed system libs:** `wayland-server 1.26.0`, `wayland-client 1.26.0`, `xkbcommon 1.13.2`, `libinput 1.32.0`, `libudev 262`, `gbm 26.3.1`, `libdrm 2.4.134`, `libpipewire-0.3 1.6.12`, `dbus-1 1.16.4`, `vulkan 1.4.363`.
- **Missing optional system lib:** `libseat` is not installed (`sudo pacman -S seatd` needed when enabling bare-metal DRM/libseat backend later; `--headless` and `--nested` do NOT require `libseat`).
- **Sandbox note:** `~/.cargo/registry/src` is read-only inside standard sandbox mode; adding *new* crates from crates.io requires a one-time unsandboxed `cargo fetch`, after which `cargo clippy --offline`, `cargo test --offline`, `cargo doc --offline`, and `cargo mutants -- --offline` all run cleanly sandboxed.

---

## Session Handoff Log

### 2026-11-28 — Session 1 (Architecture, Repo Bootstrap & Phase 1 Core Foundation)
- **Author:** AI Assistant + User (`zajones`)
- **What Changed:**
  - Completed architectural interview, chose **Trellis Desktop**, surveyed prior art (`egui_mcp`/`AccessKit`, Cupertino, `smithay-egui`, `Ephemera`/`Moldable`, `ai-usagebar`, `morluto/rea`, CraftAnything).
  - Created `/home/zajones/Projects/TrellisDesktop`, added remote `origin = git@github.com:JazzplayerL9/trellis.git`, and authored full continuity/manual docs (`README.md`, `AGENTS.md`, `CONTRIBUTING.md`, `STATUS.md`, `docs/ARCHITECTURE.md`, `docs/ROADMAP.md`).
  - Implemented and tested `trellis-proto`, `trellis-supervisor`, `trellis-comp` (pure `dwl` core + `PrivacyGate`), `trellis-shell` (`egui 0.37` + `wgpu 30` hot-reload status bar), and `systemd/` templates.
- **Verification Results:**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`: **PASS (0 warnings)**
  - `cargo test --workspace --offline`: **PASS (43/43 tests — 15 proto, 19 comp, 5 shell, 4 supervisor integration)**
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`: **PASS (0 warnings)**
  - `cargo mutants -p trellis-comp -f crates/trellis-comp/src/privacy.rs -f crates/trellis-comp/src/tags.rs -- --offline`: **PASS (49 caught, 0 missed, 7 unviable)**
  - `MIRIFLAGS="-Zmiri-disable-isolation" cargo +nightly miri test -p trellis-comp -p trellis-proto --lib --offline`: **PASS (34/34 tests — 19 comp + 15 proto, 0 UB, 0 leaks)**
- **Recommended Next Step:** All work now happens on **`dev`** (merging to `main` only on tested milestones). Start with TODO #1 (`cargo mutants` on remaining pure modules) or jump straight into TODO #2 & #3 (researching GNOME/KDE/Hyprland/XFCE/Niri/COSMIC/`dwl` compositor patterns + wiring Smithay `--headless` virtual Wayland self-test mode into `trellis-comp`).
