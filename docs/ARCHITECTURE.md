# Trellis Desktop — Architecture & Feature Blueprint

> **Trellis Desktop (`trellis`)** — *An exploratory Rust + Wayland desktop built around a minimal, resilient frame designed to support a living, user-steered desktop and application set.*

> [!NOTE]
> **Project Posture:** Trellis is an ambitious, long-term exploration in personal computing. Rather than promising everything at once, this blueprint lays out the north-star ideas we hope to prove out alongside grounded, incremental phases where each milestone is independently useful on GNU/Linux.

> [!IMPORTANT]
> **This document describes the *target* design, mostly in the present tense.** Items marked *(planned)* are not built yet, and anything not marked should still be checked against [`STATUS.md`](../STATUS.md), the source of truth for what is implemented and tested today.

---

## 1. Vision & Design Principles

Trellis explores what a daily-driver GNU/Linux Wayland desktop could feel like if a minimal, `dwl`-inspired Rust compositor and an immediate-mode **`egui`** shell were designed from the ground up to collaborate with local and cloud AI tools.

Our long-term hope is a desktop that grows organically around the user's workflow: starting from a rock-solid tiling core, adding voice/text co-development and bidirectional MCP, experimenting with crafting missing utilities on demand (or cleanly reimplementing isolated features from larger open-source projects with clear license attribution), and making it easy to prune what you don't keep—all while treating **compositor-enforced Privacy Blackout**, **explicit user-granted OS actions**, **process sandboxing**, and **layered recovery paths** as foundational priorities rather than afterthoughts.

### Core Design Principles
1. **Software Is Just a Tool (On-Demand, Adaptable, Disposable):** Treat most software as lightweight on-demand tooling built for daily operations—easily spawned for the task at hand, adapted/grafted into a new role when needs shift, discarded cleanly without residue when finished, and promoted to a permanent app only when it truly earns its keep.
2. **Boring Compositor, Malleable Shell:** Keep the Wayland compositor small, auditable, and free of user/AI script execution. If the shell crashes, open applications should stay alive and hardcoded recovery hotkeys should remain reachable (with a minimal `smithay-egui` in-compositor overlay as a last-resort fallback).
3. **Privacy Blackout at the Process Boundary:** Rather than relying on prompt instructions, isolate AI, voice, craft, and local MCP daemons in restricted sandboxes with no direct access to Wayland, PipeWire, AT-SPI, `/proc`, or system logs. Route all capabilities through a single supervisor broker that can sever sockets and freeze cgroups when Privacy Mode is enabled.
4. **Transactional & Recoverable by Default:** Track configs, widgets, window rules, crafted apps, and MCP definitions in a local Git repository; record typed inverses for runtime OS actions in an Action Ledger; guard binary and display swaps with a 15-second confirmation watchdog; and pair kernel/boot mutations with A/B fallback entries and TTY rescue tooling.
5. **Evidence-Driven & Properly Attributed Crafting:** When crafting utilities or drawing inspiration from open-source software, separate observed behavior from guesses (`MECHANICS.md` / `mechanics.json`), verify builds with automated checks, and generate transparent SPDX license and `ATTRIBUTION.md` records.
6. **Capability-Bounded Execution:** Run ephemeral UI inside op-budgeted Rhai; run promoted native Rust apps and AI-authored local MCP servers inside Bubblewrap/Landlock sandboxes governed by explicit `app.toml` manifests.
7. **Local-First Voice & Offline Recovery:** Keep raw microphone audio local (local wake-word + PipeWire AEC/VAD + local Whisper STT + optional local TTS), and maintain an offline local LLM option alongside deterministic Safe-Mode and TTY rollback tools so recovery does not depend on network access.

---

## 2. High-Level System Architecture

```mermaid
flowchart TB
    subgraph Kernel["Trusted Minimal Base"]
        Comp["trellis-comp<br/>(Rust dwl-style Smithay Compositor)<br/>• Master-stack / Monocle / Floating<br/>• 9 Tags/Output, Scratchpads, Swallowing<br/>• Smart Dock/Undock, SSD Borders, Gaps<br/>• Headless Virtual Output (Verification)<br/>• On-demand XWayland, Input/Gestures<br/>• Native Privacy Gate + Border Indicator<br/>• smithay-egui Last-Resort Fallback Overlay<br/>• Hardcoded Escape Hotkeys"]
        Sup["trellis-supervisor & Capability Broker<br/>• Reactive State Graph (OS + MCP + App Pipes)<br/>• AT-SPI / AccessKit Semantic UI Bridge<br/>• Policy Gate (Tier 0 / 1 / 2)<br/>• Inbound Desktop MCP Server<br/>• Git Auto-Commit & SQLite Action Ledger<br/>• App Launcher (systemd --user scopes)<br/>• Watchdog + Health Ring Buffer<br/>• Privacy Cutoff & cgroup v2 Freezer"]
        Safe["trellis-safe-shell<br/>(Minimal Recovery UI + Fallback Locker)"]
        Boot["trellis-boot-guard & trellis-rescue-tui<br/>• A/B Boot Fallback (systemd-boot / GRUB)<br/>• Preserved LKG Kernel/Initramfs + CoW Snapshots<br/>• Reboot Checkpoint & Resume + pstore Forensics<br/>• TTY Rescue Console if GPU/Wayland Fails"]
    end

    subgraph System["GNU/Linux Plumbing"]
        PW["PipeWire<br/>(Audio, Mic Graph & AEC)"]
        DBus["D-Bus / zbus<br/>(logind, UPower, NM, BlueZ, AT-SPI,<br/>power-profiles, fprintd, Keyring, Portals)"]
        FS["Git Repo + Flatpak/Distro Bridge +<br/>Optional Btrfs/ZFS Snapshot Hook"]
    end

    subgraph LivingShell["Malleable Immediate-Mode Shell & Living Apps (egui + wgpu + SCTK)"]
        Shell["trellis-shell<br/>• TOML Status Bar + SNI Tray + AI Quota/State Pill<br/>• Unified Launcher & Running Switcher<br/>• Living Apps & MCP Manager<br/>• Notifications, Quick Settings, Clipboard<br/>• Screenshot/Record, Wallpaper, Night Light<br/>• Polkit Dialog, Lock UI, AI Console & Grant Pills"]
        Rhai["trellis-rhai-host<br/>• Sandboxed egui + egui_plot + State Graph<br/>• Per-Frame Op-Count Budget & Panic Isolation"]
        Apps["Living Application Set (trellis-app-sdk)<br/>• Promoted Rust+egui Apps (btop2, meld, etc.)<br/>• Live Theme Sync & AccessKit/egui_mcp Bridge<br/>• Inter-App Piping & Contextual Modify Hotkey<br/>• craft.json + ATTRIBUTION.md + Bubblewrap/Landlock"]
    end

    subgraph Sandbox["Sandboxed AI, Voice, Craft & MCP (cgroup v2 / Bubblewrap)"]
        AI["trellis-ai<br/>• Cloud Providers + Local Ollama/llama.cpp<br/>• Workshop Dialogue Manager<br/>• MCP Client (stdio & Streamable HTTP)<br/>• Local TOML Memory"]
        Voice["trellis-voice<br/>• Local Wake-Word (openWakeWord/rustpotter)<br/>• PipeWire AEC + VAD + Barge-In<br/>• Local whisper.cpp STT & Piper/Kokoro TTS"]
        Craft["trellis-craft<br/>• CraftAnything + REA-Style MCP Inspector<br/>• MECHANICS.md / mechanics.json / ATTRIBUTION.md<br/>• Build + Headless Screencopy + AccessKit Checks"]
        MCP["External & AI-Authored Local MCP Servers<br/>(mcp.toml + Keyring Secrets + Sandbox)"]
    end

    Comp <--> Sup
    PW <--> Sup
    DBus <--> Sup
    FS <--> Sup
    Sup <--> Shell
    Shell --> Rhai
    Sup <--> Apps
    Sup -->|"Privacy Cutoff<br/>(Sever + cgroup Freeze)"| AI
    Sup -->|"Privacy Cutoff<br/>(Sever PipeWire Mic + Freeze)"| Voice
    Sup <-->|"Headless Verification<br/>& Privacy Cutoff"| Craft
    Sup <-->|"Policy-Gated MCP Feeds<br/>& Privacy Cutoff"| MCP
    AI <-->|"MCP Client & Co-Build"| Craft
    AI <-->|"MCP Client"| MCP
    AI <-->|"AccessKit / Per-App MCP"| Apps
    Comp -.->|"On 3x Shell Crash / Hotkey"| Safe
```

---

## 3. Subsystem Specifications

### 3.1 `trellis-comp` — Rust `dwl`-Style Wayland Compositor & Window Behavior
A deliberately minimal tiling compositor built on **Smithay**, modeled on `dwl`. Rounded corners, shadows and short animations are drawn by the compositor (`look/`); blur is left out to stay small and debuggable.

* **Layouts & Tiling:** Master-stack (`nmaster`, `mfact`), monocle, and floating layouts, with independent per-workspace layout/`mfact`/`nmaster`. Rootless XWayland (Smithay `X11Wm`) is started with the `--drm`/`--nested` backends; lazy start on first X11 client is *(planned)*.
* **Fullscreen:** `Super+Shift+F`, `xdg_toplevel.set_fullscreen` and `_NET_WM_STATE_FULLSCREEN`. The window covers the output, the bar and `top` layer surfaces that take no keyboard; the `overlay` layer, `top` surfaces that take the keyboard and the lock stay above. The focused window decides: focus on a tiled window ends fullscreen, a floating window that gets the focus rises above it, and a window in the background cannot cover the screen. `WmState::fullscreen_window_on` names the covering window. No direct scanout. *(Implemented; see `crates/trellis-comp/src/workspace/fullscreen.rs` and `wayland_headless/fullscreen.rs`.)*
* **Decorations, Borders & Gaps:** `dwl`-style **Server-Side Decorations (SSD)** via `xdg-decoration-unstable-v1` (no titlebars) with rounded corners, a border (2 px by default) that lies outside the client's content, gaps and live theme colors.
* **Focus & Pointer Behavior:** **Focus-follows-mouse** (sloppy focus) with per-tag focus memory. `input.focus_follows_mouse = false` means click to focus. Pointer warping and `Super + LMB/RMB` drag move/resize are *(planned)*.
* **Multi-Monitor Tags & Laptop Hotplug:** Independent per-monitor tag bitmasks (`1–9` per output, multi-tag viewing like `1+3`) and **dock/undock migration** logic in `CompositorCore` (tested). The `--drm` backend follows monitors being plugged and unplugged (`udev`, not yet confirmed on hardware) and scales by whole numbers; fractional scaling is *(planned)*.
* **Drawing cost:** Only the parts a client marks as changed are copied and uploaded to the GPU, windows that are not visible cause no redraw, and the compositor sleeps until a file descriptor wakes it. `TRELLIS_PERF_LOG=1` logs counters. *(Implemented.)*
* **Window Rules & Daily-Driver Behaviors:**
  * Hot-reloadable TOML window rules (`app_id`/`title` regex → tag, float, sticky, scratchpad).
  * Auto-float & center for dialogs, modals, Polkit prompts, and Picture-in-Picture windows.
  * **Named Scratchpads** (hotkey-toggled persistent floating windows across tags, e.g., dropdown terminal or `btop2`).
  * **Terminal Window Swallowing** (GUI app launched from a terminal temporarily takes its tile until closed).
  * **Urgency / Attention Hints** on status bar tags without stealing focus.
* **Input & Touchpad Gestures:** Declarative TOML `libinput`/`xkbcommon` config (repeat rate, tap-to-click, natural scroll; all live-reloadable). Keyboard layouts and **3-finger swipe gestures** are *(planned)*.
* **Headless Virtual Output:** Off-screen virtual output intended for `trellis-craft` to launch and `screencopy`-verify newly crafted apps without disturbing active workspaces.
* **Wayland Protocols:** Implemented: `xdg-shell` (toplevels + popups), `xdg-decoration-unstable-v1`, `wlr-layer-shell-v1` (the bar, plus anchored/centered placement and exclusive keyboard focus for other layer surfaces such as the `Super+R` bemenu menu), `ext-session-lock-v1`, `zwp_linux_dmabuf_v1` v4, `wp_viewporter`, `wl_data_device`, `xwayland-shell-v1`, `ext-idle-notify-v1`, `zwp_idle_inhibit_manager_v1` (app inhibitors on shown windows hold off the idle lock and idle screen-off, see `crates/trellis-comp/src/stay_awake.rs`), and, for trusted tools on the private capture socket only, `ext-image-copy-capture-v1` + `ext-image-capture-source-v1` (output and toplevel sources) + `ext-foreign-toplevel-list-v1` (see `crates/trellis-comp/src/capture.rs`). *(Planned)*: `wlr-output-management-v1`, `wlr-gamma-control-unstable-v1`, `ext-data-control-v1`, `wlr-foreign-toplevel-management-v1`, `virtual-keyboard-v1` / `virtual-pointer-v1`.
* **Privacy Gate, Last-Resort UI & Hardcoded Escape Hatches:**
  * Compositor-owned `privacy_mode` toggled **only** by hardcoded keybind (or automatically on `ext-session-lock-v1`), not writable via AI IPC.
  * Compositor-rendered border drawn in the final scanout pass. Per-client protocol gating for capture/clipboard/toplevel/virtual-input exists as a tested policy (`PrivacyGate::allows_protocol`). Screen capture and the window list use it *(implemented)*; clipboard control and virtual input are not exposed yet and must be wired in as they land.
  * Minimal in-compositor **`smithay-egui` emergency overlay** as a last-resort unlock/rollback prompt if `trellis-safe-shell` cannot spawn *(planned)*.
  * Hardcoded hotkeys that no setting can change: AI chat panel, Privacy Blackout, lock, reload, logout and safe mode. The chords for voice (`Super+Shift+Space`) and "Modify / Graft Focused App" (`Super+Shift+G`) are reserved and do nothing yet *(planned)*.

---

### 3.2 Reactive State Graph & Capability Broker (`trellis-supervisor`)
A single typed pub/sub daemon mediating between GNU/Linux, local UI, Living Apps, and AI/MCP clients. *(Implemented today: the window manager's state, settings, privacy, audio, power, the AI label and health events. `ui.a11y.*`, `net.*`, `mcp.*`, `pipe.*` and most of `sys.*` are planned.)*
* **Typed State Streams:**
  * `wm.*` — outputs, tags, layouts, urgency flags, focused window (`app_id`, `title`, geometry), scratchpads
  * `ui.a11y.*` — **AT-SPI & AccessKit semantic widget trees** for focused/visible apps (allowing structured UI reading across GTK, Qt, Electron, Firefox, and `egui` without relying solely on screenshots; gated by Privacy Blackout)
  * `sys.*` — per-core CPU, memory, GPU temps/load, disk I/O, network throughput, per-app `systemd --user` cgroup CPU/RAM
  * `audio.*` — PipeWire sinks, sources, per-app streams, volumes, mutes, live peak meters (`pipewire-rs`)
  * `power.*` — UPower battery/AC, `power-profiles-daemon`, `logind` lid/sleep, brightness, night-light gamma
  * `net.*` — NetworkManager Wi-Fi/ethernet, BlueZ Bluetooth
  * `ai.*` — active provider/model (Cloud vs. Local Ollama), Workshop/mic state, token usage & rate-limit headroom
  * `mcp.<server>.*` — live resources/feeds from configured MCP servers and per-app MCP endpoints
  * `pipe.*` — typed inter-app data streams allowing Living Apps to pass structured data cleanly
  * `health.*` — structured JSON ring buffer of config schema errors, Rhai panics/timeouts, craft check failures, Wayland errors, and crash dumps

---

### 3.3 Immediate-Mode Shell & Live Mutability (`trellis-shell` + `trellis-rhai-host`)
Built on **`egui` + `wgpu` + `smithay-client-toolkit`** with **event-driven repainting** (rendering only on input, active animations, or State Graph deltas to keep idle power draw low on laptops).

**Bar event loop (implemented).** The `--layer-shell` bar sleeps in one `poll` (`crates/trellis-shell/src/bar_loop.rs`) until the compositor, the supervisor, the tray, a notification, a watched file (stay-awake status, screen brightness) or the clock's next change wakes it; an idle bar wakes once a minute for its clock, or every 20 s while its colors follow the daylight.

**System tray (implemented).** `trellis-shell --layer-shell` runs a `StatusNotifierItem` tray (`crates/trellis-shell/src/tray/`): one `zbus` thread serves `org.kde.StatusNotifierWatcher` when no other process owns it, registers as a host either way, keeps item properties and decoded icons in a shared model, and carries out clicks and `com.canonical.dbusmenu` calls; the bar's Wayland thread draws the icons (`tray` module, left of the clock) and shows menus in a full-output `overlay` layer surface with exclusive keyboard. *(Planned: SVG icons, the `org.freedesktop` watcher flavour.)*

**Notifications and on-screen display (implemented).** `trellis-shell --layer-shell` serves `org.freedesktop.Notifications` (`crates/trellis-shell/src/notify/`) from its own `zbus` thread when the name is free. A mutex-guarded `Center` holds open notifications, timers, history and do-not-disturb; the bar draws the cards in a `trellis-notifications` layer surface with an input region per card, which `trellis-comp` honours when hit-testing layer surfaces. `PrivacyState::session_locked` (protocol 0.1.2) tells the shell about a lock even when it causes no blackout, so popups are held; during Privacy Blackout the compositor refuses captures, so cards stay visible only to the user. `osd.rs` shows volume (from `AudioState`) and brightness (from `/sys/class/backlight`) changes in a `trellis-osd` surface that takes no input.

| Tier | Mechanism | Target Reload Speed | Safety Mechanism |
| :--- | :--- | :--- | :--- |
| **1. Declarative Config** | **TOML** (`serde` + `schemars`) for themes, bar, window rules, input, autostart, idle timers and the AI ([all settings](./CONFIGURATION.md)). Keybinds are fixed for now | Near-instant (`< 10 ms`) | Validated against JSON schema in memory before applying; structured validation errors returned on failure. |
| **2. Sandboxed Dynamic UI** | Embedded **Rhai** scripts (`trellis-rhai-host`) bound to `egui` + `egui_plot` + State Graph (`sys.*`, `audio.*`, `mcp.*`) | Rapid (`< 50 ms`) | Per-frame Rhai op-count cap (~2ms target budget) + panic isolation; failing widgets fall back to an inline error badge + trace in `health.*`. |
| **3. Compiled Native Rust** | Promoted standalone Rust + `egui` Living Apps (or shell updates) compiled via `cargo build --release` | Seconds (async) | Background build → headless screenshot + AccessKit/mechanics check → **15s watchdog** + Bubblewrap/Landlock sandbox per `app.toml`. |

---

### 3.4 Workshop Voice Mode, AI Brain & Local Memory (`trellis-ai` + `trellis-voice`) *(part implemented)*
* **Implemented first slice (`crates/trellis-ai`):** `trellis-ai ask` asks an AI with the desktop attached through `trellis-desktop-mcp`, an MCP server on stdio exposing `desktop_state` (windows, focus, outputs from the supervisor) and `screenshot` (a window or the screen through the compositor's trusted capture socket, scaled to 1568 px). Output is a provider-neutral `BrainEvent` stream (naming the provider that answered), which callers read as JSON lines from `trellis-ai ask --events` (below). Nothing runs during Privacy Blackout, which is checked before every provider attempt and every second while one runs: blackout, the lock's blackout, or a supervisor that gives no usable answer ends the provider's process group (`trellis_ai::watch`). A CLI that no longer has the remembered conversation is asked once more without it.
* **Acting on the desktop (implemented):** with the user's `[ai.actions]` permission, `trellis-desktop-mcp` also offers `focus_window`, `move_window` (tag, float/tile, tiling position), `switch_tag`, `arrange` (master width/count), `list_apps`, `launch_app`, `set_volume`, `set_brightness` and `close_window`. There is no tool for typing, clicking or reading files, and none that runs a command: `run_in_terminal` only proposes one (below).
  * **Path:** the desktop server sends a typed `DesktopAction` (`trellis_proto::ai_actions`) to the supervisor as the dedicated role `AiActions` (peer executable checked like the other verified roles). The supervisor checks role, rate, blackout, group and bounds, passes it to the compositor on the connection the compositor already keeps open (`ServeActions`/`Action`/`AnswerAction`, protocol 0.1.2), and returns the compositor's real result. The compositor checks lock, blackout and group again as it acts. An older compositor or supervisor means "unsupported"; reading keeps working.
  * **No confirmation per action:** actions in an allowed group run without asking the user each time; the confirming tiers of §3.8 are *(planned)*. What bounds them instead: `[ai.actions] allow` lists groups (`focus`, `move`, `tags`, `arrange`, `launch`, `volume`, `brightness`, `conjure`, `close`, `terminal`); all but `close` and `terminal` by default, `[]` for read-only. The same list decides which tools are offered, Claude's `--allowedTools` and the system prompt. Gemini gets no desktop tools whatever the list says.
  * **Proposing a command (`run_in_terminal`, group `terminal`, off by default):** the AI suggests one command line and a person decides about it in the chat panel (`trellis_proto::confirm` and `terminal_command`, protocol 0.1.3). The mechanism is general (kind, exact content, origin, expiry), so that other kinds can use the same card; the other one built is a step of a workshop chat (§3.4a), which differs in that the asker waits and is told yes or no.
    * *Path:* the panel opens a connection of its own to the supervisor for each question and names it with a random 128-bit token, which reaches `trellis-desktop-mcp` through `trellis-ai`: always in the environment, never on a command line, and not in that of the provider's own program. (Claude Code starts the desktop server itself, so for the length of the run the token is in its MCP configuration, a 0600 file in `$XDG_RUNTIME_DIR/trellis`.) The supervisor (`trellis_supervisor::confirm`) shows a proposal only on the connection with that token, so `trellis-ai ask` outside the panel cannot propose, and holds at most one: exact text, folder, random id, 60 s. The panel sends back what it showed; the supervisor compares it, uses it up, checks lock, blackout and group again and hands it to the compositor, which checks lock, blackout, group and text once more. It is not a `DesktopAction`, so neither an action nor an undo can carry a command. Nothing in the reply text can become one.
    * *Text:* one line of printable ASCII, at most 200 characters, always shown in full in a font that tells all characters apart; otherwise there is no Run button.
    * *Decision:* a click on Run or Ctrl+Enter approves, a click on Cancel or Escape cancels. Plain Enter, the key that sends messages, never approves. Nothing counts in the first second the command is on screen, nor until the panel has had the keyboard for a second (a menu that may have covered the command had it until then), so a click on Run in a panel without the keyboard only gives it the keyboard; Ctrl+Enter also needs an empty message box and a second in which no other key was used. There is no "always allow". While a command waits, and for a second after it is gone, Ctrl+Enter is for the command alone and never answers anything else in the panel as well: a memory offer ends when a command appears, none is made while one waits, and it does not come back (the entry stays on the review list). A command that appears while such an offer stands takes clicks only, and says so, because the user was just told to press Ctrl+Enter for something else. A held key does not repeat the chord. The time limit goes on while the computer sleeps (`trellis_proto::clock`); the panel and the supervisor both check it before a decision counts. After a command nobody decided about in time, none is offered for the same question any more, so a press meant for it cannot find another. A question gets no new proposals once its reply has ended; one that is waiting then stays until it is decided or expires. The card quotes the question it belongs to, and only an offer from the newest question gets one; offers from elsewhere (background jobs, *(planned)*) need a list of their own. While it waits, the text of that reply is hidden and not read aloud, and the card holds only Trellis's words, the question and the command, so the model cannot explain it away; earlier replies stay readable. A new question, Stop, closing the panel, lock, blackout or a lost connection withdraws it (a panel closed while a reply is running cannot be offered commands for that reply any more).
    * *Nothing in front, nothing new beside it:* while a card is shown the panel is on the `overlay` layer, and the compositor puts it above every other surface there, whenever that was made, for drawing and for the pointer alike. Only a menu or launcher that takes the keyboard exclusively (the power menu, too) is above it, and then the panel gets no keys. The supervisor refuses every action and undo of any AI while a proposal waits, and refuses a proposal once the AI was let change a widget in answer to the same question. **What remains:** a widget made for an earlier question is still on screen beside the panel, and its script can change what it shows; so are applications and web pages; and the user has read and heard what the AI said before the card. A program that calls its layer surface `trellis-chat` gets the panel's place.
    * *Running:* a new terminal (`foot`, `kitty` or `alacritty`, in a `shpool` session as usual) in the user's home folder, which is shown with the command; it runs the command in the user's shell and stays open. Never typed into an open terminal, and never run again by a reload. The AI is not told the decision or the output, but **it can find out**: `desktop_state` shows the new window and its title, and `screenshot` what is in it, like anything else on the desktop.
    * *Text matching for Trellis's own AI (**not a boundary**):* nothing stops an approved command from using `trellis-ai`, its memory or the user's settings. As a convenience against plain mistakes, a proposal whose text names `trellis-ai`, `trellis-conjure`, `trellis-workshop`, `trellis-mcp`, `trellis-desktop-mcp`, `~/.config/trellis` or `~/.local/state/trellis` is not shown. A variable, a pattern or a script gets around that, and an approved command runs unsandboxed with all the user's rights: it can write AI memory and read notes. What it writes through `trellis-ai memory` or `trellis-ai ask` is not taken for the user's own words, though: it waits on the review list and reaches no model until it is accepted (*Memory* below). Editing `memory.toml` or faking a terminal gets around that as well. This is accepted: there is no sandbox.
    * *Warnings:* administrator commands (`sudo` and the like), text fed to a shell or another interpreter, programs that delete (`rm`), write to disks (`dd`, `mkfs`) or overwrite files (`tee`, `curl -o`, `mv`), and redirects that overwrite are pointed out. Every card says that it does not tell whether the command is safe, so that a missing warning does not read as a good sign. This is a simple look at the text that only informs: it is **not a security boundary**, is easily avoided on purpose, and knows nothing of other ways to do damage. Reading the command is the check.
    * *Log:* `approvals.jsonl` has the text of approved commands (0600, JSON-escaped); `proposals.jsonl` records that others were proposed, cancelled, refused or expired, never their text.
    * *Limit:* the panel is recognised by its program (`SO_PEERCRED` and `/proc`), like every role: another unsandboxed program of the same user could pass for it, read the token from the environment of these programs, and take the question over. Such a program can already run commands itself.
  * **Unreadable config:** while `trellis.toml` is invalid (at startup or after an edit) nothing is allowed, since the file may ask for less than the last valid list; the other settings stay as they were.
  * **Rate limits:** about 20 requests per 10 s, and 3 launches per 30 s, counted in the supervisor before anything else about a request is looked at, undo and refused ones included (`trellis_supervisor::action_limits`). The local provider carries out at most 8 tool calls per reply; Claude stops after 40 turns.
  * **Keyboard:** a window of an application the AI started (recognized by its `app-trellisai-*` scope, or by its id for a minute after the launch) does not take the focus from another application's window. While the chat panel has the keyboard it keeps it, and the new window gets it when the panel closes or gives it up.
  * **Closing** (off by default) is a polite request, and only to a window on a tag being shown, so the user sees what is asked to close.
  * **Volume** never changes mute: a muted output stays muted, and the reply says so.
  * **Launching** is by desktop-file id only (`trellis_proto::desktop_apps`), without a shell, in an `app-trellisai-*` user scope.
  * **Audit and undo:** the supervisor appends actions to `$XDG_STATE_HOME/trellis/audit/actions.jsonl` and refusals to `refused.jsonl` beside it (each two files of at most 256 KiB, so refusals cannot push out history; nothing during blackout; a run of rate-limited calls once). No text the model chose is kept: windows are ids, unknown application and output names become `(unknown)`, refusals are codes. `trellis-ai log` shows both. `trellis-ai undo` puts back the last move, focus, tag, layout or volume change; the undo steps live in memory and end with the compositor's connection.
* **Providers and fallback (implemented):** three providers behind one `Provider` trait, tried in the `[ai] providers` order of the Trellis config (default `claude`, `gemini`, `local`; `--provider NAME` overrides for one ask):
  * **claude**: Claude Code headless (`--print`, `stream-json`) with only the desktop server (`--strict-mcp-config`) and only the permitted desktop tools: Claude Code's built-in file, web and shell tools are off, and user settings, hooks and plugins are not loaded, so nothing on screen can talk it into leaking a file. Its own memory, `CLAUDE.md` files and the server-side advisor are turned off through the environment (`trellis_proto::claude_cli`).
    * **Checked on every run:** the tools the run really has are compared with that list (`ToolCheck`): those Claude Code lists at the start, every call, and, from the request outline in its transcript (undocumented, so skipped when missing), those that run on Anthropic's servers. A tool a Claude Code update added is denied by name and the question asked once more; if that does not help, or the tool was used, the run stops and the user is told its name. `[ai.claude] accept_tools` accepts one. The Workshop's worker is checked the same way (`[worker] accept_tools`).
  * **gemini**: the Antigravity CLI `agy` headless (prompt on stdin via `--input-format stream-json`), as a **plain chat that cannot see or control the desktop**: its web search cannot be turned off, and a search query could carry what it saw to a stranger. It runs in its own workspace folder without MCP servers, with per-run `--settings` permissions that allow nothing and deny commands, writes and the user's own MCP servers, in `plan` mode. Gemini is told this, and the chat panel, the bar ("AI Gemini (chat only)") and `trellis-ai` tell the user. With `gemini` before `local`, a question about the desktop asked while Claude is unavailable goes to Gemini, which can only say that it can't see it; `["claude", "local", "gemini"]` suits those questions better where the local model runs.
  * **local**: an OpenAI-compatible server (llama.cpp's `llama-server`, default `http://127.0.0.1:8080`, started by the user). Trellis runs the agent loop itself: it spawns `trellis-desktop-mcp`, offers its tools as functions, runs each tool call and posts the result back, up to `max_tool_rounds`; screenshots go back as images only when the server reports vision support.
  * The chain moves on only when a provider is *unavailable* (program missing, connection refused, sign-in or quota failure) *before it has said anything*; once a reply has started, its outcome stands. Each provider keeps its own conversation under `$XDG_STATE_HOME/trellis/ai/` (Claude's `session`, `gemini-chat-session`, a bounded `local-conversation.json`); `trellis-ai new` forgets them all.
* **Event stream (implemented):** `trellis-ai ask --events` prints one JSON object per line and nothing else, e.g. `{"v":1,"event":"delta","text":"Hel"}`; the question comes from stdin when none is given. The contract is `trellis_proto::ai_events` (version 1): `started`, `delta` (part of a paragraph), `text` (the finished paragraph, replacing its deltas), `tool` (with a short label), `new_conversation` (the provider no longer has the last conversation, so this is a new one), `skipped`, and one last `done` or `error` (`blackout`, `unavailable`, `failed`). Readers ignore events they don't know and refuse another version. If the reader goes away, `trellis-ai` ends its provider and itself.
* **Conjure, desktop widgets (implemented, `trellis-conjure`, `trellis-shell --widgets`, `trellis-conjure.service`):** one resident process, separate from the bar, shows every widget as its own layer surface on the `bottom` layer (`top` when floated), without keyboard focus. A widget is a Rhai script from the tool archive (`~/.local/share/trellis/tools.db`) or, once kept, a file in `~/.config/trellis/sprouts/`; the file wins. Scripts run in `trellis-rhai-host`'s sandbox (operation, size and time limits; no files, network, processes or text input) and only when what they read may have changed; the shell draws the frame and the name. The AI's tools run in a one-shot `trellis-shell --widget-tool`, which tries a script and its buttons out against the live state before storing it and returns a picture. The user conjures a widget (chat panel, or `trellis-conjure WHAT`), keeps it in their tools or closes it; `trellis-conjure list|show|keep|close|restore` manage them. Being kept and being on the screen are separate: a kept widget taken off the screen keeps its file, place and stored values and runs nothing; a timer in it still ends, because its handler leaves a time and a text (`alert_at`) that the widget process shows with `notify-send`, without a script. The drawer (`trellis-shell --drawer`, a `top` layer surface at the left edge) asks the widget process over a socket in the runtime directory for the lists and, once a second while it is open, for small pictures of the widgets on view; it never sees a script, and every change goes back to the widget process, which carries it out by the same code as the right-click menu. A widget can be used inside the drawer: the drawer shows its large picture in a frame of its own and sends back where on which picture the pointer went down and came up. The widget process looks up what was there on that picture and presses it, on the same widget that would be on the screen, so its state is shared and it never runs twice. It refuses when the script is another one than on that picture, has been on view for less than 300 ms, or no longer has that control; the drawer says when a script changed while it was open. Keys never go to a widget. `Super+Shift+W` starts `trellis-shell --toggle-widgets`, which asks the widget process over the same socket to hide the widgets on the screen or bring them back; it remembers which in a file in the runtime directory, so a reload keeps them hidden and a new login does not. While a window covers the output the widgets are on, floating ones have no surface (`[conjure] step_aside`), with a delay both ways so that short changes do not flicker. Both only remove surfaces of the widget process, change no record and stop the scripts concerned. Deleting is possible only there and can be undone for a day. The drawer takes nothing on trust from the socket: lists, texts, picture sizes and the time for an answer are bounded, pictures are clipped to their frames, and nothing that changes a widget can be activated for 300 ms after the lists have moved. The compositor keeps widgets below every other surface of their layer, so a floating one cannot cover the drawer. Not defended against: another program of the same user outside a sandbox can use the socket, and so do what the drawer can; it could change the archive and the files just as well. Conjured widgets are temporary (`[conjure] temporary_hours`, 24 after the last change, at most 8) until kept; the AI can take one off the screen but not delete, keep or float one, and only while `conjure` is in `[ai.actions] allow`; each change passes the supervisor's rate limit and audit log like any other action (`DesktopAction::Conjure`, with the widget's slug but no script or other text). Nothing is shown or run during Privacy Blackout, while locked, or without the supervisor.
* **Chat panel (implemented, `Super+Space`, `trellis-shell --chat`):** a layer surface on the right edge, drawn in software with the bar's text and theme code. It is one resident process per Wayland display: `trellis-comp` starts it at the first press and then toggles it over a datagram socket (`trellis_proto::chat_signal`), so closing it keeps the conversation and a running reply. The shown conversation lives in memory only and ends with the compositor, including at `trellis-reload`; what the provider remembers survives.
  * **Keyboard focus:** the panel gets the keyboard when it opens (layer-shell `on_demand`). Clicking a window, a focus chord or opening a window gives the keyboard to that window; the panel stays open with a dim edge and no cursor, and its draft and running reply are untouched. Clicking the panel or `Super+Space` gives it back. A launcher or menu on top (`exclusive`) goes first, and the lock screen always wins. If a panel that was told to close is still there after half a second, it loses the keyboard.
  * **Keys:** Enter sends, Shift+Enter starts a new line, Up/Down move and recall earlier messages, Ctrl+V pastes, Ctrl+C copies the newest reply, Ctrl+. stops, Ctrl+N starts a new conversation, Ctrl+Z undoes the last memory change, Ctrl+Enter approves the command that waits, or else accepts the waiting memory entry on show or (pressed twice) shares the local-only one, and never sends, Page Up/Down and Ctrl+Home/End scroll, Escape or `Super+Space` closes the focused panel.
  * **Privacy:** Privacy Blackout stops a running reply, hides the conversation and refuses new messages, and `trellis-ai` checks for itself too. Locking the session closes the panel and stops the reply. Replies are untrusted: control, escape and bidirectional-override characters are removed, a small Markdown subset is laid out as text, and links are shown but never opened.
  * **Talking instead of typing (push to talk):** hold `Ctrl+Space` in the panel, or `Super+Ctrl+Space` anywhere, speak, and let go: the words are sent, or, if the message box had text in it already, added to that until Enter sends it all. For the AI's memory they count as pasted, not typed. The "Hold to talk" button works the same way with the mouse. A short tap records nothing, and Escape takes a recording back.
    * **The microphone** is open only while the key or button is held (`pw-record`, at most 60 s) and closed before recognition begins. First the panel tells the supervisor (`VoiceState::Listening`, withdrawn when the connection ends; connections are counted), and only when that is accepted does it open the microphone: the bar then shows a red "Listening" in every style, and the panel a banner with a moving meter. Without a supervisor nothing is recorded, and the panel says why.
    * **How it ends:** only letting go sends the text. The lock, blackout, another terminal and closing the panel close the microphone and drop sound and text, also when recognition is under way. The power menu, losing the keyboard or the pointer, and the time limit keep the text in the message box until Enter. The compositor's signals are obeyed by the thread that receives them (`chat::listen::switch`), so a stuck event loop does not keep the microphone open; a clock ends it after 60 s even if no sample arrives, and after 3 s without a sign from the event loop, which alone sees the panel's own key; the kernel ends it if the panel dies. The compositor repeats a signal, blackout and lock included, that did not fit into the panel's queue.
    * **Beside a proposed command:** what is said goes into the message box and nowhere else; no word approves or refuses anything. While a command waits, or if one came up while the user talked, letting go does not send either: a question would withdraw the command. The keys to talk hold Control, so from their press until all modifiers are up and the words are worked out, and for one second more, neither Ctrl+Enter nor a click approves a command or a memory entry (`chat::hold`). Talking counts as using the keyboard, which has to be quiet for a second before Ctrl+Enter counts. Refusing always works; Escape takes back the recording first.
    * **Who may start it:** `Super+Ctrl+Space` reaches the panel over its socket, where every program of the user can write. The kernel names each sender, and only the panel's parent, the compositor, is believed in everything. Anybody else may only restrict the panel (close it, end a recording without sending it, say that Privacy Blackout or the lock is on) or toggle it, so a panel started by hand hears of them, too. Such a restriction lasts until the compositor's next message or until the user closes the panel with Escape. This does not stop a program that runs `pw-record` itself.
    * **In memory:** the sound is overwritten after use, and until the text is there the panel leaves no core dump and cannot be read by the user's other programs (`PR_SET_DUMPABLE`; the recorder and recogniser only have their core dumps turned off). It is not locked into memory, so it can reach swap or a hibernation image, and `trellis-voice-setup --check` briefly keeps a recording in `$XDG_RUNTIME_DIR`. The three programs are taken from the system's folders, not from `$PATH`.
    * A muted microphone is named, with a button to unmute it; it is never unmuted unasked. There is no wake word and no background listening.
    * **Recognition is local:** the sound stays in memory and goes to `whisper-cli` (whisper.cpp) on stdin, on the CPU only; only the text reaches an AI provider. Silence is cut away first, and the phrases Whisper invents from silence ("Thank you.", `[BLANK_AUDIO]`) are not sent. The engine is a trait (`chat::listen::engine`) and a command, so it can be replaced. `words` lists names the engine should expect, such as those of your projects.
    * **Setup:** `sudo pacman -S whisper-cpp` and `trellis-voice-setup`, which downloads the model and checks it; `trellis-voice-setup --check` tries it out.

    ```toml
    [ai.voice]
    # The defaults. listen = false turns talking off.
    listen = true
    engine_command = ["whisper-cli"]
    model = "~/.local/share/trellis/whisper/ggml-base.en-q5_1.bin"
    threads = 3
    language = "en"
    words = ["Trellis", "btop", "conjure"]
    review = false       # true: Enter sends the recognised text
    ```
  * **Spoken replies (off by default):** with `[ai.voice] enabled = true` the panel speaks each sentence as soon as the reply contains it, while the rest is still being written. The text is plain (no Markdown, code, tables or addresses) and at most 600 characters per reply. A new message, a stop, closing the panel, blackout or the lock ends it at once.
    * **Built-in voice (`trellis-speak`):** a process that keeps the `cadenzia` (Kokoro) model loaded, cuts long sentences at commas and joining words into as few pieces as the machine's speed allows, and streams them to `pw-cat`. Announcements (`--say`) are cut only at sentence ends and start late enough to be spoken without a gap. The panel starts it when it opens; it ends with the panel's process or after five idle minutes. Voice and pronunciations come from `~/.config/cadenzia/say.conf` (one argument per line: `--voice`, `--blend`, `--speed`, `--pause-scale`, `--threads`, `--model`, `--voices`) and `lexicon.tsv` (`word<TAB>IPA`, whole words in any case); changes apply from the next sentence on.
    * **One voice per session:** the first `trellis-speak` holds `$XDG_RUNTIME_DIR/trellis-speak.lock` and listens on `trellis-speak.sock`; later ones pass their requests on. `trellis-speak --say TEXT` lets scripts share that voice, so nothing talks over anything else.
    * **Own command:** with a `command` the panel runs that for each finished reply instead. An argument that is exactly `{text}` is replaced by the text; without one it goes to stdin. No shell is involved.

    ```toml
    [ai.voice]
    enabled = true
    # command = ["espeak-ng", "--stdin"]   # instead of the built-in voice
    ```
* **Provider-Agnostic LLM Layer *(planned beyond the above)*:** direct API adapters (Anthropic, Gemini, OpenAI-compatible streaming) for machines without the CLIs, and `ollama` as another local backend for offline operation and Safe Mode.
* **Voice + Text UX:**
  * **Text:** Hotkey triggers a slide-out `egui` console window so you can watch the desktop and crafted apps change live alongside the conversation.
  * **Voice — Local PipeWire Pipeline:**
    * Configurable **hotkey listen mode** OR **auto-listen mode** with a user-configurable wake word/phrase (`openWakeWord` / `rustpotter`).
    * **Workshop / Co-Build Session Mode (Goal):** Speaking the wake word (or pressing the Workshop hotkey) starts a continuous back-and-forth voice dialogue using PipeWire Acoustic Echo Cancellation (AEC), local Voice Activity Detection (VAD), and **barge-in interruption**—narrating background builds, screenshot checks, and milestones concisely until you say *"stand down"*, hit the hotkey, or toggle Privacy Mode.
    * Local **`whisper.cpp`** (`whisper-rs`) STT + optional local **`Piper` / `Kokoro`** TTS so raw mic audio stays on the machine.
* **Memory (implemented, `trellis_ai::memory`):** what the AI knows about the user across conversations is one private TOML file, `$XDG_STATE_HOME/trellis/memory/memory.toml` (`0700` folder, `0600` file, no symbolic links followed, atomic writes), that belongs to Trellis and not to a provider: Claude, Gemini and the local model are given the same entries, and `trellis-ai new` keeps it.
  * **Who may write:** no model can. There is no memory tool and replies are never parsed for it. An entry is saved only when the user's own message begins with "remember ..." (recognised by code before any provider runs, and saved word for word), through `trellis-ai memory`, or by editing the file. "Forget ..." removes only when typed in the panel; pasted or outside, it changes nothing and says how to do it. A message that was not typed never replaces the one-level undo record. "What do you remember about me?" is not handled by code: it goes to whichever provider answers, which replies from the entries it was given (so a cloud model does not know the local-only ones; `trellis-ai memory list` shows everything). Reason: the AI reads window titles and screenshots that strangers control, and published attacks plant "preferences" exactly there.
  * **Whose words:** only a message typed key by key in the chat panel counts as the user's own. `trellis-ai` believes "typed in the panel" only when the process that started it is the `trellis-shell` program beside it, so `trellis-ai ask --origin panel-typed` from a script or from a command the AI proposed counts as outside text. Text given to `trellis-ai memory add` or `edit --text` waits on the review list too, and accepting an entry (`memory approve`) or letting a local-only one travel (`edit --shared`) asks on a terminal and is refused without one; in the chat panel both are **Ctrl+Enter** on the entry the last answer showed (its whole text, marked as untrusted, with the instruction in a note of its own that holds no entry text; plain Enter never accepts). The offer is narrow (`chat::offer`): only with an empty message box, only while the note is on screen in an open panel, for two minutes, not past the next message, a proposed command, closing, lock or Privacy Blackout; a share takes two separate presses, the first rewriting the note to say that the text goes to cloud providers, and any other key or ten seconds calls it off. `trellis-ai memory accept`/`share` honour it only from the panel's own program (which proves that some `trellis-shell` process started them, not a key press; a `TRELLIS_AI_CMD` wrapper script turns Ctrl+Enter off) and only while the entry still has the text shown; an entry the panel did not just show (from `memory add`, or an earlier conversation) is accepted in a terminal. This is a hurdle and a visible trace, not a boundary: a program running as the user can fake a terminal, copy `trellis-ai` beside a program of its own named `trellis-shell`, or edit `memory.toml` itself. Pasted or recalled text, and anything from `trellis-ai ask` outside the panel, is labelled `untrusted` and waits on a review list that is never given to a model; `memory approve` in a terminal does not change that. Ctrl+Enter on it in the panel puts it in use (the user read exactly that text and chose it) without removing the label: the acceptance is recorded beside it as the fingerprint of the accepted text (`accepted`), counts only while the text is unchanged, and `memory list`/`show` mark such an entry as accepted, not typed. Typing it again (`trellis-ai memory edit N --text`) makes it the user's own. A waiting entry is shown as a note, never spoken and never given to a model. Every entry records its source, time, labels (`private`, `untrusted`; missing or unknown means both) and the labels of the conversation it was saved from, ready for the supervisor's conversation ledger (`memory::labels::Ledger`).
  * **Data, not instructions:** entries are prepended to the user's turn as quoted lines under a heading saying so, never to the system prompt; heading and footer carry a random tag made anew for every run, and the model is told that only the block with that tag is memory, so a pasted message cannot pass off a block of its own; and nothing that decides permissions reads memory.
  * **Privacy:** memory given to a cloud provider leaves the laptop. An entry marked local only (`--local-only`, or a remember message with "privately", "private", "locally", "local only", "offline" or "this machine" anywhere in it; a false alarm is shared again with `trellis-ai memory edit N --shared`) goes only to the local model, and only if `[ai.local] endpoint` is this machine (`127.0.0.0/8`, `::1` or `localhost`): a "local" model on another host is treated as a cloud provider, and `trellis-ai memory show N` says so. `[ai.memory] cloud = false` makes every entry local only, and a typed "remember ..." is then answered by Trellis and not passed on to any provider. A message that talks of remembering and has a privacy word in it but is not a command Trellis reads ("I want you to remember privately that ...") is answered with the phrasing that works and is not passed on either. The conversations Trellis keeps (`$XDG_STATE_HOME/trellis/ai`, where `local-conversation.json` can hold local-only entries) are `0700`/`0600` too. Passwords, keys and tokens that look like ones are refused (and such a message is not passed on to a provider); a secret in ordinary words cannot be detected. Nothing is read or written during Privacy Blackout or while locked, and no memory text reaches the logs.
  * **Control:** `trellis-ai memory` (`list`, `show`, `add`, `edit`, `approve`, `forget`, `forget --all`, `undo`, `path`); the chat panel shows "Remembered: ..." / "Forgot: ..." with `Ctrl+Z` to undo and `Ctrl+Enter` to accept or share; `[ai.memory]` has `enabled`, `cloud`, `max_entries`, `max_entry_chars`, `prompt_chars`. Chat history in SQLite is *(planned)*.

---

### 3.4a Workshop Chats: One Project Folder and Nothing Else (`trellis-workbench`) *(part implemented)*
`trellis-ai ask --workshop FOLDER` is a separate conversation, one per project folder. `/workshop FOLDER` typed in the chat panel switches to it and `/chat` goes back. Claude's only MCP server is then `trellis-workbench-mcp`, which decides about every call; there is no web, screen, memory or desktop tool. The project folder is reached through one directory handle with `openat2` (`RESOLVE_BENEATH`, no links, no mounts). Reading and creating files is free; overwriting and deleting need an approval card in the chat panel, the same as for a proposed command (§3.4, `trellis_proto::workshop_call`, protocol 0.1.5): the gateway asks the supervisor and waits, and carries out only what comes back approved unchanged. A workshop chat started in a terminal has no card, so those calls are refused there. Hidden files and names that usually hold secrets are kept from the AI.

With `workshop = "solidcraft"` on a server in `mcp.toml` ([example](mcp.example.toml)) the gateway also runs SolidCraft, headless and inside `trellis-sandbox`, without network or project folder. Designing, measuring and rendering is free there; the design is kept from question to question in the scratch folder. Opening a project file and exporting to one is done by the gateway, one file and one approval at a time. Threats, tool lists and limits: [`research/workshop-chats.md`](research/workshop-chats.md).

### 3.4b The Workshop: Remarks Become Background Fixes (`trellis-workshop`) *(part implemented)*
1. **Capture:** while playing, listening or modeling, the user makes a remark (`trellis-workshop note`, bound to `Super+N`). It is filed against the project the focused window belongs to.
2. **Project discovery without configuration:** the compositor publishes each window's client process id (`WindowSummary.pid`, protocol 0.1.1). The project is the git repository holding, in order: the process's executable, its working directory, the files it has open, or paths on its command line, for it and its descendants. Failing that, a remembered answer is used: naming a project once with `--project` teaches it for that application. Titles are never matched. When nothing identifies a project (for example a terminal sitting in `~`), the remark is kept as **unsorted**, neither refused nor guessed. `trellis-workshop assign <PROJECT> [IDs]` files it, and `--remember` also teaches the application; that is opt-in because shared tools like terminals serve many projects.
3. **Background work:** `trellis-workshop run` batches each project's remarks and runs Claude Code headless in its own **clone** of the project (`checkouts/<session>/` in the store), on a `workshop/<date>-<time>` branch. When it ends, Trellis fetches that branch into the user's repository, fast-forward only (`trellis_workshop::checkout`; a linked worktree would let the worker write hooks and configuration into the user's `.git`). One resumable session per project carries context across remarks. The repository's own `AGENTS.md`/`CLAUDE.md` define how to verify. New commits, not the model's claim, decide "fixed"; changes stay on the branch until the user merges them.
   * **What the worker may reach** (`trellis_workshop::cage`): its commands run in Claude Code's Bash sandbox (`bwrap`), without network, Unix sockets, the home folder, `/tmp` or `/run/user`, except the clone and the installed Rust toolchain (`[worker] read_paths` adds folders, read-only); there is no way to ask for an unsandboxed command, and without a working sandbox the run does not start. Its file tools reach only the clone. It has no web, MCP, hook or agent tools, none of the user's Claude settings, and a short environment without tokens. `workshop.toml` can narrow the tools, not widen them.
   * **What that costs:** checks that need the network, a display or a Unix socket cannot run there and are left for the user, and new dependencies cannot be downloaded.
   * **What stays open:** the file tools' limit is enforced by Claude Code, not the kernel; the model provider sees what the worker reads; and the commits themselves are untrusted until reviewed. `trellis-sandbox` was tried and does not fit: no execution from writable folders, one network switch for the whole process tree, and `bwrap` cannot start inside it.
   * **The brief** holds the user's remarks and the application's name, never a window title: a web page picks its own title.
4. **Privacy:** nothing is captured during Privacy Blackout, and a running batch is stopped (with its remarks kept queued) when blackout begins.
5. **Pictures:** a note about a window also keeps a PNG of that window, taken through the compositor's trusted capture socket with the `trellis-shot` library (best-effort, at most 2 s, at most 20 MB; refused during blackout or lock, and discarded if blackout began during the capture). **Off by default:** only the projects in `[worker] picture_projects` have pictures, because the brief then names the picture and the worker reads it, so it is **sent to the model** and whatever text the window shows reaches the worker. The list is checked again before sending. Pictures live as long as their notes, and finished notes keep them only while among their project's newest 20.
6. **Planned:** voice capture, a shell panel to review and merge, and the worker as a supervised user service.

### 3.5 Bidirectional Model Context Protocol (`trellis-mcp`)
1. **Outbound (`trellis-ai` as MCP Client):** Connects to external/local MCP servers over **`stdio`** or **Streamable HTTP / SSE**, configured in hot-reloadable **`mcp.toml`** with secrets retrieved from the OS keyring (`org.freedesktop.secrets`). *(Part implemented: `crates/trellis-mcp` speaks `stdio` to servers that each run inside `trellis-sandbox` with only their `mcp.toml` grants, negotiates MCP `2026-07-28` with a legacy `initialize` fallback, declares no client capabilities, and enforces the per-tool policy below. Streamable HTTP and keyring secrets are not built yet.)*
2. **Inbound (`trellis-supervisor` as Policy-Gated MCP Server):** Exposes the State Graph, AT-SPI/AccessKit UI trees, reversible controls, and ephemeral UI conjuring to external agents/IDEs—subject to the same 3-tier Grant Pills, Action Ledger, and Privacy Blackout gate.
3. **MCP-Backed Widgets & Local MCP Servers:** MCP resources can mount onto `mcp.<server>.*` for status bar widgets and Living Apps (with per-server `ai_only` vs `local_ui = true` Privacy policy). The AI can also scaffold and promote sandboxed local MCP servers.
4. **Permissions & Privacy:** `readOnlyHint` tools/resources default to Tier 0; mutating external MCP tools default to Tier 2 confirm (overridable per tool in `mcp.toml`). Privacy Blackout freezes AI-scoped `stdio` MCPs, closes outbound AI MCP connections, and rejects inbound desktop MCP requests.

---

### 3.6 "Craft & Graft" Engine (`trellis-craft`) & Living Application Set (`trellis-app-sdk`)
Inspired by **CraftAnything** and **Reverse-Engineer Anything (REA)**, `trellis-craft` aims to make building small bespoke utilities—or carefully reimplementing single needed features from larger open-source projects—a practical, well-verified part of everyday desktop use.

#### Two Craft Paths & The Organic Tool Lifecycle
Trellis models on-demand software with clear, natural stages (modeled in `trellis_proto::tool_lifecycle`) rather than a binary "installed vs. deleted" split:
1. **Ephemeral Sprout (`< 50 ms`):** Quick needs spawn immediately as sandboxed Rhai `egui` panels—slide-out drawers (*"status monitor slide-out please"*), scratchpads, bar pills, or windows—with unambiguous active slugs and zero launcher bloat.
2. **Cold Storage (Reference Database):** Saying *"put that in cold storage until I decide I want it again"* removes the tool from active slots, launcher entries, and voice-command names (preventing confusion if you build a completely different status monitor!), while keeping the exact runnable bundle in `~/.local/share/trellis/cold_storage/` ready to thaw verbatim later.
3. **Forgotten / Composted (Concept-Only Memory):** Saying *"forget that app"* deletes the runnable code and artifacts completely while retaining only a lightweight **Concept Card** (useful State Graph/MCP feeds, layout lessons, user preferences—never written during Privacy Blackout) so a future rebuild starts smarter without carrying dead software.
4. **Usage-Aware Graduation to Standalone Git Project:** When a tool is recalled or adapted repeatedly, Trellis can organically ask whether to promote it into a real, versioned project repository (e.g., `~/Projects/RustyWindow/` with Rust 2024 `Cargo.toml` on `trellis-app-sdk`, `README.md`, `LICENSE`, `ATTRIBUTION.md`, `app.toml`, `craft.json`, initial Git commit, and Launcher/slide-out registration).

1. **Craft a Missing Tool (From Scratch):**
   * Lightweight needs start as instant Rhai ephemeral sprouts, iterate live, rest in the Tool Archive when closed, and graduate on demand into pinned Rhai or compiled Rust + `egui` project repositories.
   * Richer standalone utilities can initialize a full `trellis-craft` Rust + `egui` project (`craft.json`) directly with automated verification rounds.
2. **Graft a Feature (From Open-Source Repos or Local Targets):**
   * Uses integrated **REA-style MCP inspection tools** (source/AST inspection for open-source Git repos & scripts; local target analysis where appropriate) to ground designs in concrete evidence rather than guesses.
   * Produces **`MECHANICS.md`** and **`mechanics.json`** separating *observed/sourced facts* from *estimates*.
   * Checks upstream licenses (SPDX), surfaces compatibility notes, and generates **`ATTRIBUTION.md`** crediting upstream projects and authors.
   * Implements only the focused feature cleanly in native Rust + `egui`, either as a lean new Living App or integrated into an existing one.

#### Automated Verification Loop (`craft.json`)
Each craft/graft round runs structured checks and reports unknowns honestly:
1. **`build`:** Compiles the crate (`cargo build --release`).
2. **`app-screenshot`:** Spawns the app in `trellis-comp`'s **headless virtual output**, captures a `screencopy` PNG, and verifies clean startup/rendering.
3. **`mechanics`:** Exercises the running app via its built-in **AccessKit / `egui_mcp` inspection bridge** alongside unit tests against `mechanics.json`, surfacing any unverified items explicitly in `craft.json`.

#### Shared Capabilities via `trellis-app-sdk`
Every crafted or grafted Rust + `egui` app built on `trellis-app-sdk` is designed to inherit five shared conventions:
1. **Live Theme & Font Sync:** Unified re-skinning across `trellis-comp` borders, `trellis-shell`, and open Living Apps from shared TOML theme tokens.
2. **Built-In Per-App MCP + AccessKit (`egui_mcp`) Bridge:** Exposes AccessKit semantic widget trees and app actions over local MCP—enabling structured AI automation, `mechanics` verification, and screen-reader accessibility simultaneously.
3. **Contextual "Modify / Graft This App" Hotkey:** Opens the AI console pre-scoped to the focused Living App's source tree, `craft.json`, `MECHANICS.md`, `ATTRIBUTION.md`, and current state.
4. **Embedded Provenance & Rollback:** Bundles `craft.json`, `ATTRIBUTION.md`, `app.toml` capability manifest, and Git revision history inside the Living Apps Manager.
5. **Structured Inter-App Piping (`pipe.*` / MCP):** Allows Living Apps to pass typed data directly to each other without ad-hoc temp files.

---

### 3.7 Privacy Blackout Mode (Compositor & Broker Enforced)
Triggered via hardcoded compositor hotkey or automatically upon screen lock (`ext-session-lock-v1`):
1. **Compositor Visual Indicator:** Renders an explicit border/glyph directly in Smithay's final scanout pass.
2. **Capability Severance:** Broker closes IPC sockets to AI/MCP-role clients *(implemented)*. AI/MCP helpers started through `trellis-supervisor::helpers` run inside `trellis-sandbox` (Landlock + seccomp) with a supervisor-assigned socket, so they cannot reach the public supervisor socket or claim a role at all *(implemented; no helpers are wired to start yet)*. Clients on the public socket are still only verified by peer executable, which same-UID processes outside the sandbox can defeat. The compositor refuses screen capture (`ext-image-copy-capture-v1`) and empties the window list (`ext-foreign-toplevel-list-v1`) during blackout and while the session is locked, and stops running capture sessions when either starts *(implemented)*. Those globals are visible only on a private `0600` capture socket, which separates users, not programs: an unsandboxed same-UID process can still connect to it. Refusal of `data-control` and `virtual-input`, AT-SPI/AccessKit revocation, and PipeWire link teardown are *(planned)* (the compositor does not expose those protocols yet).
3. **Process Freeze** *(planned)*: Supervisor places `trellis-ai`, `trellis-voice`, `trellis-craft`, and AI-scoped `stdio` MCP cgroup v2 slices into `FROZEN` state to halt CPU, network, and background polling activity.
4. **Anti-Leakage Hygiene:** Activity telemetry is dropped (not queued) during blackout; blackout durations/timestamps are omitted from AI context; no catch-up diffs replay on resume; AI clipboard reads stay masked until the **first new copy event after** exiting blackout *(a rule in `PrivacyGate`; the compositor offers no data-control or virtual-input protocol yet, so nothing uses it)*; crashes during blackout fall back strictly locally to `trellis-safe-shell`.

---

### 3.8 User-Granted "Hands" & Transactional Undo Ledger
* **Tier 0 (Auto-Allowed):** State Graph & `ui.a11y.*` reads, `readOnlyHint` MCP resources (outside Privacy Mode), and spawning/hot-reloading sandboxed Rhai ephemeral panels.
* **What ships today:** of the confirming tiers below, only the shell commands of Tier 2, one at a time and each approved by hand in the chat panel (§3.4, `run_in_terminal`, off by default). The AI's desktop actions (§3.4) run without a confirmation when their group is in the user's `[ai.actions] allow` (all but `close` and `terminal` by default), within rate limits, and are logged; everything outside that short list has no tool at all.
* **Tier 1 *(planned)* (Fast Grant — `Enter`/`Esc` or voice *"confirm"*, optional per-chat toggle; never for what the chat panel shows as a card or offers for memory (§3.4): no spoken word approves those, today or with this tier):** Reversible desktop & OS controls (TOML config/themes/bar/window rules, pinning apps, WM tags/focus/layouts, PipeWire sinks/volumes, display scale/brightness/night-light, power profiles).
* **Tier 2 *(planned)* (Explicit Confirm + `IRREVERSIBLE` Badge):** Shell commands, external file writes, Flatpak/distro package changes, kernel/boot mutations, mutating external MCP tools (unless overridden), and `virtual-keyboard`/`virtual-pointer` input injection.
* **Undo & Recovery Stack:**
  1. Automatic Git commits (`git2`) for configs, widgets, Living App sources, and `mcp.toml`.
  2. SQLite Action Ledger recording `git_before`/`git_after`, typed `InverseAction` for OS runtime state, and forensic logs/diffs for Tier-2 commands.
  3. Optional auto-detected **Btrfs / ZFS CoW snapshot hook** before granted Tier-2 actions.
  4. **15s Dead-Man's-Switch Watchdog** for display mode changes and compiled binary swaps.
  5. **Minimal Safe-Mode Recovery (`trellis-safe-shell`):** Auto-triggers on 3× shell crash loop or compositor hotkey → terminal, one-click Rollback button, and AI chat pre-loaded with crash dump + last diff (local fallback LLM if offline).

---

### 3.9 Application Management & Daily-Driver Plumbing
* **Process Isolation & Lifecycle:** Launches apps inside per-app **`systemd --user` cgroup scopes** (`app-trellis-<name>-<id>.scope`) for accurate per-app CPU/RAM telemetry, clean process-tree teardown, and OOM isolation. Opt-in tag/layout session restore on login is *(planned)*.
* **Session Autostart & Polkit Agent** *(implemented; not yet verified on hardware)*: owned by `trellis-comp --session`, the one process that outlives `trellis-reload` (the supervisor and shell are restarted by it). Once per login it plans the polkit agent (`[session] polkit_agent`, not subject to `OnlyShowIn`), XDG autostart per the Desktop Application Autostart Specification (`[session] xdg_autostart`, `autostart_skip`) and `[[autostart]]`, and starts each in its own scope via `systemd-run --user --scope --slice=app.slice --collect` (+ `systemd-cat`, so output is in the journal) once the `--drm` child writes its ready marker (`$XDG_RUNTIME_DIR/trellis/compositor-ready.json`, carrying `DISPLAY`). Reload rule: apps alive after a reload are kept; apps that were running when the old compositor exited and are gone once the new one is ready are started again; apps the user quit stay closed (except the polkit agent); 3 exits in a row within 60 s of starting give up for the login. Autostarted windows are excluded from the compositor's reload checkpoint (recognized by their `app-trellis-*.scope` cgroup) so they are never started twice. State: `$XDG_RUNTIME_DIR/trellis/autostart.json`. Code: `crates/trellis-comp/src/autostart/`.
* **Manifest Sandboxing:** Promoted native Living Apps and AI-authored local MCP servers declare permissions in `app.toml` (default: State Graph + per-app MCP socket only; no raw FS/network unless granted) and execute inside **Landlock + seccomp** via `trellis-sandbox-exec`. The launcher and policy engine are *(implemented)*; `app.toml` manifests are *(planned)*.
* **Unified Launcher & Running-App Switcher:** Fuzzy search across XDG `.desktop`, Flatpak, AppImage, pinned Rhai, and promoted native Living Apps with live cgroup stats and quick focus/move-tag/kill actions.
* **Living Apps & MCP Manager UI:** Native `egui` registry to browse crafted apps/widgets/MCPs, inspect source, `craft.json` checks, `ATTRIBUTION.md`, capability manifests, trigger Stage-2 native compile, rollback, or uninstall.
* **Thin System Package Bridge (Tier-2 Gated):** Flatpak + auto-detected distro package manager (`pacman`/`dnf`/`apt`) search/install/update/remove via AI/CLI bridge.
* **Built-In Shell Surfaces & Ergonomics:**
  * Configurable TOML/Rhai **Status Bar** + **System Tray (`StatusNotifierItem` / SNI)** + built-in **AI Status & Quota Pill** (which provider would answer *(implemented)*; Workshop/mic state and token headroom *(planned)*)
  * **Unified Live Theming** (compositor borders, `egui` shell, Living Apps, and GTK/Qt dark-mode portals)
  * **Wallpaper** *(implemented in `trellis-comp`)*: one image by day and one by night, or a gradient. Per-output images and live shaders are *(planned)*
  * **Night Light** (`wlr-gamma-control-unstable-v1`, sunset schedule + Quick Settings slider)
  * **Screenshot & Screen Recording** (region/window/output, clipboard or file, Privacy-Mode aware)
  * **Notification Daemon** *(implemented)* (`org.freedesktop.Notifications` toasts, actions, history, DND)
  * **Quick Settings Popover** (PipeWire mixer, NetworkManager Wi-Fi, BlueZ Bluetooth, brightness, night light, power profiles)
  * **Clipboard History Manager** (`ext-data-control-v1` with Privacy Mode masking)
  * **Polkit Authentication Agent** (native `egui` dialog) & **XDG Desktop Portals** (screen share, file picker)
  * **Screen Lock & Sleep/Resume:** `ext-idle-notify-v1` + `systemd-logind` delay sleep inhibitor (`Inhibit("sleep", ..., "delay")`) to lock before suspend without flashing unlocked frames on wake; `ext-session-lock-v1` + PAM/`fprintd` + fallback locker + automatic Privacy Blackout while locked; manual stay-awake (`trellis-awake`, `Super+Shift+A` / `Super+Ctrl+A`) whose `sleep` level holds a logind `block` inhibitor on `sleep:idle:handle-lid-switch`, released on a nearly empty battery (`awake_battery.rs`); displays go dark after inactivity or on `Super+Shift+B` and wake unlocked only while stay-awake is on (`screen_power.rs`); the power button opens a menu while Trellis holds the logind `handle-power-key` lock (`power_button.rs`, `wayland_headless/power_press.rs`, not yet verified on hardware) *(implemented in `trellis-comp`; dark screens and the battery release are not yet verified on hardware)*
  * **Login Manager Integration:** `/usr/share/wayland-sessions/trellis.desktop` + `systemd --user` (`trellis-session.target`) for SDDM/GDM/`greetd`, plus optional matching `trellis-greeter` (`egui` greeter for `greetd`).

---

### 3.10 Boot-Level A/B Fallback, Kernel Safety & Reboot Continuity (`trellis-boot-guard` + `trellis-rescue-tui`)
* **Bootloader-Adaptive A/B Candidate Boot:** Before kernel, module, `initramfs`, GPU/DRM driver, or cmdline edits (Tier-2 confirmed), preserves an LKG copy of kernel + `initramfs` + cmdline (paired with a Btrfs/ZFS CoW snapshot when available) and stages changes as a candidate boot via **`systemd-boot` boot-counting (`+2` + `systemd-bless-boot`)** or **GRUB one-shot `grub-reboot`**, backed by systemd hardware watchdog (`RuntimeWatchdogSec` / `RebootWatchdogSec`).
* **Boot Blessing:** Promotes the candidate boot to new LKG only after reaching `trellis-session.target`, clean compositor render, and passing post-reboot health checks.
* **Reboot Continuation Checkpoints (`pending_reboot.json`):** Saves open tag/window restore state, active AI/Workshop conversation ID & goal, and post-reboot assertions before rebooting. On next login (after normal PAM auth, with fresh Tier-2 grant boundaries), restores your workspace and resumes the conversation where you left off.
* **Failed-Boot Forensics & TTY Rescue (`trellis-rescue-tui`):** If the candidate boot falls back to LKG, `trellis-boot-guard` gathers `/sys/fs/pstore` kernel panic logs, `journalctl -b -1`, `dmesg`, and the Action Ledger diff and presents a one-click rollback. If GPU/Wayland itself fails to start, `trellis-rescue-tui` runs on VT / minimal recovery boot with Action Ledger rollback, snapshot restore, and local `llama.cpp` diagnosis.

---

## 4. Proposed Rust Workspace Layout

This is the target. Today's crates are listed in the [README](../README.md#how-it-is-built):
`trellis-client`, `trellis-sandbox`, `trellis-shot`, `trellis-speak`, `trellis-workshop` and
`trellis-test-support` have been added; `trellis-rescue-tui` and `trellis-safe-shell` are programs
inside `trellis-boot-guard` and `trellis-shell`; and `trellis-craft`, `trellis-app-sdk`,
`trellis-voice` and `trellis-greeter` do not exist yet.

```text
trellis/
├── Cargo.toml                     # Rust workspace manifest
├── crates/
│   ├── trellis-proto/             # Shared IPC, State Graph, Pipe, Action Ledger, Grant, craft.json & app.toml types
│   ├── trellis-comp/              # Rust dwl-style Smithay compositor, window rules, gestures, headless virtual output, smithay-egui fallback & Privacy Gate
│   ├── trellis-supervisor/        # Capability Broker, State Graph, AT-SPI bridge, systemd scope launcher, Git/SQLite Ledger, Watchdog, Freezer
│   ├── trellis-boot-guard/        # A/B boot manager (systemd-boot/GRUB), LKG kernel/initramfs preservation, CoW snapshots, Reboot Checkpoint & pstore forensics
│   ├── trellis-rescue-tui/        # Minimal TTY recovery console for broken boot/GPU/Wayland states (local LLM & rollback)
│   ├── trellis-mcp/               # Bidirectional MCP engine (stdio/HTTP Client, Inbound Desktop MCP Server, keyring/policy)
│   ├── trellis-craft/             # Craft & Graft engine (REA-style MCP inspector, MECHANICS/ATTRIBUTION generator, headless + AccessKit verification runner)
│   ├── trellis-shell/             # Main egui+wgpu layer-shell (Bar + AI Quota Pill, Launcher, App Manager, Notifs, Quick Settings, Tray, Polkit, Lock, Screenshot, Wallpaper, AI Console)
│   ├── trellis-rhai-host/         # Sandboxed Rhai -> egui + egui_plot + State Graph runtime & ephemeral app host
│   ├── trellis-app-sdk/           # Shared Living App SDK (live theme sync, AccessKit/egui_mcp endpoint, pipe API, Bubblewrap/Landlock manifest harness)
│   ├── trellis-safe-shell/        # Minimal recovery shell & fallback screen locker
│   ├── trellis-workbench/         # Workshop chats: MCP gateway to one project folder (confined file tools, approvals)
│   ├── trellis-ai/                # Provider-agnostic LLM client, Workshop dialogue manager, tool runner, local Markdown/SQLite memory
│   ├── trellis-voice/             # Local PipeWire wake-word + AEC/VAD/barge-in + whisper.cpp STT + Piper/Kokoro TTS daemon
│   └── trellis-greeter/           # Optional egui greetd login greeter sharing lock-screen components
├── systemd/                       # trellis-session.target, boot-bless units, user units, /usr/share/wayland-sessions/trellis.desktop
└── docs/                          # Design ethos, threat model, boot-recovery spec, IPC/MCP specs, Rhai widget, craft.json & app.toml references
```

---

## 5. Phased Implementation Roadmap

The original plan. What is done and the order agreed since are in the [roadmap](./ROADMAP.md).

Each phase is scoped to produce a working, testable milestone rather than waiting for the whole stack before delivering value.

### Phase 1 — Minimal `dwl`-Style Rust Compositor & Live TOML Bar
* Stand up `trellis-comp` (Smithay DRM/KMS + nested `winit` dev mode + headless virtual output + `smithay-egui` last-resort overlay): master-stack/monocle/floating, SSD borders, gaps, 9 per-monitor tags, dock/undock recall, focus/pointer warping, TOML window rules, auto-float dialogs/PiP, named scratchpads, window swallowing, urgency hints, `libinput` + 3-finger gestures, on-demand XWayland, and hardcoded escape hotkeys.
* Stand up `trellis-supervisor` (`systemd --user` app scopes, autostart, login manager session entry) and minimal `trellis-shell` (`egui` + `wgpu` + SCTK) with `<10ms` hot-reloaded TOML status bar + unified theme tokens.

### Phase 2 — Daily-Driver Plumbing, Privacy Blackout & Boot-Level Safety
* Wire `pipewire-rs` and `zbus` (`logind` delay sleep inhibitor, `UPower`, `power-profiles-daemon`, NetworkManager, BlueZ, AT-SPI, backlight, `wlr-gamma-control` night light, keyring).
* Build `ext-session-lock-v1` + `ext-idle-notify-v1` + PAM/`fprintd` locker + `trellis-safe-shell` fallback locker & recovery UI.
* Build **`trellis-boot-guard` + `trellis-rescue-tui`**: bootloader-adaptive A/B candidate boot (`systemd-boot` / GRUB `grub-reboot`), preserved LKG kernel/initramfs + optional Btrfs/ZFS snapshots, `pstore`/`journalctl -b -1` failed-boot forensic collector, and minimal TTY rescue console.
* Implement **Privacy Blackout Mode** end-to-end: compositor border + protocol gating + AT-SPI cutoff + PipeWire mic cutoff + cgroup v2 freezer + clipboard masking + lock-screen auto-blackout.
* Build daily-driver shell surfaces: Unified Launcher & Running Switcher, Notifications, Quick Settings, System Tray (SNI), AI Status & Quota Pill, Polkit agent, Clipboard Manager, Screenshot/Screen-Recorder, Wallpaper daemon, and XDG Desktop Portals.

### Phase 3 — Living Shell, Bidirectional MCP, Undo Ledger & Reboot Continuity
* Build `trellis-rhai-host` (`egui` + `egui_plot` + State Graph bindings with op-count limits & panic isolation).
* Build `trellis-mcp`: `mcp.toml` + keyring secrets + per-tool grant policies + outbound MCP Client (`stdio`/Streamable HTTP) + inbound policy-gated Desktop MCP Server + `mcp.<server>.*` State Graph feeds.
* Build Git Auto-Commit + SQLite Action Ledger + 3-tier Grant Pills + 15s watchdog + thin Tier-2 Flatpak/distro package bridge + **Reboot Continuation Checkpoints** (`pending_reboot.json` → post-login window/AI resume & boot blessing).
* Build `trellis-ai` (cloud + local `ollama`/`llama.cpp` fallback + local Markdown/SQLite memory) and hotkey slide-out `egui` console.
* Validate core loops: *"Show me my system stats"* → live `btop2`; MCP-backed bar widget; intentional breakage → automatic rollback & AI diagnosis; simulated failed candidate boot → LKG fallback + forensic recovery.

### Phase 4 — Workshop Voice Mode, Craft & Graft Engine & Living Application Set
* Build `trellis-voice`: local PipeWire wake-word + AEC/VAD/barge-in + `whisper.cpp` STT + Piper/Kokoro TTS wired into **Workshop Mode**, Privacy Blackout, and lock-screen auto-blackout.
* Build `trellis-app-sdk` (live theme sync, AccessKit/`egui_mcp` per-app endpoint, inter-app `pipe.*`, contextual Modify/Graft hotkey, `app.toml` Bubblewrap/Landlock sandbox) and the **Living Apps & MCP Manager UI**.
* Build `trellis-craft`: integrated REA-style inspection, `MECHANICS.md`/`mechanics.json` evidence tracking, automatic SPDX license & `ATTRIBUTION.md` generation, and automated `build` + headless compositor `app-screenshot` + AccessKit `mechanics` verification rounds with concise Workshop narration.
* Add optional `trellis-greeter` for `greetd` sharing the lock-screen UI and live theme tokens.

---

## 6. Known Hard Problems & Documentation Ethos

### Open Engineering Challenges We Expect to Navigate Honestly
* **Wayland Compositor Edge Cases:** Writing a daily-driver compositor on Smithay means dealing with fractional scaling quirks, NVIDIA/multi-GPU DRM subtleties, XWayland drag-and-drop/clipboard edge cases, and weird client behavior. Keeping the compositor `dwl`-minimal is our primary defense against scope creep.
* **Acoustic Echo Cancellation & Barge-In Quality:** Smooth, low-latency local voice turn-taking over laptop speakers varies widely by mic/DSP hardware; PipeWire's `module-echo-cancel` (WebRTC AEC) will need real-world tuning and graceful fallback to hotkey push-to-talk.
* **Prompt Injection vs. Helpful Context:** The 3-tier grants are not built yet, except that commands need a person's Run (§3.4): other allowed `[ai.actions]` groups run without asking, so text on screen that fools the model can move windows or open installed apps, bounded by the rate limits, the closed tool list and `trellis-ai undo`. Even with the grants, exposing AT-SPI trees and screenshots to an LLM requires disciplined data/instruction separation and clear confirmation UX so untrusted window content cannot trick the agent into unintended actions.
* **Bootloader & Distro Diversity:** Supporting both `systemd-boot` and GRUB (plus varied initramfs tools like `dracut`/`mkinitcpio`/`initramfs-tools` and non-CoW filesystems) means `trellis-boot-guard` must detect capabilities conservatively and never mutate `/boot` when preconditions are unclear.
* **Rhai-to-Rust Promotion Fidelity:** Translating dynamic scripts into clean, idiomatic compiled Rust will take iteration; Stage 1 pinned Rhai apps ensure the UX stays immediately useful even when Stage 2 native compilation is skipped or refined manually.

### Public Documentation Ethos
All public READMEs, RFCs, and docs for Trellis Desktop should stay **cautiously optimistic, transparent, and grounded**:
* Share the inspiring long-term vision and why each idea is worth exploring, without marketing hype or premature claims of perfection.
* Clearly label what is **working today**, what is **experimental**, and what is **aspirational (Phase N)**—especially around security boundaries, boot safety, and AI code generation.
* Document limitations, trade-offs, and upstream inspirations/attributions openly to invite thoughtful collaboration from the Linux, Rust, and Wayland communities.
