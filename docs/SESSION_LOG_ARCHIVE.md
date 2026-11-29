# Trellis Desktop — Session Log Archive

Older Session Handoff Log entries moved out of [`STATUS.md`](../STATUS.md) to keep it cheap to
read (see AGENTS.md §3). Newest first.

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
