# Trellis Desktop — Roadmap

What comes next, then the full checklist by phase. A ticked item is in `dev` with tests and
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

## In progress

In `dev`, not finished:

- **3D printers** in workshop chats: tried against stand-ins only. Looking is free; printing, heating, moving and settings each ask.
- **Web search** for the AI: typed questions only so far.
- **Usable in pieces:** drawing, tray, notifications, lock, speech and sandbox stand alone. Next: standard protocols on both sides, so the shell runs on other compositors and other bars on ours.

Next, before more AI features:

- **Settings by the AI,** one card per change, with undo and reset.
- **Controls in the bar:** power, volume, brightness and more, each of which can be shown, hidden and moved; own widgets as plugins ([plan](https://github.com/JazzplayerL9/trellis/blob/handoff/plans/bar-controls.md)).
- **Daily-driver basics:** several monitors ([plan](https://github.com/JazzplayerL9/trellis/blob/handoff/plans/monitors.md)), screenshots, screen sharing, configurable keys and keyboard layouts, touch and gestures, fractional scaling.
- **Easy by default:** a first start that sets itself up, installation in one step.

## What comes next

For the AI, in this order:

1. **Memory.** The AI remembers what matters between conversations. The first version is in `dev` (written only by the user's own words). Next: memories the model proposes, each behind a confirmation card.
2. **Speaking up first.** It may start a conversation when something needs attention.
3. **Long jobs.** Work that continues in the background and reports back.
4. **Workshop: CAD and 3D printing.** The AI designs parts and prepares prints. The user approves every print.
5. **Web, files and calendar.** Only behind the data safety plan, because a page or file could try to steer the AI or make it leak something.
6. **Routines.** Things it does at set times or occasions.
7. **A wake word**, recognised on this computer.
8. **Phone.** Reaching the desktop's AI from a phone.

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
  - [x] Layouts as a crate of their own (`trellis-layout`): open layout names, a registry, the gap rule in the host, and 19 layouts (tile on four sides, centre, fair, dwindle, spiral, corners, magnifier, monocle, fullscreen, columns, rows, floating); a default layout per tag in the settings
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
- [ ] Lazy XWayland start, fractional scaling, keyboard layouts from the settings, touchpad gestures, configurable keys
- [x] Moving and resizing windows with the mouse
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
- [ ] Remaining `zbus` integrations: NetworkManager, BlueZ, AT-SPI semantic UI bridge, backlight, keyring
- [x] `ext-session-lock-v1` compositor protocol in `trellis-comp` (auto-Privacy Blackout + lock-surface commit tracking + isolated Wayland E2E)
- [x] `ext-idle-notify-v1` + PAM/`fprintd` screen locker client + `trellis-safe-shell` fallback locker & recovery UI
- [x] Show desktop (`Super+Ctrl+D`): a view of the output without its windows, then without its widgets; held, further taps walk on, and a new press goes back (headless-tested; hardware check pending)
- [x] Stay awake: `zwp_idle_inhibit_manager_v1`, `trellis-awake`, `Super+Shift+A` / `Super+Ctrl+A`, logind block inhibitor for the `sleep` level, bar indicator (headless-tested; hardware check pending)
- [x] The stay-awake cup always on the bar, with clicks and a menu, and levels that end by themselves (`trellis-awake on --for 1h`) (headless-tested; hardware check pending)
- [x] Dark screen while awake (`privacy.screen_off_awake_secs`, `trellis-awake blank`, `Super+Shift+B`; wakes unlocked with stay-awake on, locked with it off) and the battery valve that turns the `sleep` level off (headless-tested; hardware check pending)
- [x] Night light: `[night_light]`, `trellis-night`, `Super+Shift+N`; the display's gamma table with a drawn fallback, on the clock of the day and night wallpaper (tested without a screen; hardware check pending)
- [x] Scenes: `~/.config/trellis/scenes/NAME.toml`, `trellis-scene start NAME`, the AI's `start_scene` (tested without a screen; hardware check pending)
- [x] Scenes in the launcher (`Super+R`)
- [x] Scenes: a shortcut (`[keys.scenes]`), `trellis-scene save NAME` makes one of what is open (tested without a screen)
- [ ] Scenes, the rest: saving one from the launcher or by asking the AI
- [x] Privacy Blackout, what exists today: AI connections cut, running replies and Workshop batches stopped, screen capture and window list refused, note popup refused, automatic while locked
- [ ] Privacy Blackout, the rest: PipeWire microphone teardown, cgroup v2 freezer, AT-SPI cutoff and clipboard masking (once the AI can use either)
- [x] Launcher (`Super+R`, bemenu), system tray, notifications, volume and brightness overlay, bar icons with tooltips, startup programs in `systemd --user` scopes with a polkit agent, `trellis-shot` screenshots
- [x] The clipboard keeps what was copied when its program closes (`trellis-clip`; first step of the clipboard history; the findings of the first security review are fixed)
- [x] Clipboard history: the list on `Super+V` (`trellis-shell --clipboard`; not yet confirmed on hardware)
- [ ] Running-app switcher, Quick Settings, screen recording, XDG portals, Trellis's own polkit dialog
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
- [x] `trellis-workshop`: a picture of the remarked window goes with a note and is sent to the worker, for the projects listed in `picture_projects` (off by default; best-effort; never during blackout)
- [x] `trellis-workshop`: the worker runs caged: sandboxed commands without network, file tools limited to its own clone, commits fetched onto the workshop branch
- [x] `trellis-workshop`: `Super+N` note popup, unsorted remarks and `assign`
- [ ] `trellis-workshop` (part 2): voice capture, worker as a user service, merge/review flow in the shell
- [ ] `trellis-mcp` (part 2): keyring secrets, Streamable HTTP transport, inbound policy-gated Desktop MCP Server, `mcp.<server>.*` State Graph feeds
- [ ] Git Auto-Commit + SQLite Action Ledger (`InverseAction`) + 3-tier Grant Pills + 15s dead-man's-switch watchdog + thin Tier-2 Flatpak/distro bridge + Reboot Continuation Checkpoints (`pending_reboot.json`)
- [x] Conjure (`trellis-conjure`), desktop widgets: `trellis-shell --widgets` shows sandboxed Rhai scripts as layer surfaces on the desktop (drag, float, keep, take off the screen; the `Super+Shift+D` drawer shows all of them with live previews, and any of them can be used inside it; `Super+Shift+W` hides all; files of kept ones in `~/.config/trellis/sprouts/`), and the AI makes them on request through the `conjure` action group (`create_widget` and six more tools, each answering with a picture)
- [x] Chat panel: `Super+Space` opens `trellis-shell --chat` on the right edge (streamed replies from `trellis-ai ask --events`, stop, copy/paste, optional spoken replies through `[ai.voice]`; refused during Privacy Blackout)
- [x] AI memory: one private TOML file the user can read and edit (`trellis-ai memory`), written only from the user's own typed "remember ..." or the command, never by a model; labels and a review list for text of outside origin; local-only entries; refused secrets; panel line with `Ctrl+Z` undo
- [x] `trellis-speak`: resident `cadenzia` voice for the chat panel; replies are spoken sentence by sentence while they are written, with the user's own voice settings and pronunciations
- [x] Push to talk in the chat panel (`Super+Ctrl+Space`, or `Ctrl+Space` inside it): local `whisper.cpp` recognition, microphone open only while talking, refused during Privacy Blackout and the lock
- [x] `trellis-ai`: Claude (Claude Code), Gemini (`agy`) and a local OpenAI-compatible server, tried in order; the desktop as an MCP server (`trellis-desktop-mcp`)
- [x] AI desktop actions within `[ai.actions]`, rate limits, audit log (`trellis-ai log`) and `trellis-ai undo`
- [ ] The items under [In progress](#in-progress) and [What comes next](#what-comes-next)

---

## Phase 4 — Workshop Voice Mode, Craft & Graft Engine & Living Application Set
- [x] Spoken replies with `cadenzia`/Kokoro (`trellis-speak`, see Phase 3)
- [ ] `trellis-voice`: local PipeWire wake-word + AEC/VAD/barge-in + `whisper.cpp` STT wired into Workshop Mode & Privacy Blackout
- [ ] `trellis-app-sdk`: live theme sync, built-in `AccessKit`/`egui_mcp` endpoint, inter-app `pipe.*`, contextual Modify/Graft hotkey, `app.toml` Bubblewrap/Landlock manifest sandbox, Living Apps & MCP Manager UI
- [ ] `trellis-craft`: REA-style inspection, `MECHANICS.md`/`mechanics.json`, SPDX license & `ATTRIBUTION.md` generator, automated `build` + headless compositor `app-screenshot` + AccessKit `mechanics` verification rounds
- [ ] Optional `trellis-greeter` (`egui` greeter for `greetd`)
