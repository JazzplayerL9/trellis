# Trellis Desktop — Live Status & Model Handoff Log

> **Purpose:** Single source of truth for human developers and AI models picking up work mid-stream. Always read this file and [`AGENTS.md`](./AGENTS.md) first, and update this file before ending any session.

---

## Current Phase
**Phase 2 + Phase 3 Live Self-Hosting** *(Running bare-metal on Arch Linux `--drm` with auto-`HiDPI`, multi-client tiling, clickable workspace bar, and `trellis-rhai-host`)*

## Active Work in Progress
- **Live bare-metal verification of `XWayland`** (Session 14): automated headless tests pass, but VLC 3.0 under `trellis-comp --drm` has not yet been confirmed by the user on hardware (HiDPI scaling of X11 surfaces, Qt menus, `trellis-reload` restore of X11 apps). Clean `dev` checkpoint otherwise: zero Clippy warnings, **107/107 tests**, clean rustdoc.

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
  - 18 adversarial unit tests passing (including 7/7 `cargo mutants` caught on `contracts.rs`)
- [x] **`trellis-supervisor`** (`crates/trellis-supervisor`):
  - `SupervisorBroker` with in-memory TOML validation before swap, previous-config retention on error, and structured health event emission
  - Async Unix socket server with bounded streaming line reader (OOM defense), SemVer `Hello` handshake enforcement (`incompatible_protocol`), role-based Privacy Blackout gate, and instant AI/MCP socket severance on blackout
  - `notify` parent-directory config watcher + safe fallback to defaults on corrupt startup config
  - 4 async Unix-socket integration tests passing
- [x] **`trellis-comp`** (`crates/trellis-comp`):
  - Pure-Rust `dwl`-modeled core (`TagMask`, overflow-safe `layout::solve_layout` + `center_rect`, `CompiledRuleSet` + auto-float dialogs/PiP, `PrivacyGate` with independent hotkey/lock triggers & post-blackout clipboard mask, `CompositorCore` with smart dock/undock origin recall, named scratchpads, terminal window swallowing, urgency indicators, `CompositorBackend` impl)
  - Research-First compositor survey documented in [`docs/RESEARCH_COMPOSITOR.md`](./docs/RESEARCH_COMPOSITOR.md) and [`ATTRIBUTION.md`](./ATTRIBUTION.md)
  - **Smithay 0.7.0 headless Wayland server (`--headless`)** in `wayland_headless.rs` advertising `wl_compositor`, `wl_shm`, `wl_seat`, `wl_output` (`HEADLESS-0`), `xdg_wm_base`, `zxdg_decoration_manager_v1` (enforcing `ServerSide`), and `zwlr_layer_shell_v1`
  - **Isolated `wayland-client` ↔ Smithay E2E test (`tests/headless_wayland.rs`)** verifying real `wlr-layer-shell` bar anchoring, SSD override, master-stack tiling split, and window close re-expansion in a throwaway `/tmp/trellis-wl-*` runtime dir
  - **Deterministic headless PNG preview renderer (`headless_render.rs`)** + authentic Phase 1 screenshots embedded in [`README.md`](./README.md) (`docs/screenshots/trellis-phase1-tiling.png` and `trellis-phase1-privacy.png`)
  - 21 unit tests + 1 real Wayland E2E test passing; **`cargo mutants` on `privacy.rs` + `tags.rs`: 49 caught, 0 missed**; **Miri: 34/34 passed across `trellis-comp` + `trellis-proto`**
- [x] **`trellis-shell`** (`crates/trellis-shell`):
  - Event-driven `egui 0.37` + `eframe` (`wgpu 30`) status bar preview + **native Wayland `wlr-layer-shell-v1` + `wl_shm` client (`layer_shell.rs`, `--layer-shell`)** via `smithay-client-toolkit 0.19`
  - Live `ResolvedTheme` conversion with corrupted-hex fallback + reconnecting supervisor IPC client
  - **Full 3-daemon isolated E2E test (`tests/full_stack_e2e.rs`)** proving `trellis-supervisor` hot-reload → Unix IPC → `trellis-shell --layer-shell` `wl_shm` repaint → `trellis-comp` dynamic exclusive-zone tiling + exact SHM pixel capture!
  - 5 unit tests + 1 full 3-daemon E2E test passing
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

## Next Up (Ordered TODO)
1. **`XWayland` follow-ups:** X11 ↔ Wayland clipboard (`XwmHandler::send_selection` / `new_selection` are still no-ops), honor X11 `move_request`/`resize_request` for floating windows, and confirm HiDPI rendering of X11 surfaces on bare metal.
2. **Rhai `UiNode` slide-out drawer & interactive bar widgets in `trellis-shell`:** Surface `trellis-rhai-host` ephemeral sprouts and clickable audio/power controls in the live shell.
3. **PAM/`fprintd` screen locker client + `ext-idle-notify-v1` + `trellis-safe-shell` / `trellis-rescue-tui`:** Pair a real Wayland `ext-session-lock-v1` client with `trellis-comp` and build the minimal TTY rescue console paired with `trellis-boot-guard`.
4. **Bidirectional `trellis-mcp` & remaining `zbus` integrations:** NetworkManager / BlueZ / backlight / `wlr-gamma-control` + MCP server gated by `PrivacyGate`.

## Known Blockers / Environment Notes
- **Host toolchain:** `rustc 1.100.1` (Edition 2024), `cargo-mutants 27.1.0`, `nightly-x86_64-unknown-linux-gnu` with `miri` + `rust-src` installed and sysroot cached (`~/.cache/miri`), Arch Linux.
- **Branching policy:** Develop on `dev`; merge into `main` only after an adequately tested milestone.
- **Installed system libs:** `wayland-server 1.26.0`, `wayland-client 1.26.0`, `xkbcommon 1.13.2`, `libinput 1.32.0`, `libudev 262`, `gbm 26.3.1`, `libdrm 2.4.134`, `libseat 0.9.3`, `libpipewire-0.3 1.6.12`, `dbus-1 1.16.4`, `vulkan 1.4.363`.
- **Sandbox note:** `~/.cargo/registry/src` is read-only inside standard sandbox mode; adding *new* crates from crates.io requires a one-time unsandboxed `cargo fetch`, after which `cargo clippy --offline`, `cargo test --offline`, `cargo doc --offline`, and `cargo mutants -- --offline` all run cleanly sandboxed.

---

## Session Handoff Log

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

### 2026-11-29 — Session 9 (Branch `dev`: `zwp_linux_dmabuf_v1` v4 GPU Compositing, Subsurfaces, `wp_viewporter`, Stale DRM Cursor Fix & Repeat Tuning)
- **Author:** AI Assistant + User (`zajones`) — *developed live from inside bare-metal Trellis Desktop!*
- **What Changed:**
  - Reset stale DRM planes (`disable_connectors = true` in `DrmDevice::new` and `drm.activate(true)`) so SDDM/GDM's frozen hardware cursor plane is cleared on startup and VT resume.
  - Added `zwp_linux_dmabuf_v1` (v4 `DmabufFeedback` bound to the GPU render node, with v3 fallback), `wp_viewporter`, `wl_surface::preferred_buffer_scale` (`send_surface_state`), and full subsurface-tree (`with_surface_tree_upward`) buffer ingestion, compositing, and frame-callback delivery in `crates/trellis-comp/src/wayland_headless.rs`.
  - Created shared 3-pass GLES compositor (`crates/trellis-comp/src/gles_composite.rs`) wired into both `--drm` and `--nested`: Pass 1 renders base/bar/SHM windows (`foot`, `trellis-shell`), Pass 2 imports & composites GPU `dmabuf` surfaces zero-copy on GPU via `GlesRenderer::import_dmabuf`, and Pass 3 renders solid GPU focus borders, fail-closed Privacy Blackout border, and the crisp software cursor sprite on top of all surfaces.
  - Tuned default key repeat from `200ms/25cps` to `400ms/25cps` (`InputConfig::default()` wired into `seat.add_keyboard`) and added `focus_follows_mouse` to `Next Up`.
  - Added `dmabuf_v4_feedback_subcompositor_and_viewporter_advertise_for_gpu_clients` E2E test (**92/92 passing**, 0 Clippy warnings, 0 rustdoc warnings).

### 2026-11-29 — Session 8 (Branch `dev`: Live Self-Hosting Fixes — Multi-Client `ObjectId`, Auto-`HiDPI` Retina Blitting, Clickable Workspace Bar & Trackpad Tap-to-Click)
- **Author:** AI Assistant + User (`zajones`) — *developed live from inside bare-metal Trellis Desktop!*
- **What Changed:**
  - Fixed multi-client surface tracking collision in `crates/trellis-comp/src/wayland_headless.rs` by keying `toplevels` and `shm_buffers` on globally unique Wayland `ObjectId` instead of per-client `protocol_id()` (fixes pressing `Super+Enter` a second time overwriting the first `foot` window).
  - Added auto-`HiDPI` scale detection (`compute_auto_output_scale` in `wayland_drm.rs` — picks `scale = 2` for 3000×2000 14" screens, plus `--scale <1..=4>` override), `wl_output.scale(scale)` negotiation, `Framebuffer::upscale_integer`, `Framebuffer::blit_rgba_scaled` (native 1:1 Retina SHM blitting when `buffer_scale == output_scale`), and visible focused/unfocused border strokes around real Wayland clients.
  - Wired clickable status-bar workspace tag pills (`hit_test_bar_tag` in `headless_render.rs` + `handle_pointer_button`), automatic `sync_pointer_focus()` on map/unmap/tag-switch/click, and `libinput` `DeviceAdded` tap-to-click / tap-drag / DWT / `ClickMethod::Clickfinger`.
  - Added 5 new unit & real multi-client Wayland E2E tests (**91/91 passing** across all 6 crates, 0 Clippy warnings, 0 rustdoc warnings).

### 2026-11-29 — Session 7 (Branch `dev`: Bare-Metal `--drm` + `libseat` Backend, `--nested-mod alt`, and Phase 3 `trellis-rhai-host` + SQLite Quiet Tool Archive)
- **Author:** AI Assistant + User (`zajones`)
- **What Changed:**
  - Fixed `--nested` EGL Y-inversion (`Transform::Flipped180`) and added `--nested-mod <alt|super>` (defaulting to `alt` + focus-loss modifier reset) verified live by user on KDE Plasma.
  - Added bare-metal DRM/KMS + GBM + EGL + `GlesRenderer` + `libseat 0.9.3` + `libinput` + `udev` backend (`crates/trellis-comp/src/wayland_drm.rs`, `--drm`) with `Ctrl+Alt+F1..F12` VT switching, `PauseSession`/`ActivateSession`, and `Super+Shift+E` clean logout wired into `systemd/trellis-session`.
  - Created Phase 3 crate `crates/trellis-rhai-host` (`sandbox.rs`, `ui_tree.rs`, `archive.rs`, `error.rs`, `tests/rhai_host_tests.rs`): hard-sandboxed `rhai 1.27` sprout engine (op-count caps, disabled `eval`, panic isolation, Privacy Blackout refusal, bounded `UiNode` AST) + SQLite `ToolArchiveStore` (Cold Storage slug-freeing, Forget/Compost `ConceptCard` retention, and standalone Rust + `egui` project graduation e.g. *Rusty Window*).
  - Wired real `wl_keyboard` + `wl_pointer` forwarding, visible software pointer cursor rendering, `wl_surface::frame` callbacks, automatic placeholder cleanup on real client map, `xdg_toplevel::State::Activated`/`Tiled*`, and `Super+Enter` (`Alt+Enter` in `--nested`) Wayland terminal launcher (`foot` / `$TERMINAL`) into both `--drm` and `--nested`, verified by new isolated Wayland E2E test (`real_wayland_client_receives_keyboard_pointer_and_frame_callbacks`).
  - Updated sibling Arch `PKGBUILD`s (`../TrellisDesktop-pkgbuilds/trellis-desktop-local` and `trellis-desktop-git`) with `sqlite` runtime dependency and bare-metal session documentation, and built `trellis-desktop-local` `.pkg.tar.zst`.
- **Verification Results:**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`: **PASS (0 warnings across all 6 crates)**
  - `cargo test --workspace --offline`: **PASS (86/86 tests across all 6 crates)**
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`: **PASS (0 warnings)**
- **Recommended Next Step:** Add `zwp_linux_dmabuf_v1` (GPU-accelerated apps like browsers/Antigravity) + `Super+R` launcher surface + live Audio/Power pills and Rhai `UiNode` slide-out drawers in `trellis-shell`.

### 2026-11-29 — Session 6 (Branch `dev`: Live `zbus` + `PipeWire` Bridges, `ext-session-lock-v1`, Nested `winit` Compositor & Arch `PKGBUILD`s)
- **Author:** AI Assistant + User (`zajones`)
- **What Changed:**
  - Added live `zbus 5.19` system D-Bus bridge (`crates/trellis-supervisor/src/dbus.rs`: `systemd-logind` sleep `delay` inhibitor + `PrepareForSleep` + 4s fail-closed timeout, `UPower`, and `UPower.PowerProfiles` / `net.hadess.PowerProfiles`) and live `PipeWire` audio graph bridge (`crates/trellis-supervisor/src/pipewire.rs`: bounded `PwDumpJsonFramer`, incremental `PwDumpGraphTracker`, cubic volume conversion, hot-mic capture-stream counter), with `--no-system-bus` / `--no-pipewire` flags and graceful degradation in headless environments.
  - Wired `ext-session-lock-v1` (`SessionLockManagerState`, `SessionLockHandler`, auto-Privacy Blackout + lock-surface commit tracking) into `trellis-comp/src/wayland_headless.rs` with isolated Wayland E2E test (`ext_session_lock_engages_privacy_configures_full_output_and_unlocks`).
  - Added `CompositorAction::ExitSession` (`Super+Shift+E`), bitmask `EvdevKeyTracker`, `Framebuffer::blit_rgba`, `HeadlessWaylandState::composite_shm_overlays`, and interactive `trellis-comp --nested` (`crates/trellis-comp/src/wayland_nested.rs` using Smithay `winit` + `GlesRenderer`).
  - Added executable `systemd/trellis-session` display-manager login/logout wrapper, updated systemd user units to `/usr/bin/...`, and created sibling Arch Linux packaging directory `/home/zajones/Projects/TrellisDesktop-pkgbuilds` (`trellis-desktop-local/PKGBUILD`, `trellis-desktop-git/PKGBUILD`, `README.md`).
  - Verified host now has `libseat 0.9.3` installed for upcoming bare-metal `--drm` backend work.
- **Verification Results:**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`: **PASS (0 warnings)**
  - `cargo test --workspace --offline`: **PASS (79/79 tests across all 5 crates)**
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`: **PASS (0 warnings)**
  - `sh -n systemd/trellis-session` & `bash -n ../TrellisDesktop-pkgbuilds/*/PKGBUILD`: **PASS**
- **Recommended Next Step:** Wire bare-metal `trellis-comp --drm` (`smithay` DRM/KMS + `libseat 0.9.3` + `libinput` + `udev`) so logging into Trellis Desktop from a display manager drives physical outputs cleanly, and display live Audio/Power pills in `trellis-shell`.

### 2026-11-29 — Session 5 (Branch `dev`: Phase 2 Foundations — Research Survey, `trellis-boot-guard`, and Zero-Flash `SleepLockMachine` + Audio/Power State Graph)
- **Author:** AI Assistant + User (`zajones`)
- **What Changed:**
  - Documented Phase 2 Research-First survey in `docs/RESEARCH_PHASE2.md` and recorded provenance in `ATTRIBUTION.md` (`systemd-boot` UAPI.1 boot counting, GRUB `grub-reboot`, Linux `pstore`/`ramoops`, `systemd-logind` zero-flash sleep-lock across GNOME/KDE/COSMIC/Hyprland, PipeWire & `UPower`, plus planned sibling Arch `PKGBUILD`s and `trellis-session` login/logout wrapper).
  - Created workspace crate `crates/trellis-boot-guard` (`bootloader.rs`, `checkpoint.rs`, `forensics.rs`, `assess.rs`, `error.rs`, `main.rs`, `tests/boot_guard_tests.rs`): UAPI.1 boot-counting filename transitions, GRUB one-shot fallback argv plans, atomic `RebootCheckpoint` (explicitly excluding Tier-2 grants across reboots), bounded symlink-safe `pstore` forensic collection, `BootGuardBackend` trait + `FsSystemdBootBackend`, and JSON-emitting CLI tested end-to-end in `/tmp`.
  - Added `crates/trellis-proto/src/power.rs` (`AudioState`, `PowerState`, `SleepLockMachine` zero-flash state machine) and additive `StateSnapshot`/`StateDelta`/`IpcRequest`/`ClientRole::SystemDaemon` contracts.
  - Wired `PublishAudioState`, `PublishPowerState` (role-gated + bounds-clamped), and `SupervisorBroker::handle_sleep_lock_event` (immediate AI socket severance on `PrepareForSleep(true)` + fail-closed lock retention across wake) into `trellis-supervisor` and `trellis-shell::ipc_client`.
- **Verification Results:**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`: **PASS (0 warnings)**
  - `cargo test --workspace --offline`: **PASS (70/70 tests across all 5 crates)**
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`: **PASS (0 warnings)**
  - `cargo mutants`: **103/103 viable caught (0 missed)** on `trellis-boot-guard` core; **30/30 viable caught (0 missed)** on `trellis-proto/src/power.rs` (cumulative **245/245 caught, 0 missed**)
  - `MIRIFLAGS="-Zmiri-disable-isolation" cargo +nightly miri test -p trellis-proto -p trellis-comp --lib --offline`: **PASS (46/46 unit tests, 0 UB, 0 leaks)**
- **Recommended Next Step:** Add live `zbus` (`systemd-logind`, `UPower`, `power-profiles-daemon`) and `pipewire-rs` adapters, or wire `ext-session-lock-v1` + `trellis-comp --nested` + sibling Arch `PKGBUILD`s (`../TrellisDesktop-pkgbuilds`) for real login-manager testing.

### 2026-11-28 — Session 4 (Merged Milestone to `main` + Branch `dev`: 100% Mutation Kill on `tool_lifecycle.rs` & `layout.rs` + `dwl` Keybind/Action Dispatcher & Simulated Wayland Input E2E)
- **Author:** AI Assistant + User (`zajones`)
- **What Changed:**
  - Fast-forward merged tested Phase 1 milestone (`9d1dc04`) into `main` and pushed `origin/main`; continued development strictly on `dev`.
  - Ran `cargo mutants` on `trellis-proto/src/tool_lifecycle.rs` (hardened 6 gaps → **31/31 caught, 0 missed**) and `trellis-comp/src/layout.rs` (**25/25 caught, 0 missed** — bringing cumulative core mutation score to **112/112 viable mutants killed, 0 missed** across `privacy.rs`, `tags.rs`, `contracts.rs`, `tool_lifecycle.rs`, and `layout.rs`).
  - Implemented `crates/trellis-comp/src/actions.rs` (immutable escape hatches evaluated before `dwl` bindings, bitmask `KeyModifiers`, typed `CompositorAction` & `ActionOutcome`), wired `CompositorCore::execute_action` (`adjust_mfact`, `inc_nmaster`, `cycle_focus`, `send_focused_to_tags`, `CloseFocused`), and added `HeadlessWaylandServer::simulate_key`.
  - Added real simulated-keystroke Wayland E2E test (`simulated_keybinds_drive_real_wayland_mfact_monocle_privacy_and_close`) proving `Super+L` (`mfact` resize), `Super+M` (Monocle), `Super+Shift+P` (Privacy Blackout protocol block), and `Super+Shift+Q` (`xdg_toplevel::Close`) over real Wayland protocol roundtrips in 0.02s.
- **Verification Results:**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`: **PASS (0 warnings)**
  - `cargo test --workspace --offline`: **PASS (53/53 tests)**
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`: **PASS (0 warnings)**
  - `cargo mutants`: **112/112 viable mutants caught, 0 missed** across `privacy.rs`, `tags.rs`, `contracts.rs`, `tool_lifecycle.rs`, and `layout.rs`
- **Recommended Next Step:** Wire `trellis-comp --nested` (`winit` interactive dev window) or begin Phase 2 plumbing (`pipewire-rs` / `zbus` State Graph streams + `trellis-boot-guard` research & scaffold).

### 2026-11-28 — Session 3 (Branch `dev`: Native `wlr-layer-shell-v1` Bar, Dynamic Exclusive Zones, Real `wl_shm` Capture & Full 3-Daemon E2E)
- **Author:** AI Assistant + User (`zajones`)
- **What Changed:**
  - Added `OutputInsets` + `CompositorCore::set_output_insets` and upgraded `wayland_headless.rs` to compute real `wlr-layer-shell-v1` exclusive zones on `commit()` (fixing initial-configure timing per the Wayland spec) and capture real client `wl_shm` `Argb8888`/`Xrgb8888` pixel buffers safely via volatile reads.
  - Added native `wlr-layer-shell-v1` + `wl_shm` client backend (`crates/trellis-shell/src/layer_shell.rs` + `--layer-shell` CLI flag) using `smithay-client-toolkit 0.19`.
  - Added full 3-daemon isolated E2E test (`crates/trellis-shell/tests/full_stack_e2e.rs`) proving live TOML hot-reload in `trellis-supervisor` repaints `trellis-shell`'s `wl_shm` bar buffer and updates pixels observed inside `trellis-comp`, while dynamically sizing tiled windows around a 36px exclusive zone.
  - Ran `cargo mutants` on `trellis-proto/src/contracts.rs` and added Display assertion to reach 7/7 caught (0 missed).
- **Verification Results:**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`: **PASS (0 warnings)**
  - `cargo test --workspace --offline`: **PASS (47/47 tests — including Wayland E2E & full 3-daemon E2E)**
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`: **PASS (0 warnings)**
  - `cargo mutants -p trellis-proto -f crates/trellis-proto/src/contracts.rs -- --offline`: **PASS (7 caught, 0 missed)**
- **Recommended Next Step:** Wire `trellis-comp --nested` (`winit` interactive dev window) + `virtual-keyboard-v1` / `virtual-pointer-v1` simulation in `--headless`, and continue `cargo mutants` sweeps on `layout.rs` / `rules.rs` / `config.rs`.

### 2026-11-28 — Session 2 (Branch `dev`: Compositor Research, Smithay 0.7.0 Headless Server, E2E Wayland Test & Preview Screenshots)
- **Author:** AI Assistant + User (`zajones`)
- **What Changed:**
  - Documented Research-First survey of XFCE (`xfwl4`), Niri, COSMIC (`cosmic-comp`), Hyprland, KDE KWin, GNOME Mutter, and `dwl` in `docs/RESEARCH_COMPOSITOR.md` and credited upstream inspirations in `ATTRIBUTION.md`.
  - Added "Software is just a tool (on-demand, adaptable, disposable)" as Design Principle #1 in `README.md` and `docs/ARCHITECTURE.md`.
  - Wired `smithay 0.7.0` (`wayland_frontend`, `desktop`) into `trellis-comp` (`wayland_headless.rs`) exposing real `wl_compositor`, `wl_shm`, `wl_seat`, `wl_output` (`HEADLESS-0`), `xdg_wm_base`, `zxdg_decoration_manager_v1` (enforcing `ServerSide`), and `zwlr_layer_shell_v1`.
  - Added isolated `tests/headless_wayland.rs` proving real `wayland-client` ↔ Smithay E2E negotiation and `dwl` master-stack tiling without touching the host desktop.
  - Added `headless_render.rs` + `--render-preview` CLI mode, visually caught and fixed an unselected-tag draw bug (with regression test), and embedded Phase 1 preview screenshots in `README.md`.
- **Verification Results:**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`: **PASS (0 warnings)**
  - `cargo test --workspace --offline`: **PASS (46/46 tests — 21 comp unit + 1 real Smithay Wayland E2E + 15 proto + 5 shell + 4 supervisor integration)**
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`: **PASS (0 warnings)**
- **Recommended Next Step:** Wire `winit` nested dev mode into `trellis-comp` and `smithay-client-toolkit` `wlr-layer-shell-v1` into `trellis-shell` on `dev`.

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
