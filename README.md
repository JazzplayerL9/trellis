# Trellis Desktop

> *A minimal, resilient Rust + Wayland frame upon which a living, user-steered desktop and application set can grow.*

Trellis Desktop (`trellis`) is an exploratory GNU/Linux Wayland desktop environment written in **Rust (2024 Edition)**. It explores a simple premise: what if a lean, `dwl`-inspired tiling compositor and an immediate-mode **`egui`** shell were architected from day one for safe human + AI co-development, composable MCP tooling, compositor-enforced privacy, and layered failure recovery?

> **Status & Expectations:** Trellis runs as a **daily-driver experiment on bare metal** (`trellis-comp --session` / `--drm` on Arch Linux): master-stack tiling with per-workspace layouts and focus memory, per-surface GPU-cached `wl_shm` + zero-copy `dmabuf` compositing, `XWayland`, `xdg_popup` menus, a live `wlr-layer-shell` status bar, `Super+R` app launcher, KDE Wallet / GNOME Keyring integration for Chromium/Brave, `ext-session-lock-v1`, and in-session `trellis-reload` upgrades that preserve `shpool` terminals, Qt6 apps, and browser sessions cleanly. It is still young: X11 ↔ Wayland clipboard, live multi-monitor hotplug, interactive bar widgets, a lock-screen client, and the long-term AI/voice/Living App vision are next up. See [`STATUS.md`](./STATUS.md) for an honest, live view of what builds, what is tested, and what is next.

---

## What We're Aiming For (An Everyday Example)

> **Day 1:** *"Make me a status monitor for my system."*
> Trellis spins up a lightweight, ephemeral immediate-mode tool in seconds—no 400 MB install, no clutter in your app menu. When you close it, it rests quietly in a tiny local tool archive instead of polluting your system.
>
> **Three weeks later:** *"Hey, do you remember that status monitor you made? What if we used that as a network monitor too, and added X, Y, and Z to it?"*
>
> **Trellis:** *"Sure, no problem. By the way, it seems like we're getting more use out of this monitor—did you want to make it a permanent feature for your desktop?"*
>
> **You:** *"Sure!"*
>
> **Trellis:** *"Cool, we'll make it a project so we can keep adding to it over time if you need. Creating a repository and committing the first iteration of... what did you want to call it?"*
>
> **You:** *"You give it a name."*
>
> **Trellis:** *"Rusty Window it is!"*

*(And just as easily: **"Status monitor slide-out please"** → **"Put that in cold storage so it doesn't confuse a new one"** moves the runnable app to a reference database and frees the name; **"Forget that app"** removes the app completely while keeping a tiny distilled concept card of what worked for a future rebuild.)*

*(That organic lifecycle—**ephemeral sprout → slide-out / cold storage / composted concept → adapt on demand → graduate into a real standalone Rust + `egui` Git repository**—is our north star for Phases 3–4, already modeled as a versioned contract in `trellis-proto::tool_lifecycle`.)*

---

## Core Ideas Being Explored

1. **Software Is Just a Tool (On-Demand Tooling):** Most everyday computing tasks don't need a permanent 400 MB application suite. Trellis treats software as lightweight, on-demand tooling: spin up a bespoke tool for today's task, adapt it to a new role tomorrow, discard/prune it cleanly when done, and solidify only the tools that genuinely earn a permanent home.
2. **Boring Compositor, Malleable Shell:** Keep the Wayland compositor (`trellis-comp`, Smithay) small and `dwl`-minimal so UI experiments in the shell (`trellis-shell`, `egui` + `wgpu`) cannot bring down your open windows.
3. **Process-Boundary Privacy Blackout:** Isolate AI, voice, craft, and local MCP services behind a single broker (`trellis-supervisor`). Toggling Privacy Blackout via a hardcoded compositor chord severs AI/MCP IPC connections today. AI/MCP helpers run in a Landlock + seccomp sandbox (`trellis-sandbox`) with no path to the desktop's sockets, config, or dotfiles, and get a supervisor-assigned connection instead of claiming a role. Severing Wayland/AT-SPI/PipeWire handles and freezing AI cgroups is planned.
4. **Rule #2 — If There Is a Way to Break It, Someone Will:** Harsh Clippy lints (`pedantic`, `nursery`, no `unwrap`/`expect`/`panic`/unchecked indexing in production paths), adversarial unit & integration tests, `cargo mutants`, Miri UB checks, schema-validated hot-reload, Git/SQLite rollback ledgers, and planned boot-level A/B fallbacks.
5. **Living Desktop & Application Set (Phases 3–4):** Start with instant TOML hot-reload and sandboxed Rhai `egui` widgets/ephemeral tools, promote keepers into manifest-sandboxed native Rust + `egui` apps sharing live themes and AccessKit/MCP introspection, and explore evidence-driven "Craft & Graft" tooling with explicit SPDX attribution.

---

## Live Compositor Screenshots

*Captured from isolated `trellis-comp` Wayland sessions compositing real `foot` terminals and the real `Super+R` bemenu launcher using the default Forest palette.*

### Master-Stack Tiling (`[]=`) with Live `foot` Terminals
![Trellis Desktop Master-Stack Tiling](./docs/screenshots/trellis-desktop-tiling.png)

### Look and Motion
![Floating window with rounded corners, a soft shadow and a gradient border](./docs/screenshots/trellis-look-floating.png)

Windows have rounded corners and a thin gradient border on the focused one, floating windows and menus a soft shadow, and short animations show where windows go. All of it is set in `trellis.toml` and applies when you save (these are the defaults):

```toml
[theme]
corner_radius_px = 10        # 0..=48; 0 = square
border_gradient = true       # false = plain border_focused
# border_focused_end = "#c0d8bd"   # where the gradient ends; default: a lighter tint
shadow = true                # floating windows and menus
shadow_size_px = 28          # 0..=96
shadow_color = "#00000080"
# wallpaper = "~/Pictures/forest.jpg"   # PNG or JPEG, scaled to cover; default: a quiet gradient
# wallpaper_night = "~/Pictures/forest_night.jpg"   # from sunset to sunrise
# accent_night = "#f0b067"              # accent and focused border from sunset to sunrise
# border_focused_night = "#f5a855"
animations = true
animation_ms = 160           # 0..=500

# [theme.daylight]            # default: the sun at your time zone's city
# latitude = 40.01            # your own place, north and east positive ...
# longitude = -105.27
# day_starts = "07:30"        # ... or fixed local times instead of the sun
# night_starts = "18:00"

[tiling]
inner_gap_px = 8
outer_gap_px = 10
```

**Day and night.** Sunrise and sunset are computed on this machine: no network, no location service. The place is the city of your time zone in the system's time zone tables; a big zone can be an hour off, so set `latitude` and `longitude` if that matters. Without either (time zone `UTC`), the day is 07:00 to 19:00. The two pictures fade into each other in the minute after sunrise or sunset, and the colors of the borders, bar, chat panel and lock screen switch halfway through; after a resume or on a dark or locked screen the picture changes at once. Two crops of the same scene (equal width or height) are lined up with each other.

Nothing moves unless something changed: once the last animation ends, no more frames are drawn. A window that fills the whole output is drawn plain. (Before: [`trellis-look-before.png`](./docs/screenshots/trellis-look-before.png), after: [`trellis-phase1-tiling.png`](./docs/screenshots/trellis-phase1-tiling.png).)

### Conjure: Desktop Widgets
![Three conjured widgets](./docs/screenshots/trellis-widgets.png)

Press `Super+Space` and say *"conjure me a widget with the battery and a countdown to 5 PM"*, or run `trellis-conjure a battery widget with a countdown to 5 PM`. The AI writes a small sandboxed script, looks at the result and puts it on your desktop. Drag it where you want it, ask for changes, and right-click it to keep it, float it above windows, dismiss it or forget it.

A widget is temporary until you keep it. Kept ones are plain files in `~/.config/trellis/sprouts/` that you can edit; changes show up when you save. `trellis-conjure list`, `show`, `keep`, `remove` and `restore` work without the AI. Three examples are in [`crates/trellis-rhai-host/examples/widgets`](./crates/trellis-rhai-host/examples/widgets).

```toml
[conjure]
enabled = true          # false hides every widget
temporary_hours = 24    # how long one you did not keep stays after its last change
```

Scripts cannot read files, use the network, start programs or ask for text, and nothing is shown while the session is locked or in Privacy Blackout. To stop the AI from making widgets, leave `"conjure"` out of `allow` under `[ai.actions]`.

### Application Launcher (`Super+R`)
![Trellis Desktop bemenu Launcher](./docs/screenshots/trellis-launcher-bemenu.png)

`Super+R` opens **bemenu** fed by **`j4-dmenu-desktop`** (your installed `.desktop` apps, most used first), styled from `[bar]` (font, line height) and `[theme]` (colors) so it matches the bar. It appears as a `wlr-layer-shell` overlay that takes the keyboard and hands it back to your window when it closes. Configure it in `~/.config/trellis/trellis.toml`:

```toml
[launcher]
lines = 12              # rows in the list (1..=50)
position = "center"     # "center", "top" or "bottom"
# command = ["fuzzel"]  # run any other launcher instead (argv, no shell)
```

Terminal programs (`Terminal=true`, such as `btop`) picked in the launcher run in a `shpool` session of their own when `shpool` is installed, so they survive `trellis-reload` just like `Super+Enter` terminals. If a reload would end a program in any other terminal, `trellis-reload` refuses and names it (`--force` reloads anyway); so does `Super+Ctrl+R`, unless pressed again within 10 seconds.

Without `bemenu` or `j4-dmenu-desktop` on `PATH`, `Super+R` falls back to the older terminal launcher (`foot` running `trellis-shell --launcher`).

### Startup Programs and the Polkit Agent

At login, `trellis-comp --session` (the process that outlives `trellis-reload`) starts, once the compositor is ready:

1. the **polkit authentication agent** (password prompts for NetworkManager, ProtonVPN, `pkexec`, ...): `/usr/lib/polkit-kde-authentication-agent-1` by default, falling back to polkit-gnome, lxqt-policykit or mate-polkit if it is missing;
2. **XDG autostart** entries from `~/.config/autostart/` and `/etc/xdg/autostart/` (a file in your directory overrides the system file with the same name; `Hidden=true`, `X-GNOME-Autostart-enabled=false`, `OnlyShowIn` not listing `Trellis` or `NotShowIn` listing it, and a missing `TryExec` or program all skip an entry);
3. your `[[autostart]]` entries.

```toml
[session]
xdg_autostart = true                      # false: only the polkit agent and [[autostart]]
autostart_skip = ["pam_kwallet_init"]     # desktop-file ids never started (default shown)
polkit_agent = "/usr/lib/polkit-kde-authentication-agent-1"   # "" disables it
keep_terminals_on_logout = false          # true: terminals survive logout and reopen at login
                                          # (needs shpool and `loginctl enable-linger`)

[[autostart]]
name = "notes"
command = "foot"
args = ["-e", "nvim"]
```

Each app runs in its own `systemd --user` scope (`app-trellis-<id>-<random>.scope` in `app.slice`) with the session environment (`XDG_CURRENT_DESKTOP=Trellis`, `WAYLAND_DISPLAY`, `DISPLAY`). After `trellis-reload`, apps that are still running (Qt6 apps reconnect) are left alone, and apps that died with the old compositor are started again, once; an app you quit stays closed until the next login (the polkit agent is always brought back at the next reload), and an app that keeps exiting within a minute of starting is given up on after 3 tries.

```sh
trellis-session autostart --dry-run          # what would start at login, and why the rest is skipped
journalctl --user -u 'app-trellis-*'         # the apps' output and start/stop messages
systemctl --user list-units 'app-trellis-*'  # what is running now
```

### Status Bar Icons
![Trellis status bar icons](./docs/screenshots/trellis-bar-icons.png)

Right to left, left of the clock and tray: the battery and power profile (click cycles saver, balanced, performance), the volume (click mutes, scroll changes it), the tools drawer, the AI that would answer, and a cup while something keeps the machine awake. The icons are drawn by Trellis itself, so no icon font or theme is needed. Rest the pointer on one for the full words.

```toml
[bar]
style = "icons"   # the default; "text" for words only, "icons_and_text" for both
```

### System Tray (`StatusNotifierItem`)

The bar shows tray icons just left of the clock: Insync, KeePassXC, Proton VPN, Discord, Steam and any other app that speaks `StatusNotifierItem` / `AppIndicator` over the session bus. Left click activates the app, middle click is its secondary action, scrolling is passed on, and right click opens the app's menu (labels, separators, checkboxes, radio items, submenus, disabled rows) as a popup that `Escape` or a click elsewhere closes. If no other program provides `org.kde.StatusNotifierWatcher`, the bar provides it. NetworkManager's applet needs its indicator mode to show up:

```sh
nm-applet --indicator
```

Icons come from the app's pixmaps or PNG files in your icon theme, `hicolor` and the app's own icon path; an icon that exists only as SVG is drawn as the app's initial for now. Remove `"tray"` from `[bar] modules` to turn the tray off (the bar then leaves the watcher name to another bar).

### Notifications, Volume and Brightness Display

The bar is also the notification daemon (`org.freedesktop.Notifications`): what `notify-send`, Discord and other apps send appears as cards under the bar, newest on top. Click a card for its default action, use its buttons for the others, and dismiss it with the X or a right click. Resting the pointer on the cards stops their timers; critical notifications stay until dismissed. While the session is locked nothing is shown, and what arrives appears after you unlock.

The bell in the bar counts unread notifications. Left click shows the last ones (up to 50 are kept, in memory only); middle click dismisses everything at once; right click turns do-not-disturb on or off, which lets only critical notifications through.

```toml
[notifications]
enabled = true           # false leaves the bus name to mako, dunst, ...
timeout_secs = 6         # for notifications that do not set their own
position = "top_right"   # top_left, bottom_right, bottom_left
max_visible = 5
```

Text is shown plain (markup is removed, links are not opened), and icons must be PNG or raw pixels. Changing the volume, muting, or changing the screen brightness shows a small overlay in the middle of the screen for about a second.

### Compositor-Enforced Privacy Blackout Mode (`Super+Shift+P`)
![Trellis Desktop Privacy Blackout Mode](./docs/screenshots/trellis-privacy-blackout.png)

---

## Current Project Status

| Area | Phase | Status |
| :--- | :--- | :--- |
| `trellis-proto` (TOML config, JSON Schema, State Graph, IPC, private runtime dirs) | 1 | Working, tested |
| `trellis-supervisor` (config hot-reload, State Graph broker, Privacy gate, logind/UPower/PipeWire bridges) | 1–2 | Working, verified on hardware |
| `trellis-comp` (`dwl` tiling, per-workspace layouts/focus, rules, scratchpads, popups, `XWayland`, `ext-session-lock-v1`, bare-metal `--drm`, `ShmTextureCache` + zero-copy `dmabuf`) | 1–2 | Daily-driver on bare metal |
| `trellis-comp --session` live reloads (socket handover, `shpool` terminals, Qt6 reconnect, graceful browser close & relaunch) | 2 | Working, verified on hardware |
| Session autostart (XDG autostart, `[[autostart]]`, polkit agent in `systemd --user` scopes; restarted after `trellis-reload` only if the reload killed them; `trellis-session autostart --dry-run`) | 2 | Tested with a fake spawner; not yet verified on hardware |
| `trellis-shell` (`wlr-layer-shell` bar, `Super+R` terminal launcher fallback, `--exec-app` Chromium/Brave `kwallet6`/`gnome-libsecret` detection) | 1–2 | Working, verified on hardware |
| `Super+R` themed bemenu launcher (`j4-dmenu-desktop` + `bemenu`, `[launcher]` config; general `wlr-layer-shell` placement and exclusive keyboard focus) | 2 | Headless E2E-tested; not yet verified on hardware |
| `Super+N` quick-note popup (`trellis-shell --note` → `trellis-workshop note`, refused during Privacy Blackout) | 4 | Headless E2E-tested; not yet verified on hardware; needs `trellis-workshop` |
| Conjure: desktop widgets (`Super+Space` "conjure me a clock", or `trellis-conjure a clock`; sandboxed Rhai scripts, also dropped into `~/.config/trellis/sprouts/`; drag, float, keep, dismiss; hidden during Privacy Blackout) | 3 | Headless E2E-tested; new |
| Desktop notifications (`org.freedesktop.Notifications`: popups, actions, history, do-not-disturb, held while locked) and the volume/brightness overlay | 2 | Tested on a private `dbus-daemon` and a headless compositor; not yet verified on hardware; no sounds or SVG icons |
| Look and motion: rounded corners, gradient borders, shadows, generated backdrop or wallpaper, window and tag animations (`[theme]`) | 2 | Tested on the CPU compositor and software GLES, pixel-compared; not yet verified on hardware |
| `Super+Space` AI chat panel (`trellis-shell --chat` → `trellis-ai ask --events`; streamed replies, stop, copy/paste, optional `[ai.voice]`; refused during Privacy Blackout) | 3 | Headless E2E-tested with a fake `trellis-ai`; not yet verified on hardware or with a real provider |
| `trellis-speak` (`cadenzia`/Kokoro voice kept loaded; speaks chat replies sentence by sentence as they stream; one voice per session) | 3 | Tested with a fake voice and player; not yet heard through real speakers |
| System tray: `StatusNotifierWatcher` (served when free) + host, item icons (pixmaps, PNG theme lookup), click dispatch, dbusmenu popup (overlay layer surface, keyboard + pointer) | 2 | Tested on a private `dbus-daemon` and a headless compositor; not yet verified on hardware; no SVG icons or tooltips |
| Stay awake: app idle inhibitors (`zwp_idle_inhibit_manager_v1`), `trellis-awake on\|sleep\|off\|toggle\|blank\|status`, `Super+Shift+A` (no idle lock; the screen may go dark after `privacy.screen_off_awake_secs` and wakes unlocked) / `Super+Ctrl+A` (also a logind block on sleep and lid close, released at `privacy.awake_battery_release_pct` on battery), `Super+Shift+B` (screen off now), bar indicator, `privacy.stay_awake_default` | 2 | Headless E2E-tested with a fake logind; not yet verified on hardware |
| `trellis-boot-guard` (UAPI boot counting, pstore forensics) | 2 | Built and tested, not yet wired into boot |
| `trellis-sandbox` (Landlock + seccomp launcher for AI/MCP helpers) + supervisor-assigned helper roles | 3 | Built and adversarially tested; no helpers wired to start yet |
| `trellis-workshop` (remarks while playing/working → background fixes on a workshop branch; project found from the window's process) | 3 | Built and tested end to end with a fake Claude Code and supervisor; notes carry a picture of the window (end-to-end tested against a headless compositor; pictures are sent to the model, `attach_screenshots = false` turns them off) |
| `trellis-mcp` (sandboxed stdio MCP client, `mcp.toml`, per-tool allow/confirm/deny, `trellis-mcp` CLI) | 3 | Built and tested against modern (`2026-07-28`) and legacy servers; no Streamable HTTP or keyring secrets yet |
| Screen capture for trusted tools (`ext-image-copy-capture-v1` on a private capture socket, refused during blackout/lock) + `trellis-shot` PNG CLI | 3 | Pixel-exact headless tests; GPU (`--drm`) readback path compiles but is not yet verified on hardware |
| `trellis-rhai-host` (sandboxed Rhai sprouts + SQLite tool archive) | 3 | Tested; runs the desktop widgets |
| X11 ↔ Wayland clipboard, live DRM output hotplug, interactive bar widgets / Rhai drawer, PAM/`fprintd` lock-screen client, AI Console & MCP | 2–3 | Up next |
| Voice Workshop, Craft & Graft, Living App SDK | 4 | Planned |

See [`STATUS.md`](./STATUS.md) for the granular task checklist and [`docs/ROADMAP.md`](./docs/ROADMAP.md) for full phase criteria.

---

## Developer Quickstart

### Prerequisites (GNU/Linux)
- Rust toolchain supporting **Edition 2024** (`rustc >= 1.85`)
- Wayland & graphics development libraries (`wayland-server`, `wayland-client`, `xkbcommon`, `libinput`, `libudev`, `gbm`, `libdrm`, `vulkan` / `egl`)
- `libseat` (`seatd`) for the bare-metal `--drm` session
- Optional: `xorg-xwayland` (X11 apps), `shpool` (terminals survive reloads), `foot` (default terminal), `bemenu-wayland` + `j4-dmenu-desktop` (the themed `Super+R` launcher)
- Optional for mutation testing: `cargo install cargo-mutants`

### Build, Lint, Test & Read the Manual
Every crate is documented as a readable manual via `rustdoc`:

```bash
# The canonical gate: fmt check, strict Clippy, all tests, rustdoc (run before every commit)
./scripts/verify.sh

# Or individually:
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace

# Generate and open the full crate-level developer manual
cargo doc --workspace --no-deps --open

# Mutation test a crate (verify tests actually catch logic bugs)
cargo mutants -p trellis-proto

# Check pure-Rust crates for undefined behavior with Miri (requires nightly + miri component)
cargo +nightly miri test -p trellis-proto -p trellis-comp
```

---

## Documentation Map

- [`STATUS.md`](./STATUS.md) — **Start here!** Live WIP, completed items, ordered next-up TODOs, and Session Handoff Log (designed for both human contributors and hopping between AI models).
- [`AGENTS.md`](./AGENTS.md) — Operating manual for AI agents and contributors picking up tasks cleanly.
- [`CONTRIBUTING.md`](./CONTRIBUTING.md) — Engineering standards, Rule #2 adversarial testing expectations, and PR/commit conventions.
- [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md) — Complete system architecture, threat boundaries, and crate layout.
- [`docs/ROADMAP.md`](./docs/ROADMAP.md) — Detailed Phase 1–4 task breakdown and acceptance criteria.

---

## License & Attribution

Licensed under the **MIT License** (see [`LICENSE`](./LICENSE)). Any ideas, algorithms, or grafted features inspired by third-party open-source software are tracked with explicit SPDX license review and upstream credit in [`ATTRIBUTION.md`](./ATTRIBUTION.md) (and per-app `ATTRIBUTION.md` files for future Living Apps).
