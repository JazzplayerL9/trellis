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
- [x] Adversarial unit tests (15 tests passing); [ ] full `cargo mutants` sweep across `config.rs` & `contracts.rs`

### 1.2 Supervisor & Hot-Reload Broker (`trellis-supervisor`)
- [x] Load/generate default `~/.config/trellis/config.toml` and watch parent dir with `notify`
- [x] Validate candidate TOML in memory before applying; reject broken configs cleanly and emit structured `HealthEvent`s
- [x] Bounded Health Ring Buffer (capped memory)
- [x] Unix domain socket IPC broker (`$XDG_RUNTIME_DIR/trellis/supervisor.sock`) with streaming max-frame guard, SemVer handshake enforcement, and broadcast pub/sub for `StateDelta`s
- [x] Compositor-authoritative `PrivacyMode` state gate (rejects unauthorized AI/client toggles; severs AI/MCP sockets immediately)
- [x] Integration tests covering hot-reload, malformed TOML rejection, oversized frame defense, protocol mismatch, and Privacy Mode enforcement (4 tests passing)

### 1.3 `dwl`-Style Tiling Core, Compositor & Headless Self-Test Harness (`trellis-comp`)
- [x] Pure-Rust `dwl` Window Manager core (`tags.rs`, `layout.rs`, `rules.rs`, `privacy.rs`, `workspace.rs`):
  - [x] Master-stack (`nmaster`, `mfact`), monocle, and floating layout geometry solver with safe integer math & gaps
  - [x] 9-bitmask per-monitor tags (`1..=9`), multi-tag view (`1+3`), occupied & urgent indicators
  - [x] Smart dock/undock output migration remembering origin output IDs
  - [x] Hot-reloadable regex TOML window rules + auto-float/center for dialogs/modals/PiP
  - [x] Named scratchpads & terminal window swallowing stack
  - [x] Compositor-owned `PrivacyGate` (independent user-hotkey & screen-lock triggers + post-blackout clipboard mask)
- [x] Adversarial unit tests (19 tests) + 100% `cargo mutants` kill rate on `privacy.rs` and `tags.rs` (49 caught, 0 missed)
- [ ] Research-First survey of GNOME/KDE/Hyprland/XFCE/Niri/COSMIC/`dwl` compositor patterns (`docs/RESEARCH_COMPOSITOR.md`)
- [ ] Smithay Wayland backend wiring: **`--headless` isolated sandbox self-test mode first** (virtual output + `wlr-screencopy` PNG capture + virtual input simulation), then `--nested` (`winit` dev window), then feature-gated DRM/KMS + on-demand XWayland + `smithay-egui` last-resort overlay

### 1.4 Immediate-Mode `egui` Status Bar & Session Entry (`trellis-shell` + `systemd/`)
- [x] Event-driven `egui 0.37` + `eframe` (`wgpu 30`) status bar UI (tags 1–9 with focused/occupied/urgent styling, `dwl` layout symbol, active window title, Privacy Blackout badge, AI Status & Quota pill, health alert badge, clock, live TOML theme sync)
- [x] Live reconnecting supervisor IPC client with offline fallback indicator
- [x] `/usr/share/wayland-sessions/trellis.desktop` + `systemd --user` (`trellis-session.target`) templates
- [x] Wayland `wlr-layer-shell-v1` (`smithay-client-toolkit`) surface integration + full 3-daemon isolated headless E2E test (`trellis-supervisor` + `trellis-comp` + `trellis-shell` live SHM pixel verification)

---

## Phase 2 — Daily-Driver Plumbing, Privacy Blackout & Boot-Level Safety
- [ ] `pipewire-rs` audio graph & per-app mixer state streams
- [ ] `zbus` integrations: `systemd-logind` delay sleep lock (`Inhibit("sleep", ..., "delay")`), `UPower`, `power-profiles-daemon`, NetworkManager, BlueZ, AT-SPI semantic UI bridge, backlight, `wlr-gamma-control` night light, keyring
- [ ] `ext-session-lock-v1` + `ext-idle-notify-v1` + PAM/`fprintd` screen locker + `trellis-safe-shell` fallback locker & recovery UI
- [ ] `trellis-boot-guard` + `trellis-rescue-tui`: `systemd-boot` boot-counting / GRUB `grub-reboot` A/B fallback, LKG kernel/initramfs preservation, optional Btrfs/ZFS snapshots, `pstore`/`journalctl -b -1` forensics, minimal TTY rescue console
- [ ] End-to-end Privacy Blackout: compositor protocol gating + AT-SPI cutoff + PipeWire mic teardown + cgroup v2 freezer + clipboard masking + lock-screen auto-blackout
- [ ] Daily-driver shell surfaces: Unified Launcher & Running Switcher (`systemd --user` cgroup scopes), Notifications, Quick Settings, SNI System Tray, Polkit dialog, Clipboard Manager, Screenshot/Recorder, Wallpaper daemon, XDG Portals

---

## Phase 3 — Living Shell, Bidirectional MCP, Undo Ledger & Reboot Continuity
- [ ] `trellis-rhai-host`: sandboxed Rhai → `egui` + `egui_plot` + State Graph widgets & ephemeral sprouts (`btop2`) with op-count caps & panic isolation
- [ ] Quiet Tool Archive (`~/.local/share/trellis/archive/` + local SQLite index tracking description, recall/adaptation counts, pruning, and Privacy Blackout exclusion) so weeks-old ephemeral tools can be recalled, adapted to new roles, or suggested for graduation into standalone Git projects
- [ ] `trellis-mcp`: `mcp.toml` + keyring secrets + outbound MCP Client (`stdio`/Streamable HTTP) + inbound policy-gated Desktop MCP Server + `mcp.<server>.*` State Graph feeds
- [ ] Git Auto-Commit + SQLite Action Ledger (`InverseAction`) + 3-tier Grant Pills + 15s dead-man's-switch watchdog + thin Tier-2 Flatpak/distro bridge + Reboot Continuation Checkpoints (`pending_reboot.json`)
- [ ] `trellis-ai`: cloud providers + local `ollama`/`llama.cpp` fallback + local Markdown/SQLite memory + hotkey slide-out `egui` console

---

## Phase 4 — Workshop Voice Mode, Craft & Graft Engine & Living Application Set
- [ ] `trellis-voice`: local PipeWire wake-word + AEC/VAD/barge-in + `whisper.cpp` STT + Piper/Kokoro TTS wired into Workshop Mode & Privacy Blackout
- [ ] `trellis-app-sdk`: live theme sync, built-in `AccessKit`/`egui_mcp` endpoint, inter-app `pipe.*`, contextual Modify/Graft hotkey, `app.toml` Bubblewrap/Landlock manifest sandbox, Living Apps & MCP Manager UI
- [ ] `trellis-craft`: REA-style inspection, `MECHANICS.md`/`mechanics.json`, SPDX license & `ATTRIBUTION.md` generator, automated `build` + headless compositor `app-screenshot` + AccessKit `mechanics` verification rounds
- [ ] Optional `trellis-greeter` (`egui` greeter for `greetd`)
