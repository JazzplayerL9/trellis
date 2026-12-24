# Trellis Desktop — Phased Roadmap

Each phase is scoped to deliver an independently useful, tested GNU/Linux milestone. Items are checked off as they compile, pass strict Clippy (`-D warnings`), pass adversarial unit/integration tests, and have complete rustdoc (`cargo doc --workspace --no-deps`).

---

## Phase 1 — Minimal `dwl`-Style Rust Core, Hot-Reload Supervisor & Live `egui` Bar

### 1.1 Protocol, Configuration & Schema (`trellis-proto`)
- [x] Declarative TOML config (`TrellisConfig`) with strict validation (`ThemeConfig`, `BarConfig` with reorderable `BarModule`s, `TilingConfig`, `WindowRuleConfig`, `InputConfig`, `PrivacyConfig`, `AutostartEntry`)
- [x] JSON Schema generation (`schemars`) for AI/editor validation
- [x] SemVer protocol version negotiation (`CURRENT_PROTOCOL_VERSION`, `ProtocolVersion`) & swappable module traits (`ConfigStore`, `CompositorBackend`)
- [x] Reactive State Graph data types (`StateSnapshot`, `StateDelta`, `WmState`, `OutputState`, `WindowSummary`, `PrivacyState`, `AiStatusState`, bounded `HealthRingBuffer`)
- [x] Bounded newline-delimited JSON IPC framing (`IpcRequest`, `IpcResponse`, `SupervisorEvent`) with explicit 1 MiB max-frame protection
- [x] Adversarial unit tests + 100% `cargo mutants` kill rate on `contracts.rs` & `tool_lifecycle.rs` (38 caught, 0 missed)

### 1.2 Supervisor & Hot-Reload Broker (`trellis-supervisor`)
- [x] Load/generate default `~/.config/trellis/config.toml` and watch parent dir with `notify`
- [x] Validate candidate TOML in memory before applying; reject broken configs cleanly and emit structured `HealthEvent`s
- [x] Bounded Health Ring Buffer (capped memory)
- [x] Unix domain socket IPC broker (`$XDG_RUNTIME_DIR/trellis/supervisor.sock`) with streaming max-frame guard, SemVer handshake enforcement, and broadcast pub/sub for `StateDelta`s
- [x] Compositor-authoritative `PrivacyMode` state gate (rejects unauthorized AI/client toggles; severs AI/MCP sockets immediately)
- [x] Integration tests covering hot-reload, malformed TOML rejection, oversized frame defense, protocol mismatch, and Privacy Mode enforcement

### 1.3 `dwl`-Style Tiling Core, Compositor & Headless Self-Test Harness (`trellis-comp`)
- [x] Pure-Rust `dwl` Window Manager core (`tags.rs`, `layout.rs`, `rules.rs`, `privacy.rs`, `workspace.rs`):
  - [x] Master-stack (`nmaster`, `mfact`), monocle, and floating layout geometry solver with safe integer math & gaps
  - [x] 9-bitmask per-monitor tags (`1..=9`), multi-tag view (`1+3`), occupied & urgent indicators
  - [x] Smart dock/undock output migration remembering origin output IDs
  - [x] Hot-reloadable regex TOML window rules + auto-float/center for dialogs/modals/PiP
  - [x] Named scratchpads & terminal window swallowing stack
  - [x] Compositor-owned `PrivacyGate` (independent user-hotkey & screen-lock triggers + post-blackout clipboard mask)
- [x] Adversarial unit tests + 100% `cargo mutants` kill rate on `privacy.rs`, `tags.rs`, and `layout.rs` (74 caught, 0 missed) + Miri verified
- [x] Research-First survey of GNOME/KDE/Hyprland/XFCE/Niri/COSMIC/`dwl` compositor patterns (`docs/RESEARCH_COMPOSITOR.md`)
- [x] Smithay Wayland backend `--headless` isolated sandbox self-test mode (virtual output `HEADLESS-0`, dynamic `wlr-layer-shell-v1` exclusive zones, `wl_shm` buffer capture, `ext-session-lock-v1`, simulated keybind/action dispatcher)
- [x] Smithay `--nested` (`winit` + `GlesRenderer` interactive dev window with live `evdev` keybind dispatch and `wl_shm` client compositing)
- [x] Smithay `--drm` bare-metal backend (DRM/KMS + GBM + EGL + `GlesRenderer` + `libseat` + `libinput` + `udev` + `Ctrl+Alt+F1..F12` VT switching + `Super+Shift+E` clean logout wired into `systemd/trellis-session`)
- [x] Rootless XWayland (Smithay `X11Wm`): X11 apps tiled/auto-floated, override-redirect menus, crash recovery, isolated E2E test
- [x] `xdg_popup` menus/dropdowns rendered, hit-tested and dismissed (pixel-checked E2E)
- [ ] Lazy XWayland start, X11 clipboard bridge, live DRM output hotplug, fractional scaling
- [ ] `smithay-egui` last-resort overlay

### 1.4 Immediate-Mode `egui` Status Bar & Session Entry (`trellis-shell` + `systemd/`)
- [x] Event-driven `egui 0.37` + `eframe` (`wgpu 30`) status bar UI (tags 1–9 with focused/occupied/urgent styling, `dwl` layout symbol, active window title, Privacy Blackout badge, AI Status & Quota pill, health alert badge, clock, live TOML theme sync)
- [x] Live reconnecting supervisor IPC client with offline fallback indicator
- [x] `/usr/share/wayland-sessions/trellis.desktop` + `systemd --user` (`trellis-session.target`) templates
- [x] Wayland `wlr-layer-shell-v1` (`smithay-client-toolkit`) surface integration + full 3-daemon isolated headless E2E test (`trellis-supervisor` + `trellis-comp` + `trellis-shell` live SHM pixel verification)

---

## Phase 2 — Daily-Driver Plumbing, Privacy Blackout & Boot-Level Safety
- [x] Phase 2 Research-First survey (`docs/RESEARCH_PHASE2.md`: `systemd-boot` UAPI.1 boot counting, GRUB `grub-reboot`, `pstore`/`ramoops`, `systemd-logind` zero-flash sleep-lock across GNOME/KDE/COSMIC/Hyprland, PipeWire & `UPower`)
- [x] `trellis-boot-guard` core library & CLI (UAPI.1 boot-counting, GRUB one-shot fallback planner, `RebootCheckpoint` without Tier-2 grant persistence, bounded `pstore`/`ramoops` forensics, `BootGuardBackend` trait + `FsSystemdBootBackend`, 100% mutation kill rate)
- [x] `AudioState`, `PowerState`, and zero-flash `SleepLockMachine` contracts in `trellis-proto` wired into `trellis-supervisor` & `trellis-shell` (100% mutation kill rate)
- [x] `trellis-rescue-tui` minimal TTY recovery console (optional Btrfs/ZFS snapshot pairing still deferred)
- [x] Live `PipeWire` audio graph bridge (`pw-dump --monitor` bounded JSON framer, incremental graph tracker, cubic volume & hot-mic detection wired into `trellis-supervisor`)
- [x] Live `zbus 5.19` system bus bridge (`systemd-logind` `Inhibit("sleep", ..., "delay")` + `PrepareForSleep` zero-flash sleep-lock, `UPower`, `power-profiles-daemon`) wired into `trellis-supervisor`
- [ ] Remaining `zbus` integrations: NetworkManager, BlueZ, AT-SPI semantic UI bridge, backlight, `wlr-gamma-control` night light, keyring
- [x] `ext-session-lock-v1` compositor protocol in `trellis-comp` (auto-Privacy Blackout + lock-surface commit tracking + isolated Wayland E2E)
- [x] `ext-idle-notify-v1` + PAM/`fprintd` screen locker client + `trellis-safe-shell` fallback locker & recovery UI
- [x] Stay awake: `zwp_idle_inhibit_manager_v1`, `trellis-awake`, `Super+Shift+A` / `Super+Ctrl+A`, logind block inhibitor for the `sleep` level, bar indicator (headless-tested; hardware check pending)
- [x] Dark screen while awake (`privacy.screen_off_awake_secs`, `trellis-awake blank`, `Super+Shift+B`; wakes unlocked with stay-awake on, locked with it off) and the battery valve that turns the `sleep` level off (headless-tested; hardware check pending)
- [ ] End-to-end Privacy Blackout: compositor protocol gating + AT-SPI cutoff + PipeWire mic teardown + cgroup v2 freezer + clipboard masking + lock-screen auto-blackout
- [ ] Daily-driver shell surfaces: Unified Launcher & Running Switcher (`systemd --user` cgroup scopes), Notifications *(implemented 2026-12-23 with a volume/brightness overlay: `trellis-shell/src/notify/`, `osd.rs`; hardware check pending)*, Quick Settings, SNI System Tray, Polkit dialog, Clipboard Manager, Screenshot/Recorder, Wallpaper daemon, XDG Portals
- [x] In-session reload (`trellis-comp --session`): Wayland socket held across compositor restarts (Qt6 apps reconnect), `shpool`-backed terminals reattach with their shells still running, GUI apps relaunched once their old instance exits, fail-closed checkpoint, `trellis-reload` restarts only what changed
- [x] Arch Linux packaging (`../TrellisDesktop-pkgbuilds` sibling folder: `trellis-desktop-local` & `trellis-desktop-git` `PKGBUILD`s) + `systemd/trellis-session` login/logout wrapper for display managers (SDDM/GDM/greetd/Ly)

---

## Phase 3 — Living Shell, Bidirectional MCP, Undo Ledger & Reboot Continuity
- [x] `trellis-rhai-host`: sandboxed `rhai 1.27` → bounded declarative `UiNode` AST + read-only `StateSnapshot` projection with op-count caps, disabled `eval`, panic isolation, and Privacy Blackout cutoff
- [x] Quiet Tool Archive (`trellis-rhai-host::archive`: SQLite store supporting Ephemeral sprouts, summon/adapt graduation hints, Cold Storage freeing active slugs, Forget/Compost deleting code while retaining `ConceptCard`s, Privacy Blackout search refusal, and standalone Rust + `egui` project scaffolding e.g. *Rusty Window*)
- [x] `trellis-sandbox`: Landlock (filesystem, `RESOLVE_UNIX`, TCP, abstract-socket & signal scopes; fails closed below ABI 6) + seccomp (no new Unix sockets, optional IPv4/IPv6 denial, no `io_uring`/`ptrace`, x32 guard) launcher with sealed descriptors, scrubbed environment and no core dumps; `trellis-supervisor::helpers` hands each helper a supervisor-assigned socket (role-by-connection)
- [x] `trellis-mcp` (part 1): `mcp.toml`, outbound MCP client over `stdio` (MCP `2026-07-28` with legacy `initialize` fallback), every server inside `trellis-sandbox`, per-tool allow/confirm/deny policy, Privacy Blackout gate, `trellis-mcp` CLI
- [x] Screen capture ("eyes"): `ext-image-copy-capture-v1` + output/toplevel `ext-image-capture-source-v1` + `ext-foreign-toplevel-list-v1` served only on a private capture socket, refused during Privacy Blackout and while locked, and the `trellis-shot` PNG CLI (GPU readback on `--drm` not yet verified on hardware)
- [x] `trellis-workshop` (part 1): remark capture (`note`), window → process → project discovery (no titles, no per-project config), per-project inbox, background worker running Claude Code headless on a workshop branch and worktree with resumable sessions, git-verified outcomes, Privacy Blackout stops capture and running batches
- [x] `trellis-workshop`: a picture of the remarked window goes with each note and is sent to the worker (best-effort; never during blackout; `attach_screenshots` switch)
- [ ] `trellis-workshop` (part 2): `Super+N` popup, voice capture, worker as a user service, merge/review flow in the shell
- [ ] `trellis-mcp` (part 2): keyring secrets, Streamable HTTP transport, inbound policy-gated Desktop MCP Server, `mcp.<server>.*` State Graph feeds
- [ ] Git Auto-Commit + SQLite Action Ledger (`InverseAction`) + 3-tier Grant Pills + 15s dead-man's-switch watchdog + thin Tier-2 Flatpak/distro bridge + Reboot Continuation Checkpoints (`pending_reboot.json`)
- [x] Conjure (`trellis-conjure`), desktop widgets: `trellis-shell --widgets` shows sandboxed Rhai scripts as layer surfaces on the desktop (drag, float, keep, dismiss, forget; files of kept ones in `~/.config/trellis/sprouts/`), and the AI makes them on request through the `conjure` action group (`create_widget` and six more tools, each answering with a picture)
- [x] Chat panel: `Super+Space` opens `trellis-shell --chat` on the right edge (streamed replies from `trellis-ai ask --events`, stop, copy/paste, optional spoken replies through `[ai.voice]`; refused during Privacy Blackout)
- [x] `trellis-speak`: resident `cadenzia` voice for the chat panel; replies are spoken sentence by sentence while they are written, with the user's own voice settings and pronunciations
- [ ] `trellis-ai`: cloud providers + local `ollama`/`llama.cpp` fallback + local Markdown/SQLite memory

---

## Phase 4 — Workshop Voice Mode, Craft & Graft Engine & Living Application Set
- [ ] `trellis-voice`: local PipeWire wake-word + AEC/VAD/barge-in + `whisper.cpp` STT + native Rust TTS (`cadenzia` on crates.io) / Piper/Kokoro TTS wired into Workshop Mode & Privacy Blackout
- [ ] `trellis-app-sdk`: live theme sync, built-in `AccessKit`/`egui_mcp` endpoint, inter-app `pipe.*`, contextual Modify/Graft hotkey, `app.toml` Bubblewrap/Landlock manifest sandbox, Living Apps & MCP Manager UI
- [ ] `trellis-craft`: REA-style inspection, `MECHANICS.md`/`mechanics.json`, SPDX license & `ATTRIBUTION.md` generator, automated `build` + headless compositor `app-screenshot` + AccessKit `mechanics` verification rounds
- [ ] Optional `trellis-greeter` (`egui` greeter for `greetd`)
