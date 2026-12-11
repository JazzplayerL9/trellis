# Trellis Desktop — Live Status & Model Handoff Log

> **Purpose:** Single source of truth for human developers and AI models picking up work mid-stream. Always read this file and [`AGENTS.md`](./AGENTS.md) first, and update this file before ending any session.

---

## Current Phase
**Phase 2 + Phase 3 Live Self-Hosting** *(Running bare-metal on Arch Linux `--drm` with auto-`HiDPI`, multi-client tiling, clickable workspace bar, and `trellis-rhai-host`)*

## Active Work in Progress
- **Milestone 6 complete on `dev`:** Wayland `ext-idle-notify-v1` inactivity timers & automatic idle screen locking (`PrivacyConfig::idle_lock_timeout_secs`), `trellis-safe-shell` fallback screen locker (`--lock`) & interactive safe-mode recovery (`Super+Ctrl+Shift+R`), and `trellis-rescue-tui` minimal TTY recovery console (`crates/trellis-boot-guard/src/rescue.rs`) implemented and verified.
- **Ordered next-up queue:** Milestone 7 — **Remaining review gaps & `XWayland` / `zbus` / `trellis-mcp` items** (fractional `wl_shm` scale, popup keyboard grabs, destructive keybind confirmation, X11 move/resize requests, NetworkManager/BlueZ/backlight/`wlr-gamma-control`, and gated `trellis-mcp`).

## Completed
- [x] Full architectural blueprint finalized in [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md) and roadmap in [`docs/ROADMAP.md`](./docs/ROADMAP.md)
- [x] Git repo initialized at `/home/zajones/Projects/TrellisDesktop` with remote `git@github.com:JazzplayerL9/trellis.git`
- [x] Engineering & model-handoff rules documented in [`README.md`](./README.md), [`AGENTS.md`](./AGENTS.md), and [`CONTRIBUTING.md`](./CONTRIBUTING.md) (including Rule #2 adversarial testing, Rule #5 Research-First surveying GNOME/KDE/Hyprland/XFCE/Niri/COSMIC/`dwl`, Rule #6 Versioned Swappable Contracts, and Rule #7 Isolated Headless Sandbox Self-Testing)
- [x] Workspace `Cargo.toml` configured for **Rust 2024 Edition** (`rust-version = "1.95"`) with harsh workspace Clippy lints and latest compatible crate versions
- [x] **`trellis-proto`** (`crates/trellis-proto`):
  - Declarative `TrellisConfig` (`theme`, `bar` with reorderable `BarModule`s, `tiling`, `input`, `privacy`, regex `rules`, `autostart`), strict semantic validation, and `schemars` JSON Schema generation
  - Versioned swappable contracts (`contracts.rs`: `CURRENT_PROTOCOL_VERSION = 0.1.0`, `ProtocolVersion::accepts_client`, `ConfigStore`, `CompositorBackend`) and organic Living Tool Lifecycle contract (`tool_lifecycle.rs`: `Ephemeral`, `Pinned`, `ColdStorage`, `CompostedConcept` with `ConceptCard`, `GraduatedProject`, `ToolSurfaceMode::SlideOut`, unambiguous active slugs)
  - Reactive State Graph (`StateSnapshot`, `StateDelta`, `WmState`, `PrivacyState`, `AiStatusState`, bounded `HealthRingBuffer`)
  - Bounded newline-delimited JSON IPC (`MAX_IPC_FRAME_BYTES = 1 MiB`)
  - Adversarial unit tests (including 7/7 `cargo mutants` caught on `contracts.rs`)
- [x] **`trellis-supervisor`** (`crates/trellis-supervisor`):
  - `SupervisorBroker` with in-memory TOML validation before swap, previous-config retention on error, and structured health event emission
  - Async Unix socket server with bounded streaming line reader (OOM defense), SemVer `Hello` handshake enforcement (`incompatible_protocol`), role-based Privacy Blackout gate, and instant AI/MCP socket severance on blackout
  - `notify` parent-directory config watcher + safe fallback to defaults on corrupt startup config
  - Async Unix-socket integration tests
- [x] **`trellis-comp`** (`crates/trellis-comp`):
  - Pure-Rust `dwl`-modeled core (`TagMask`, overflow-safe `layout::solve_layout` + `center_rect`, `CompiledRuleSet` + auto-float dialogs/PiP, `PrivacyGate` with independent hotkey/lock triggers & post-blackout clipboard mask, `CompositorCore` with smart dock/undock origin recall, named scratchpads, terminal window swallowing, urgency indicators, `CompositorBackend` impl)
  - Research-First compositor survey documented in [`docs/RESEARCH_COMPOSITOR.md`](./docs/RESEARCH_COMPOSITOR.md) and [`ATTRIBUTION.md`](./ATTRIBUTION.md)
  - **Smithay 0.7.0 headless Wayland server (`--headless`)** in `wayland_headless.rs` advertising `wl_compositor`, `wl_shm`, `wl_seat`, `wl_output` (`HEADLESS-0`), `xdg_wm_base`, `zxdg_decoration_manager_v1` (enforcing `ServerSide`), and `zwlr_layer_shell_v1`
  - **Isolated `wayland-client` ↔ Smithay E2E test (`tests/headless_wayland.rs`)** verifying real `wlr-layer-shell` bar anchoring, SSD override, master-stack tiling split, and window close re-expansion in a throwaway `/tmp/trellis-wl-*` runtime dir
  - **Deterministic headless PNG preview renderer (`headless_render.rs`)** + authentic Phase 1 screenshots embedded in [`README.md`](./README.md) (`docs/screenshots/trellis-phase1-tiling.png` and `trellis-phase1-privacy.png`)
  - Unit + real Wayland E2E tests; **`cargo mutants` on `privacy.rs` + `tags.rs`: 49 caught, 0 missed**; **Miri: 34/34 passed across `trellis-comp` + `trellis-proto`**
- [x] **`trellis-shell`** (`crates/trellis-shell`):
  - Event-driven `egui 0.37` + `eframe` (`wgpu 30`) status bar preview + **native Wayland `wlr-layer-shell-v1` + `wl_shm` client (`layer_shell.rs`, `--layer-shell`)** via `smithay-client-toolkit 0.19`
  - Live `ResolvedTheme` conversion with corrupted-hex fallback + reconnecting supervisor IPC client
  - **Full 3-daemon isolated E2E test (`tests/full_stack_e2e.rs`)** proving `trellis-supervisor` hot-reload → Unix IPC → `trellis-shell --layer-shell` `wl_shm` repaint → `trellis-comp` dynamic exclusive-zone tiling + exact SHM pixel capture!
  - Unit tests + a full 3-daemon E2E test
- [x] `systemd/` login manager session templates (`trellis.desktop`, `trellis-session.target`, `trellis-supervisor.service`, `trellis-shell.service`)
- [x] **Phase 2 Research-First survey** (`docs/RESEARCH_PHASE2.md` + Phase 2 citations in `ATTRIBUTION.md`) covering `systemd-boot` UAPI.1 boot counting, GRUB `grub-reboot`, `pstore`/`ramoops`, `systemd-logind` zero-flash sleep-lock across GNOME/KDE/COSMIC/Hyprland, and PipeWire/`UPower`
- [x] **`trellis-boot-guard`** (`crates/trellis-boot-guard`):
  - Injectable-root bootloader detection (`SystemdBoot`, `Grub`, `Unknown`), strict UAPI.1 `+tries-done` parser/stager/decrementer/blesser, shell-free GRUB one-shot `grub-reboot` plan builder
  - Atomic `RebootCheckpoint` (`pending_reboot.json`) with 256 KiB cap and explicit non-persistence of Tier-2 elevated grants across reboots
  - Bounded `pstore`/`ramoops` forensic collector (1-level shallow scan, no symlink following, strict per-file/total/artifact budgets)
  - Post-boot `assess_boot` engine + swappable `BootGuardBackend` trait + `FsSystemdBootBackend` + JSON-emitting CLI (`trellis-boot-guard`)
  - 10 adversarial `/tmp` integration & CLI tests passing; **`cargo mutants`: 103/103 viable caught, 0 missed**
- [x] **Phase 2 Audio, Power & Zero-Flash Sleep-Lock (`trellis-proto::power` + `trellis-supervisor` + `trellis-shell`):**
  - `AudioState` (clamped `0..=150%`, `is_mic_hot()`), `PowerState` (clamped `0..=100%`, `BatteryStatus`, `PowerProfile`), and pure `SleepLockMachine` (`InhibitorAcquired`, `ManualLockRequested`, `PrepareForSleep`, `LockSurfaceCommitted`, `DelayTimeoutExpired`, `UnlockSucceeded`)
  - Role-gated `ClientRole::SystemDaemon` telemetry publishing (`PublishAudioState`, `PublishPowerState`) and `SupervisorBroker::handle_sleep_lock_event` severing AI sockets immediately on `PrepareForSleep(true)` while keeping Privacy Blackout locked across wake until explicit unlock
  - **`cargo mutants` on `power.rs`: 30/30 viable caught, 0 missed**; 6 async `trellis-supervisor` integration tests passing
- [x] **Live System Plumbing, `ext-session-lock-v1`, Nested `winit`, and Arch Packaging:**
  - `crates/trellis-supervisor/src/dbus.rs`: live `zbus 5.19` system-bus bridge (`org.freedesktop.login1.Manager` sleep `delay` inhibitor + `PrepareForSleep` + 4s fail-closed safety timeout, `org.freedesktop.UPower`, and `UPower.PowerProfiles` / `net.hadess.PowerProfiles`)
  - `crates/trellis-supervisor/src/pipewire.rs`: live `PipeWire` (`pw-dump --monitor`) bounded JSON framer, incremental object graph tracker, cubic volume conversion, and active mic capture-stream counter (`--no-system-bus` / `--no-pipewire` flags for isolated runs)
  - `crates/trellis-comp`: real `ext-session-lock-v1` (`SessionLockManagerState`, `SessionLockHandler`, auto-Privacy Blackout + lock-surface commit tracking + isolated Wayland E2E test), `Super+Shift+E` (`ExitSession`), `EvdevKeyTracker`, and interactive `trellis-comp --nested` (`winit 0.30` + Smithay `GlesRenderer` with live `wl_shm` client compositing)
  - `systemd/trellis-session` + `/usr/bin/...` unit updates + sibling Arch packaging folder `/home/zajones/Projects/TrellisDesktop-pkgbuilds` (`trellis-desktop-local` & `trellis-desktop-git` `PKGBUILD`s)
- [x] **Daily-driver session persistence (Session 13):** per-tag focus memory, deterministic reload ordering, independent per-workspace layout/`mfact`/`nmaster`, and GUI app (Firefox/Brave/…) save & restore in exact slots/tags across `trellis-reload`
- [x] **`XWayland` support (Session 14):** rootless `Xwayland` + Smithay `X11Wm` bridge (`crates/trellis-comp/src/xwayland_bridge.rs`), X11 windows tiled/auto-floated by `CompositorCore`, override-redirect menus rendered on top, `DISPLAY` propagated to spawned apps, X11 apps restored across `trellis-reload` via `_NET_WM_PID`, and an isolated `tests/xwayland_e2e.rs`
- [x] **Reload persistence & review round 1 (Session 15):** `trellis-comp --session` socket handover (Qt6 apps survive), `shpool` terminals reattach across reloads, PID-aware GUI relaunch, compositor restarts only on upgrade; `xdg_popup` menus; hardened `ext-session-lock-v1`; private runtime dirs; fail-closed reload checkpoints; consistent stacking/focus; `scripts/verify.sh`
- [x] **Keyring compatibility, graceful reload close & per-surface `wl_shm` GPU cache (Session 16):** `pam_kwallet_init` in `systemd/trellis-session` + auto `--password-store=kwallet6`/`gnome-libsecret` for Chromium/Brave in `trellis-shell` launcher and `trellis-comp` reload relauncher; polite `close` + 3s drain for non-reconnecting browsers before `trellis-reload` (sparing `QT_WAYLAND_RECONNECT=1` Qt6 apps); `ShmTextureCache` per-surface GPU textures + cached cursor sprite in `gles_composite` so `wl_shm` commits never rebuild `base_tex`
- [x] **Bi-directional X11 ↔ Wayland clipboard (Session 16):** wired `XwmHandler::{allow_selection_access, new_selection, cleared_selection, send_selection}` and `SelectionHandler::{new_selection, send_selection}` with focus-gating for X11 reads, session-lock protection, bounded Wayland→X11 send queue drained on the `XWayland` calloop thread, clean disconnect teardown, and real `xclip` ↔ `wl-copy`/`wl-paste` E2E test in `tests/xwayland_e2e.rs`
- [x] **Live DRM output hotplug (Session 16):** `UdevBackend` monitor + pure `plan_output_hotplug` reconciliation in `wayland_drm.rs` (plug/unplug/mode-swap/all-disconnected without crashing, plus `ActivateSession` re-scan) and live `HeadlessWaylandState::resize_output_scaled` propagating `wl_output` mode/scale, `xdg_toplevel` tiling, `wlr-layer-shell` bar width, and `ext-session-lock-v1` lock surface sizes
- [x] **Interactive `trellis-shell` bar widgets & Rhai `UiNode` slide-out drawer (Session 16):** layer-bar `wl_pointer` routing in `trellis-comp`; `SeatHandler`/`PointerHandler` + hit-tested clickable/scrollable Audio, Power Profile, and `TOOLS` pills in `trellis-shell --layer-shell`; sandboxed `trellis-rhai-host` `UiNode` drawer (`trellis-shell --drawer` / `Super+Shift+D`) with built-in live System Sprout, `~/.config/trellis/sprouts/*.rhai` loader, quick controls, and Privacy Blackout suspension
- [x] **PAM / `fprintd` `ext-session-lock-v1` screen locker client (Session 17 / Milestone 5):** `crates/trellis-shell/src/pam.rs` (volatile zeroization, `trellis-lock` -> `vlock` -> `login` PAM service selection, `libpam` FFI + conversation callback, concurrent `fprintd-verify` `FprintdWatcher`), `crates/trellis-shell/src/lock_screen.rs` (`--lock` `ext-session-lock-v1` multi-output `wl_shm` UI + direct `wl_keyboard`/`xkbcommon 0.8`), `Super+Shift+L` immutable keybind + `HeadlessWaylandServer::spawn_screen_locker` in `trellis-comp`, `SleepInhibitor::activate_session_lock` in `trellis-supervisor`, `systemd/trellis-lock.pam` + PKGBUILD packaging, and isolated Wayland `crates/trellis-shell/tests/session_lock_e2e.rs`
- [x] **`ext-idle-notify-v1`, `trellis-safe-shell`, & `trellis-rescue-tui` (Session 17 / Milestone 6):** `PrivacyConfig::idle_lock_timeout_secs` + `trellis-safe-shell` floating rule in `trellis-proto`; `Send`-safe `IdleTracker` + `ExtIdleNotifierV1` global, `pump_once()` auto-lock, `spawn_screen_locker` fallback to `trellis-safe-shell --lock`, `Super+Ctrl+Shift+R` (`safe_mode`) launcher, and `ext_idle_notify_fires_idled_after_timeout_and_resumed_on_input` E2E test in `trellis-comp`; `crates/trellis-boot-guard/src/rescue.rs`, `trellis-rescue-tui`, and `tests/rescue_tui_cli.rs`; minimal no-GPU `trellis-safe-shell` binary + updated PKGBUILDs

## Next Up (Ordered TODO)
1. **Known gaps from review round 1 (deferred, feature-sized):** fractional/mismatched `wl_shm` buffer scale (integer-division blit); popup keyboard grabs; confirmation for destructive keybinds (`Super+Shift+E`); supervisor roles are verified by peer executable only (same-UID processes can still spoof).
2. **`XWayland` follow-ups:** honor X11 `move_request`/`resize_request` (interactive moves), confirm HiDPI rendering of X11 surfaces on bare metal.
3. **Bidirectional `trellis-mcp` & remaining `zbus` integrations:** NetworkManager / BlueZ / backlight / `wlr-gamma-control` + MCP server gated by `PrivacyGate` (plus Phase 4 Workshop Voice evaluation of the `cadenzia` Rust TTS crate from crates.io).

## Known Blockers / Environment Notes
- **Host toolchain:** `rustc 1.100.1` (Edition 2024), `cargo-mutants 27.1.0`, `nightly-x86_64-unknown-linux-gnu` with `miri` + `rust-src` installed and sysroot cached (`~/.cache/miri`), Arch Linux.
- **Branching policy:** Develop on `dev`; merge into `main` only after an adequately tested milestone.
- **Installed system libs:** `wayland-server 1.26.0`, `wayland-client 1.26.0`, `xkbcommon 1.13.2`, `libinput 1.32.0`, `libudev 262`, `gbm 26.3.1`, `libdrm 2.4.134`, `libseat 0.9.3`, `libpipewire-0.3 1.6.12`, `dbus-1 1.16.4`, `vulkan 1.4.363`.
- **Sandbox note:** `~/.cargo/registry/src` is read-only inside standard sandbox mode; adding *new* crates from crates.io requires a one-time unsandboxed `cargo fetch`, after which `cargo clippy --offline`, `cargo test --offline`, `cargo doc --offline`, and `cargo mutants -- --offline` all run cleanly sandboxed.

---

## Session Handoff Log

*Sessions 1–9: see [`docs/SESSION_LOG_ARCHIVE.md`](./docs/SESSION_LOG_ARCHIVE.md).*

### 2026-12-11 — Session 17c (Branch `dev`: Bare-Metal Screen-Lock, Socket Discovery & Idle Hot-Reload Hotfixes)
- **Author:** Antigravity + User (`zajones`).
- **Delivered:**
  1. **Continuous `fprintd` retry (`crates/trellis-shell/src/pam.rs`):** updated `FprintdWatcher` to re-arm `fprintd-verify` after `verify-no-match` or sensor timeout (650 ms cadence, cleanly stopped in `Drop`, while keeping instant `Unavailable` bailout when no reader/prints exist).
  2. **Lock focus & Wayland socket discovery (`crates/trellis-shell/src/lock_screen.rs`, `src/bin/safe_shell.rs`):** bound keyboard/seat state via an initial `roundtrip` before claiming `ext-session-lock-v1`, seeded a default XKB `Keymap::new_from_names` state fallback + `SeekFrom::Start(0)` on compositor keymap fds, added an active vertical caret inside the password field, added `--wayland-socket` to `trellis-safe-shell`, and added `discover_wayland_socket_in_dirs` fallback across `$XDG_RUNTIME_DIR` / `/run/user/<uid>` / `/tmp/trellis-<uid>`.
  3. **Compositor focus & idle hot-reload hardening (`crates/trellis-comp`):** released held modifier keys (`Super+Shift+L`) on `SessionLockHandler::lock()`, re-synced keyboard/pointer focus on first `LockSurface` commit, re-armed `idle_tracker` on unlock and `apply_config()`, ignored `0,0` pointer deltas, updated `ConfigFilePoller::for_user_config()` to detect file creation + size changes, and added `apply_config_idle_lock_timeout_arms_latches_and_rearms_on_input`.
- **Verification:** `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`, `cargo test -p trellis-shell --test session_lock_e2e --offline` (5/5 consecutive runs), `cargo test -p trellis-comp --lib --test headless_wayland --test popup_e2e --offline` (111 passed), `cargo test --workspace --exclude trellis-comp --offline` (113 passed), and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline` all passed cleanly.
- **Live Bare-Metal Confirmation:** Verified on Arch Linux `--drm` (`trellis-desktop-local-0.1.0.r91.gb8bb97e-1`): continuous `fprintd` fingerprint retries after mismatches, reliable password entry/focus, `trellis-safe-shell --lock` socket discovery, and live hot-reloaded `idle_lock_timeout_secs` auto-lock all confirmed working by `zajones`.
- **Voice/AI Note:** Noted `cadenzia` (user-authored Rust text-to-speech crate on crates.io) as a native-Rust TTS candidate for the upcoming Voice Workshop / AI phase (`VoiceState` / `Super+Shift+Space`, gated by `PrivacyGate`).

### 2026-12-11 — Session 17b (Branch `dev`: Milestone 6 `ext-idle-notify-v1`, `trellis-safe-shell`, & `trellis-rescue-tui`)
- **Author:** Antigravity + User (`zajones`).
- **Delivered:**
  1. **Idle Configuration & Safe-Shell Rule (`crates/trellis-proto/src/config.rs`):** added `PrivacyConfig::idle_lock_timeout_secs` (default `300`, validated `0..=86_400`, backwards-compatible TOML) and floating rule for `^trellis-safe-shell$`.
  2. **Wayland `ext-idle-notify-v1` & Safe-Mode Wiring (`crates/trellis-comp/src/wayland_headless.rs`, `tests/headless_wayland.rs`):** implemented `Send`-safe `IdleTracker` + `ExtIdleNotifierV1` global (`v2`), activity resets on keyboard/pointer input, `pump_once()` idle auto-lock trigger, automatic `trellis-safe-shell --lock` fallback in `spawn_screen_locker`, `Super+Ctrl+Shift+R` (`safe_mode`) floating terminal launcher (`spawn_safe_shell`), and isolated E2E test `ext_idle_notify_fires_idled_after_timeout_and_resumed_on_input`.
  3. **`trellis-rescue-tui` Minimal TTY Console (`crates/trellis-boot-guard`):** added `src/rescue.rs` (`RescueContext`, `ConfigHealth`, `inspect_system`, `rollback_config_to_default`, `render_rescue_report`, `execute_rescue_action`), binary `src/bin/rescue_tui.rs`, and CLI integration test `tests/rescue_tui_cli.rs`.
  4. **`trellis-safe-shell` Fallback Binary & Packaging (`crates/trellis-shell/src/bin/safe_shell.rs`, PKGBUILDs):** built zero-GPU/`egui`-free `trellis-safe-shell` (`--lock`, `--check`, `--rollback-config`, interactive menu) and updated both `trellis-desktop-local` and `trellis-desktop-git` `PKGBUILD`s to install `trellis-safe-shell` and `trellis-rescue-tui`.
- **Verification:** `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`, `cargo test -p trellis-comp --lib --test headless_wayland --test popup_e2e --offline` (110 passed), `cargo test --workspace --exclude trellis-comp --offline` (112 passed), and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline` all passed cleanly.

### 2026-12-11 — Session 17 (Branch `dev`: Milestone 5 PAM / `fprintd` `ext-session-lock-v1` Screen Locker Client)
- **Author:** Antigravity + User (`zajones`).
- **Delivered:**
  1. **PAM + `fprintd` Auth Backend (`crates/trellis-shell/src/pam.rs` & `systemd/trellis-lock.pam`):** volatile byte zeroization (`zeroize_string`), PAM service fallback (`trellis-lock` -> `vlock` -> `login`), direct `libpam` FFI + C-heap conversation callback with `pam_acct_mgmt` validation and RAII `pam_end`, and non-blocking `fprintd-verify` `FprintdWatcher` killed cleanly on `Drop`.
  2. **Wayland Session-Lock Client (`crates/trellis-shell/src/lock_screen.rs`, `main.rs --lock`):** multi-output `ext-session-lock-v1` surface creation via SCTK `SessionLockState`, direct `wl_keyboard` + `xkbcommon 0.8` key/UTF-8 handling, `LockUiState` password zeroization on submit/unlock/drop, themed BGRA lock card (`TRELLIS LOCKED`, clock, masked dots, denial highlights, `fprintd` status), `event_queue.roundtrip` unlock sync, and PAM verification on a worker thread.
  3. **Compositor & `logind` Plumbing:** `Super+Shift+L` escape hatch (`CompositorAction::LockSession` -> `ActionOutcome::LockSessionRequested` -> `HeadlessWaylandServer::spawn_screen_locker`) in `trellis-comp`, `HeadlessWaylandServer::inject_evdev_key` test helper, and `SleepInhibitor::activate_session_lock` launching `trellis-shell --lock` on `PrepareForSleep(true)` in `trellis-supervisor`.
  4. **Packaging & E2E Tests:** added `pam` dep, `fprintd` optdep, and `/etc/pam.d/trellis-lock` install to both `trellis-desktop-local` and `trellis-desktop-git` `PKGBUILD`s; added `crates/trellis-shell/tests/session_lock_e2e.rs` verifying real Wayland lock + Privacy Blackout + rejected password + accepted unlock across 5 consecutive runs.
- **Verification:** `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`, `cargo test -p trellis-comp --lib --test headless_wayland --test popup_e2e --offline` (109 passed), `cargo test --workspace --exclude trellis-comp --offline` (107 passed, including `session_lock_e2e` passing 5/5 consecutive runs), and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline` all passed cleanly.

### 2026-12-01 — Session 16 (Branch `dev`: Keyring Compatibility, Graceful Browser Reload Close & Per-Surface `wl_shm` GPU Texture Cache)
- **Author:** Antigravity + User (`zajones`).
- **Delivered:**
  1. **Brave/Chromium keyring compatibility across KDE Plasma ↔ Trellis:** added `/usr/lib/pam_kwallet_init` to `systemd/trellis-session`, and auto-detected existing `kwallet6` (`~/.local/share/kwalletd/kdewallet.kwl` + `kwalletd6`) or `gnome-libsecret` in both `trellis-shell` (`launcher.rs`) and `trellis-comp` (`persistence.rs`), injecting `--password-store=<store>` unless explicitly specified.
  2. **Graceful GUI close before `trellis-reload`:** `should_gracefully_close_on_reload` + `HeadlessWaylandServer::gracefully_close_relaunch_apps` sends polite `xdg_toplevel.close` / `X11Surface::close` to saved browsers/non-reconnecting GUI apps after checkpointing & freezing spawns (waiting up to 3s for clean exit so Firefox flushes session state without crash dialogs, while sparing `QT_WAYLAND_RECONNECT=1` Qt6 apps).
  3. **Per-surface `wl_shm` GPU texture cache (`ShmTextureCache`):** `gles_composite.rs`, `wayland_headless.rs`, `wayland_drm.rs`, and `wayland_nested.rs` now cache `GlesTexture` per `ObjectId` + monotonic `revision` and cache the software cursor sprite by `cursor_scale`; `wl_shm` commits mark only `redraw_hints.gpu = true` and never rebuild/re-upload `base_tex`.
  4. **Hotfix for surface-tree mutex deadlock & session unit polish:** replaced re-entrant `with_states(surf, ...)` calls inside `with_surface_tree_upward` (`collect_wayland_tiled_shm_overlays` and `collect_floating_shm_overlays`) with lock-free `shm_physical_size_from_states(states, ...)` (covered by `popup_e2e` regression assertions on both tiled and floating `wl_shm` surfaces); prefixed `QT_QPA_PLATFORM=offscreen` on `pam_kwallet_init` so `ksecretd` never aborts before `WAYLAND_DISPLAY` is live; broke the `trellis-supervisor.service` ↔ `trellis-session.target` ↔ `trellis-shell.service` systemd ordering cycle.
- **Verification:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`, full workspace `cargo test` (including `xwayland_e2e` and new unit tests), `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`, and `sh -n systemd/trellis-session` all passed cleanly.

### 2026-11-29 — Session 15 (Branch `dev`: Full Review Round 1, Session-Lock Security, Popups & Reload Persistence)
- **Author:** Claude (Opus 5.5) + User (`zajones`).
- **Process:** five parallel read-only reviewers (Wayland frontend; backends/session/packaging; core logic + proto; supervisor/shell/boot-guard/rhai; docs/directives) → verified fixes with regression tests, most mutation-checked by breaking the fix once.
- **Commits (one line each, Rule #9):**
  - `fa10d12` session lock: only the confirmed locker can unlock (deferred, post-dispatch check), second lock refused, focus pulled off the desktop, keybinds + reload trigger blocked while locked, black base + GPU lock surfaces; privacy lock blackout latched against config hot-reload; `clock_format` validated (a typo used to crash every login).
  - `1261f0a` focus invariants (hidden tags/scratchpads/swallow), private `/tmp/trellis-<uid>` runtime dirs (`trellis_proto::runtime_paths`), O_EXCL/O_NOFOLLOW checkpoint I/O, reload fail-closed (checkpoint saved before committing to reload), Rhai has no filesystem imports, supervisor bridge drains replies + reconnects.
  - `a928f23` terminals run in `shpool` sessions and reattach after reload; GUI relaunch waits for the old PID, uses `$PATH` launchers, `--restore-last-session` for Chromium-family.
  - `4c8d5d4` `scripts/verify.sh` canonical gate.
  - `a5d231f` `trellis-comp --session` holds the Wayland socket across reloads (`--wayland-fd`), `QT_WAYLAND_RECONNECT=1`, no duplicate relaunch of reconnected apps, new binary after upgrade, reload-loop cap.
  - `aa33e90` `trellis-reload` restarts the compositor only if its binary was upgraded (`--force` to override).
  - `4f57754` `xdg_popup` menus rendered/hit-tested/dismissed; `CompositorHandler::destroyed` frees buffers of every surface kind.
  - `f37e31b` no `unreachable!` in client data path, shm/framebuffer size caps, VT-switch key release, mount-namespace check before trusting `/proc` cmdline, libseat retry, deterministic primary output.
  - `c54ece0` E2E suite free of `unwrap`/`expect`.
  - `e036380` one stacking order for paint + hit-test; click focus = click target.
  - `f207970` floating X11 move/resize requests update core geometry.
  - `f31870f`, `673a91a` docs/directives (README, ARCHITECTURE *(planned)* markers, ROADMAP, ATTRIBUTION, AGENTS Rule #9 + mandatory mutants, module map).
  - `a009cdc`..`d2f75c5` (worktree agent) supervisor: cancel-safe bounded frames, duplicate Hello rejected, peer-exe role verification (not a security boundary), pw-dump bounded + respawn, non-blocking sleep-lock loop + logind reconnect; shell: bounded frames, backoff, spec Exec codes; boot-guard: durable writes, per-path pstore errors, dash GRUB entries rejected, counted-stem collisions; rhai: scaffold injection fixed.
  - `d80cebe` unverified `Cli` / no-`Hello` clients severed on blackout; `cd71455` + `019cf3c` no `unwrap`/`expect`/`panic!`/`unreachable!` in any test, `clippy::unreachable` lint.
  - **Review round 2:** `115819f` only the confirmed locker may show a lock surface (fake-lock-screen password capture); `4ef2cd4` lock during pending reload cancels it; `d757ff1` second quick reload keeps unmapped work; `b1b8900` atomic privacy check+write, privacy-before-titles, `InhibitorLost`, stuck-suspend recovery, parent-dir swap check; `e3b7115` shpool only for foot/kitty/alacritty, kill session only if its terminal mapped, PID in session names, orphan sessions reattached at startup, clamp panic, focus after unplug.
  - `15a1fac`, `f24ddec`, `c9c785f` (worktree agent) tests killing surviving mutants.
- **Mutants** (`workspace.rs`, `privacy.rs`, `persistence.rs`, lib tests): before 142 caught / 66 missed / 31 unviable; after **216 caught / 1 missed / 31 unviable**. Remaining: `persistence.rs` `shpool_available -> true` (thin `$PATH` wrapper; the logic is covered via `shpool_available_in`; killing it would require mutating the process environment).
- **Deliberately not changed:** after resume, the supervisor's logind ScreenLock blackout is lifted by the compositor's next state update. With no lock client the user is at an unlocked desktop; with a real locker the compositor keeps reporting the lock until unlock.
- **Verification:** `./scripts/verify.sh` exit 0 at every commit from `4c8d5d4` on; 199 tests.
- **Review rounds 3–6** (each by fresh reviewers; critical/important counts per round: R1 many, R2 1 critical, R3 0/4, R4 0/1, R5 0/1 (a regression from R4's fix), **R6 0/0 — converged**):
  - `f722f3f` privacy written+broadcast under one guard, GetSnapshot gated under the same guard, 5s send timeout, StrictModes-style ancestor walk for runtime dirs.
  - `c378c68` no duplicate relaunches (X11 `_NET_WM_PID` counted as mapped), one shpool session per terminal process, reattach only via session-capable terminals, wait for pending kills before reload, exited PIDs drop restore slots, bridge holds window state behind an unqueued privacy change.
  - `fa9aa1e` supervisor blackout **epoch** (a blackout that started and ended while a connection was stalled still severs it; Lagged severs blocked roles), shell subscribes before snapshot, spawns frozen after a reload checkpoint, closing terminals not resurrected, per-tick publish retry, bounded logout kills.
  - `e04c447` cancelled reload unfreezes spawning (R5 regression), bounded `shpool list`, closing terminals' sessions ended before reload.
  - latest commit: logout removes a same-dispatch checkpoint, Hello re-baselines the epoch, `shpool list` drains via `output()` on a helper thread, no kills after a committed reload.
- **Known remaining minors (accepted):** a lagging trusted subscriber (shell) is not re-sent a snapshot (self-heals on the next change of that category); duplicate health-event line possible in the shell around connect; `export_wm_state` cloned every 16 ms tick; a lagging blocked client gets `PrivacyBlackoutDisconnect` even without a blackout (fail-closed, reconnects).
- **Live hardware feedback (same day):** VLC/XWayland works. Firefox right-click menus missing → root cause: Trellis forced libinput *clickfinger*, turning corner presses into left clicks (`d6344ae`: device default + `[input] touchpad_click_method`; HiDPI popup content size via `wp_viewport`; `info` logging by default). Found by running real Firefox against an isolated headless compositor with GPU dmabuf on the render node (probe kept at `~/.cache/trellis-probes/popup_probe.rs`, not committed).
  - `bac4702` popups shown only once mapped (Firefox commits menu content to a subsurface before acking configure → one-frame flash at the window's top-left).
  - `73987ba` pointer sluggishness: cursor motion / GPU-client frames reuse a cached base texture (GPU passes only) instead of a ~20–30 ms CPU re-render + 16 MB upload per motion at 2x; cursor always GPU-drawn.
- **Merged `dev` → `main` at `d6344ae`** (fast-forward, user request). Rule #8: mutants run on changed core files this session (216/1); **Miri afterwards: clean** — `trellis-proto` 33/33, `trellis-comp` core (`workspace`, `tags`, `layout`, `privacy`) 53/53, no UB (`-Zmiri-disable-isolation`).
- **Hardware re-test (user):** pointer much better; right-click menus OK; reloads keep shpool terminals; kcalc (Qt6) survives reloads via socket handover; Firefox reopens after reload but shows a crash report (it exits on lost Wayland connection).
- **Next Step:** (1) before a reload, send `xdg_toplevel.close` to GUI apps and give them a few seconds to exit cleanly (Firefox saves its session; no crash report), falling back to the current path for apps that block on a dialog; (2) per-surface cached GPU textures for `wl_shm` windows (terminal output still rebuilds the CPU base). Known remaining perf cost: every `wl_shm` commit (e.g. foot output) still rebuilds the CPU base; fix = per-surface cached GPU textures for shm windows.

### 2026-11-29 — Session 14 (Branch `dev`: `XWayland` Bridge Completed, `Send`-Safe Server & X11 Reload Restore)
- **Author:** Claude (Opus 5.5) + User (`zajones`), continuing Antigravity's unfinished Session 14 XWayland work.
- **What Changed:**
  - Finished the uncommitted Smithay `XWayland` + `X11Wm` bridge. The `!Send` `calloop` loop no longer lives inside `HeadlessWaylandServer` (that had broken all threaded E2E tests); it is now a public `XWaylandRuntime` owned by the `--drm`/`--nested` backends and pumped via `HeadlessWaylandServer::pump_xwayland`. `enable_xwayland(export_display_to_systemd)` returns `Option<XWaylandRuntime>`.
  - `systemctl --user set-environment DISPLAY=…` is now opt-in (`--drm` only); `--nested` and tests previously clobbered the host session's `DISPLAY`.
  - Fixed an `Rc` cycle (the `Xwayland` source callback captured its own `LoopHandle`) that leaked `/tmp/.X<n>-lock` + `/tmp/.X11-unix/X<n>` on every exit/reload; `XWaylandRuntime::drop` removes the source explicitly.
  - Added `XwmHandler::disconnected`: if `Xwayland` dies, dead X11 tiles are removed and `DISPLAY` cleared (before, they lingered in the layout forever). `state.xwm` is never cleared once set, so Smithay's `xwm_state` callback always has a WM to return.
  - X11 apps (e.g. VLC) are now saved/restored across `trellis-reload` using `_NET_WM_PID` (never the `Xwayland` client PID); restored X11 windows no longer steal focus on map.
  - New `crates/trellis-comp/tests/xwayland_e2e.rs` (no `unwrap`/`expect`): real `xmessage` maps tiled, unmaps on exit, display lock released on drop, and compositor survives `SIGKILL` of its `Xwayland` child. Mutation-checked: disabling `disconnected` fails the crash test.
- **Verification:** `cargo clippy --workspace --all-targets --all-features --offline -- -D warnings` (0 warnings), `cargo test --workspace --offline` (**107/107 passing**), `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline` (0 warnings).
- **Next Step:** Rebuild the `trellis-desktop-local` package, then live-test VLC 3.0 on bare metal (tiling, menus, HiDPI, `Super+Ctrl+R` restore).

### 2026-11-29 — Session 13 (Branch `dev`: Daily-Driver Persistence — Per-Tag Focus, Per-Workspace Layouts & GUI App Reload Restore) *(back-filled in Session 14; Antigravity ran out of tokens before logging it)*
- **What Changed (commits `3001c3c`..`b837915`):** live-reloadable `touchpad_natural_scroll`/`touchpad_tap_to_click`; launcher detached via `setsid --fork` with built-in auto-float and child zombie reaping; subsurface offset fix (Firefox alignment) and `Super+C` close; SHM CSD shadows clipped to tiles, per-tag focus memory and deterministic reload order; independent per-workspace layout/`mfact`/`nmaster` persisted across reload; GUI apps (Firefox, Brave, …) saved via `/proc/<pid>/cmdline` and restored into exact slots/tags across `trellis-reload`.
- **Verification:** not recorded at the time; re-verified as part of Session 14's green run.

### 2026-11-29 — Session 12 (Branch `dev`: Full Live `trellis-shell --layer-shell` Telemetry Bar, `SupervisorBridge`, `Super+R` App Launcher & Floating-Over-GPU Compositing)
- **Author:** AI Assistant + User (`zajones`) — *developed live from inside bare-metal Trellis Desktop!*
- **What Changed:**
  - Upgraded `crates/trellis-shell/src/layer_shell.rs` + added `crates/trellis-shell/src/pixel_font.rs`: replaced the Phase-1 empty-square bar with a crisp numbered `1..=9` tag bar (pixel-aligned with `trellis-comp::headless_render::hit_test_bar_tag`), layout symbol, width-truncated focused window title, live **PipeWire audio/hot-mic** pill (`VOL %` / `MUTE` / `MIC`), live **UPower battery & power-profile** pill (`BAT`/`CHG`/`FULL` + `PERF`/`SAVE`), **AI status** pill, **Privacy Blackout** badge, and live ticking wall-clock honoring `bar.clock_format` & `bar.font_size_pt` (plus 7.5s startup retry loop in `trellis-shell/src/main.rs` so it never races `trellis-comp` on boot or hot-reload).
  - Created `crates/trellis-comp/src/supervisor_bridge.rs` (`SupervisorBridge`): non-blocking bounded-channel background thread connecting to `$XDG_RUNTIME_DIR/trellis/supervisor.sock` as `ClientRole::Compositor`, coalescing and streaming live `PublishWmState` + `SetPrivacyState` updates from `trellis-comp --drm` to `trellis-supervisor` and `trellis-shell`.
  - Added **`Super+R`** interactive `.desktop` application launcher (`crates/trellis-shell/src/launcher.rs`, `trellis-shell --launcher`, `CompositorAction::SpawnLauncher` launching centered floating `foot -a trellis-launcher` with automatic `--ozone-platform=wayland` for Chromium/Brave, default `^trellis-launcher$` auto-float rule, and live `app_id` rule re-evaluation in `CompositorCore::update_window_metadata`).
  - Improved z-order & multi-pass GLES compositing (`wayland_headless.rs`, `gles_composite.rs`): floating windows always hit-test and render above tiled windows—including floating `wl_shm` overlays (`Super+R` launcher) rendered on top of GPU `dmabuf` windows (Firefox/Brave)—and `bar_buf` honors `BarEdge::Bottom`.
  - Unified config file discovery across `trellis-comp` and `trellis-supervisor` (preferring `~/.config/trellis/trellis.toml` when present, falling back to `~/.config/trellis/config.toml`).
  - **Verification:** `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings), `cargo test --workspace --offline` (**100/100 passing**), `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline` (0 warnings).

### 2026-11-29 — Session 11 (Branch `dev`: Live Environment Hot-Reload — `trellis-reload`, `Super+Ctrl+R`, Atomic Reload Checkpoint & Crash-Safe `trellis-session` Loop)
- **Author:** AI Assistant + User (`zajones`)
- **What Changed:**
  - Created `crates/trellis-comp/src/reload.rs`: atomic `0600` `ReloadCheckpoint` (`selected_tags`, `layout`, `mfact`, `nmaster`, fail-closed `user_privacy_blackout` & `clipboard_masked`, and terminal working directories via `/proc/<pid>/task/<pid>/children` + `/proc/<pid>/cwd`), 30-second staleness expiry, 64 KiB cap, and atomic `reload.trigger` consumption.
  - Added `CompositorAction::ReloadSession` (`Super+Ctrl+R`), `ActionOutcome::ReloadRequested`, `SessionExit::{Logout, Reload}`, and dedicated `EXIT_CODE_RELOAD = 42` in `trellis-comp`.
  - Updated `systemd/trellis-session` to catch exit code `42`, restart `trellis-supervisor.service` & `trellis-shell.service`, and immediately relaunch the upgraded `/usr/bin/trellis-comp` in-session without dropping back to SDDM/GDM (while exiting safely on `0` or any crash code).
  - Created `/usr/bin/trellis-reload` (`systemd/trellis-reload`, installed by both Arch `PKGBUILD`s): `trellis-reload` for full live in-session binary reload and `trellis-reload --shell` for zero-disruption supervisor/shell restart.
  - Added 3 unit tests for reload checkpoint roundtrip, staleness/corruption rejection, and one-shot trigger consumption (**98/98 passing**, 0 Clippy warnings, 0 rustdoc warnings).

### 2026-11-29 — Session 10 (Branch `dev`: Daily-Driver Ergonomics — Sloppy Focus-Follows-Mouse, Cross-App Clipboard, Live Bar Clock, Real Window Titles & Live `trellis.toml` Hot-Reload)
- **Author:** AI Assistant + User (`zajones`)
- **What Changed:**
  - Added configurable `input.focus_follows_mouse` (default `true`) in `trellis-proto::InputConfig` and implemented sloppy focus-follows-mouse in `HeadlessWaylandState::handle_pointer_absolute` (entering another window shifts focus & green border automatically while drifting onto gaps/status bar preserves last focus).
  - Wired `set_data_device_focus` inside `sync_keyboard_focus()` so Wayland `wl_data_device` cross-app clipboard copy/paste works natively between `foot`, Firefox, Brave, and Qt6 apps (still gated by `PrivacyGate::notify_user_clipboard_copy()`).
  - Implemented `XdgShellHandler::title_changed` / `app_id_changed` + `CompositorCore::update_window_metadata` and width-aware title truncation in `headless_render.rs` so real app/tab titles appear cleanly in the top status bar.
  - Added `crates/trellis-comp/src/runtime_config.rs` (`format_local_clock()`, `default_user_config_path()`, `load_config_or_default()`, and `ConfigFilePoller`) wiring a live ticking wall-clock and live `~/.config/trellis/trellis.toml` hot-reload (including live repeat-rate/delay & FFM toggling) into `trellis-comp --drm` and `--nested`.
  - Added 3 new unit & real multi-client Wayland E2E tests (**95/95 passing**, 0 Clippy warnings, 0 rustdoc warnings).
