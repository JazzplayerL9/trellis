# Trellis Desktop — Roadmap

What is done, by phase, and where to find what is open. A ticked item is in `dev` with tests and
documentation. That does not mean it was confirmed on real hardware: [STATUS.md](../STATUS.md) says
what was.

## Goal

*Trellis is a complete, configurable Linux desktop that tiles your windows by default, with an
assistant built in that can set it up for you.*

It is not there yet. Three questions for every feature:

1. **Complete:** does it work right after installing, without editing a file?
2. **Configurable:** can it be changed, hidden or replaced?
3. **Tiling by default:** does it leave the room to the windows, and does floating work as well?

What is missing most: Wi-Fi, Bluetooth and sound outputs without another program, screenshots of an
area, screen sharing, a settings program for more than voices, and an installation in one step.

## What is open

One list, in the order it is worked on: the [punch list](https://github.com/JazzplayerL9/trellis/blob/handoff/PUNCHLIST.md) on the branch `handoff`.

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
- [x] Load `~/.config/trellis/trellis.toml` (or `config.toml`, generated when neither exists) and watch its folder with `notify`
- [x] Validate candidate TOML in memory before applying; reject broken configs cleanly and emit structured `HealthEvent`s
- [x] Bounded Health Ring Buffer (capped memory)
- [x] Unix domain socket IPC broker (`$XDG_RUNTIME_DIR/trellis/supervisor.sock`) with streaming max-frame guard, SemVer handshake enforcement, and broadcast pub/sub for `StateDelta`s
- [x] Compositor-authoritative `PrivacyMode` state gate (rejects unauthorized AI/client toggles; severs AI/MCP sockets immediately)
- [x] Integration tests covering hot-reload, malformed TOML rejection, oversized frame defense, protocol mismatch, and Privacy Mode enforcement

### 1.3 `dwl`-Style Tiling Core, Compositor & Headless Self-Test Harness (`trellis-comp`)
- [x] Pure-Rust `dwl` Window Manager core (`tags.rs`, `rules.rs`, `privacy.rs`, `workspace.rs`):
  - [x] Master-stack (`nmaster`, `mfact`), monocle, and floating layout geometry solver with safe integer math & gaps
  - [x] Layouts as a crate of their own (`trellis-layout`): open layout names, a registry, the gap rule in the host, and 21 layouts (tile on four sides, centre, fair, dwindle, spiral, tree, zones, corners, magnifier, monocle, fullscreen, columns, rows, floating); a default layout per tag in the settings
  - [x] The `tree` layout, which remembers its cuts; a dragged tile goes to any side of another, with outlines of where it lands
  - [x] Keys for it: turn a tile and its neighbour, choose the side for the next window
  - [x] Own layouts as scripts (`trellis-layout-script`), which can remember, resize and take commands, or as sets of zones, and shortcuts for layouts (`[keys.layouts]`)
  - [x] Windows as tabs in one tile (`Super+G`)
  - [x] Window rules for screen, size, place, slot, share and tabs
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
- [x] X11 clipboard bridge and live DRM output hotplug (hotplug not yet confirmed on hardware)
- [x] Look and motion: rounded corners, borders, shadows, animations, wallpaper by day and night; layout transactions
- [x] Copy and upload only what changed, and sleep until something happens (`TRELLIS_PERF_LOG`)
- [x] Moving and resizing windows with the mouse
- [x] Crash recovery: the session wrapper starts the compositor again, locked if it was; watchdogs for the compositor, the supervisor, the shell and the widgets (`trellis-watch`)
- [x] List of shortcuts on the screen (`trellis-shell --keys`)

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
- [x] `ext-session-lock-v1` compositor protocol in `trellis-comp` (auto-Privacy Blackout + lock-surface commit tracking + isolated Wayland E2E)
- [x] `ext-idle-notify-v1` + PAM/`fprintd` screen locker client + `trellis-safe-shell` fallback locker & recovery UI
- [x] Show desktop (`Super+Ctrl+D`): a view of the output without its windows, then without its widgets; held, further taps walk on, and a new press goes back
- [x] Stay awake: `zwp_idle_inhibit_manager_v1`, `trellis-awake`, `Super+Shift+A` / `Super+Ctrl+A`, logind block inhibitor for the `sleep` level, bar indicator
- [x] The stay-awake cup always on the bar, with clicks and a menu, and levels that end by themselves (`trellis-awake on --for 1h`) (headless-tested; hardware check pending)
- [x] Dark screen while awake (`privacy.screen_off_awake_secs`, `trellis-awake blank`, `Super+Shift+B`; wakes unlocked with stay-awake on, locked with it off) and the battery valve that turns the `sleep` level off (the valve is not confirmed on hardware)
- [x] Night light: `[night_light]`, `trellis-night`, `Super+Shift+N`; the display's gamma table with a drawn fallback, on the clock of the day and night wallpaper (switching seen on hardware; the schedule is not confirmed there)
- [x] Low battery: a warning, then a minute to plug in before hibernating
- [x] Private windows: password managers are black in every picture (`[privacy] private_windows`)
- [x] Scenes: `~/.config/trellis/scenes/NAME.toml`, `trellis-scene start NAME`, the AI's `start_scene`
- [x] Scenes in the launcher (`Super+R`)
- [x] Scenes: a shortcut (`[keys.scenes]`), `trellis-scene save NAME` makes one of what is open, with sizes, tabs, the shape of a tree and the project's folder
- [x] Privacy Blackout, what exists today: AI connections cut, running replies and Workshop batches stopped, screen capture and window list refused, note popup refused, automatic while locked
- [x] Launcher (`Super+R`, bemenu), system tray, notifications, volume and brightness overlay, bar icons with tooltips, startup programs in `systemd --user` scopes with a polkit agent, `trellis-shot` screenshots
- [x] The clipboard keeps what was copied when its program closes (`trellis-clip`; first step of the clipboard history; the findings of the first security review are fixed)
- [x] Clipboard history: the list on `Super+V` (`trellis-shell --clipboard`; not yet confirmed on hardware)
- [x] In-session reload (`trellis-comp --session`): Wayland socket held across compositor restarts (Qt6 apps reconnect), `shpool`-backed terminals reattach with their shells still running, GUI apps relaunched once their old instance exits, fail-closed checkpoint, `trellis-reload` restarts only what changed
- [x] Arch Linux package recipe (`packaging/arch/PKGBUILD`, checked by `scripts/check-package.sh`; it waits for the first release tag) + `systemd/trellis-session` login/logout wrapper for display managers (SDDM/GDM/greetd/Ly)

---

## Phase 3 — Living Shell, Bidirectional MCP, Undo Ledger & Reboot Continuity
- [x] `trellis-rhai-host`: sandboxed `rhai 1.27` → bounded declarative `UiNode` AST + read-only `StateSnapshot` projection with op-count caps, disabled `eval`, panic isolation, and Privacy Blackout cutoff
- [x] Quiet Tool Archive (`trellis-rhai-host::archive`: SQLite store supporting Ephemeral sprouts, summon/adapt graduation hints, Cold Storage freeing active slugs, Forget/Compost deleting code while retaining `ConceptCard`s, Privacy Blackout search refusal, and standalone Rust + `egui` project scaffolding e.g. *Rusty Window*)
- [x] `trellis-sandbox`: Landlock (filesystem, `RESOLVE_UNIX`, TCP, abstract-socket & signal scopes; fails closed below ABI 6) + seccomp (no new Unix sockets, optional IPv4/IPv6 denial, no `io_uring`/`ptrace`, x32 guard) launcher with sealed descriptors, scrubbed environment and no core dumps; `trellis-supervisor::helpers` hands each helper a supervisor-assigned socket (role-by-connection)
- [x] `trellis-mcp` (part 1): `mcp.toml`, outbound MCP client over `stdio` (MCP `2026-07-28` with legacy `initialize` fallback), every server inside `trellis-sandbox`, per-tool allow/confirm/deny policy, Privacy Blackout gate, `trellis-mcp` CLI
- [x] Screen capture ("eyes"): `ext-image-copy-capture-v1` + output/toplevel `ext-image-capture-source-v1` + `ext-foreign-toplevel-list-v1` served only on a private capture socket, refused during Privacy Blackout and while locked, and the `trellis-shot` PNG CLI
- [x] `trellis-workshop` (part 1): remark capture (`note`), window → process → project discovery (no titles, no per-project config), per-project inbox, background worker running Claude Code headless in a clone of its own, on a workshop branch, with resumable sessions, git-verified outcomes, Privacy Blackout stops capture and running batches
- [x] `trellis-workshop`: a picture of the remarked window goes with a note and is sent to the worker, for the projects listed in `picture_projects` (off by default; best-effort; never during blackout)
- [x] `trellis-workshop`: the worker runs caged: sandboxed commands without network, file tools limited to its own clone, commits fetched onto the workshop branch
- [x] `trellis-workshop`: `Super+N` note popup, unsorted remarks and `assign`
- [x] Conjure (`trellis-conjure`), desktop widgets: `trellis-shell --widgets` shows sandboxed Rhai scripts as layer surfaces on the desktop (drag, float, keep, take off the screen; the `Super+Shift+D` drawer shows all of them with live previews, and any of them can be used inside it; `Super+Shift+W` hides all; files of kept ones in `~/.config/trellis/sprouts/`), and the AI makes them on request through the `conjure` action group (`create_widget` and six more tools, each answering with a picture)
- [x] Chat panel: `Super+Space` opens `trellis-shell --chat` on the right edge (streamed replies from `trellis-ai ask --events`, stop, copy/paste, optional spoken replies through `[ai.voice]`; refused during Privacy Blackout)
- [x] AI memory: one private TOML file the user can read and edit (`trellis-ai memory`), written only from the user's own typed "remember ..." or the command, never by a model; labels and a review list for text of outside origin; local-only entries; refused secrets; panel line with `Ctrl+Z` undo
- [x] `trellis-speak`: resident `cadenzia` voice for the chat panel; replies are spoken sentence by sentence while they are written, with the user's own voice settings and pronunciations
- [x] Push to talk in the chat panel (`Super+Ctrl+Space`, or `Ctrl+Space` inside it): local `whisper.cpp` recognition, microphone open only while talking, refused during Privacy Blackout and the lock
- [x] `trellis-ai`: Claude (Claude Code), Gemini (`agy`) and a local OpenAI-compatible server, tried in order; the desktop as an MCP server (`trellis-desktop-mcp`)
- [x] AI desktop actions within `[ai.actions]`, rate limits, audit log (`trellis-ai log`) and `trellis-ai undo`
- [x] The AI can ask how busy the computer is; the user reads the answer first (`system_report`)
- [x] The same for the devices and the network, without names of networks, addresses and serial numbers
- [x] The same for services that failed and the end of their logs, without names, addresses and secrets
- [x] Web lookups for typed questions (`[ai.web]`, off by default)
- [x] Workshop chats: the AI in one project folder (`/workshop`)
- [x] Chat panel: select and copy text with the mouse; widgets: room on the disk and the busiest programs

---

## Phase 4 — Workshop Voice Mode, Craft & Graft Engine & Living Application Set
- [x] Spoken replies with `cadenzia`/Kokoro (`trellis-speak`, see Phase 3)
