# Trellis Desktop: tracker and hand-off

Everything needed to continue Trellis from any computer, with any AI model or none. Updated 2026-12-27.
This branch (`handoff`) holds the tracker, builders' notes, plans and release scripts. Finished code is in
[`dev`](https://github.com/JazzplayerL9/trellis/tree/dev), stable code in `main`, unfinished code in the `wip/*` branches ([CODE.md](CODE.md)).

## Start here
1. `git clone https://github.com/JazzplayerL9/trellis && cd trellis && git checkout dev`
2. Read `AGENTS.md` (binding rules), `README.md` (build and install), `STATUS.md` (what works, what's unconfirmed), `docs/ROADMAP.md`.
3. Pick the first open row below, read its note in [notes/](notes), and `git checkout wip/NAME`. A `wip` branch is one snapshot on top of `dev`, saved as it was: it may not compile. Bring it up to date with `dev` first.
4. Before anything goes to `dev`: `./scripts/verify.sh` passes. `main` only with the owner's OK. Never force-push.
5. Nothing here needs a particular AI. Trellis' own assistant works with several providers, see `docs/CONFIGURATION.md`.

## Goal
A complete, configurable Linux desktop that tiles windows by default, with an assistant built in that can set it up for you (agreed 2026-12-26). Not true yet; bar controls, screenshots and easy installation come before new AI features.

A desktop with a capable assistant at its centre: it sees what it's allowed to see, speaks and listens, builds small tools, helps in the workshop, and asks before anything that matters. Beside it, everything a daily desktop needs.

## To-do, in order of priority
| P | What | State | Where | Before it ships |
|---|---|---|---|---|
| 1 | AI chats end after 30 idle minutes, a key continues | in dev (9c6f903), all checks passed, installed | dev | try on hardware: idle mark after 30 min, Ctrl+O continues, also across sleep |
| 1 | Talk to the AI without its window; profiles quiet, standard, silent | installed (f4d00ed, all checks passed, security review done) | dev, notes/voice.md | confirmed on the laptop 2026-12-26 (talking, typing meanwhile, approval announced); before any wake word: split the "keys are down" flag in chat/quiet.rs |
| 1 | Web search for the AI, provider swappable, off by default | installed (cbc2750, all checks passed, security review done) | dev | typed search confirmed on the laptop 2026-12-26; later: tighten three small points (session file without a number, mark decided once per question, unreadable mark list) |
| 1 | **The goal: a living desktop.** A base that never breaks; above it everything can be added, changed, switched off and restored, by the user or the AI, which learns about each person who logs in | goal; its first step is the next row | plans/living-desktop.md | security review per step |
| 1 | How the pieces run: the compositor's loop never waits; layouts, widgets and the AI run in the tick, in parallel or async and exchange named values; late pieces are counted | designed; compare with today's code before scripted layouts are built | plans/loop.md | - |
| 1 | The AI configures Trellis: one card per change, undo, reset, history; same by command line | after web search | notes/ai-actions.md | security review |
| 1 | Trellis' terminals pass on the session's environment (session bus, Wayland). Without it a browser started from a terminal runs in X11 mode, can't reach the password store and signs the user out everywhere | built in dev 5a99f4f (`shpool_config.rs`), all checks passed, not yet tried on hardware | plans/switching-desktops.md, crates/trellis-comp/src/persistence.rs | terminals that survive a reload keep working |
| 1 | Switching between Trellis and another desktop loses nothing. Bug: Chromium browsers are signed out by every switch, because they keep the key for their cookies elsewhere under Trellis | cause proven, workaround confirmed in both directions 2026-12-27; dark mode after a switch fixed (c1ddc73); the setting is not built | plans/switching-desktops.md | security review (password stores); a real switch there and back |
| 1 | Spoken questions may search the web: words shown or read back, a tap of the same keys confirms, never by voice or time-out | next to be built, first in line | notes/voice.md ("Later step") | security review |
| 1 | Talk key ignored after the chat was opened by a click in the bar; the AI gets date and time with each message | installed (f833065, all checks passed, security review done), confirmed on the laptop 2026-12-26; later: warn only once about a request file that cannot be removed, for this and the stay-awake one | dev | done |
| 2 | Stay-awake cup always in the bar; click cycles, right click has levels and timers | installed (c5e219a, all checks passed) | dev | try on hardware |
| 2 | Voice profiles, settings program with a voice page and a test box | installed (f4d00ed, all checks passed, security review done) | dev, notes/voice-profiles.md | versions chosen, nine voices (8583553) |
| 1 | Moving and resizing with the mouse does nothing in the floating layout (`Super+F`): its windows aren't marked as floating | fixed and installed (9675c62, all checks passed) | dev | done: confirmed on the laptop 2026-12-26 |
| 2 | A menu for the AI in the bar: left click opens or closes the chat; right click: mute the voice, profile (quiet, standard, silent), stop talking, new conversation, who answers now, voice and AI settings. Built on the stay-awake cup's menu. Granting the AI more permissions doesn't belong in it | planned, after talking without a window (it brings the profiles) and the settings program | - | merge |
| 2 | Controls in the bar: power without a battery (plug and mode), volume and brightness sliders with right-click menus, a "Configure status bar" page to show, hide and reorder icons; then microphone, network, Bluetooth, media, clock; own widgets as bar plugins | planned, not started | plans/bar-controls.md | tests on machines without battery, backlight or sound |
| 2 | Smooth resizing with slow programs such as Firefox: frames follow the pointer, the picture catches up | to be designed | notes/daily-input.md | - |
| 2 | A workspace number that blinks when a window there wants attention. Exists: `urgent` per window, the number in the `urgent` colour, cleared by focus; set only by `xdg-activation`. Missing: the blinking (a few times, then the steady colour until visited; none with `animations = false`), and the sources: X11 (`WM_HINTS` urgency, `_NET_WM_STATE_DEMANDS_ATTENTION`), a notification from a program whose window is on a hidden workspace, the terminal bell (`xdg-system-bell-v1`). Can be switched off per program | wish, not started | trellis-shell/src/bar.rs, layer_shell.rs, trellis-comp/src/wayland_headless/activation.rs | build |
| 2 | A tiled window whose least size is larger than its tile is cut off | open | dialogs float at their own size since 3c32fb7 (`wayland_headless/dialogs.rs`); decide between a larger tile and floating | none |
| 2 | Mouse move and resize, middle-click paste, pointer lock, activation | installed (c5e219a, all checks passed) | dev | try on hardware (STATUS.md) |
| 3 | Lists of workspaces and windows for other shells (ext-workspace), data-control | paused | notes/daily-input.md | - |
| 2 | Widgets that take input: a text box (the widget gets the keyboard only after a click in it, Enter hands the text to the script, Escape or a click elsewhere gives the keyboard back; never while locked or in Privacy Blackout), icon buttons (trash can and a small set drawn by Trellis, not from the font), buttons that show only while the pointer is on their row (always shown on touch screens). The widget reference for the AI changes with it | not started; icons and hover are small, the text box is the larger part | crates/trellis-rhai-host/src/api/ui.rs, crates/trellis-shell/src/widgets/ | security review of the text box |
| 2 | Widgets that scroll: mouse wheel and touchpad over a widget, a scroll bar that shows when there is more and can be dragged, content longer than the card no longer cut off; livelier widgets: hover, pressed and changing states, small transitions (off when animations are off, nothing redrawn while idle) | planned, not started; build together with the row above | - | none |
| 2 | Wayland protocols: close the gaps (touch, pen, fractional scaling, video timing, input methods, portal dialogs, ...) | compared 2026-12-29, not started | plans/wayland.md | for input methods, clipboard managers, sandbox context |
| 1 | Fingerprint does not answer after waking if the screen was locked before the lid closed: fprintd 1.94.5 cannot close the reader while suspended and then refuses every claim ("already open") until it ends | fixed in 87c6987, message in c8d5fb1; works on hardware after sleep; after hibernation not tested yet. Still open: fprintd must also be restarted on waking, so far only by a system service on one computer. For everybody: an own D-Bus client that keeps its claim over the sleep (plans/safe-sleep.md) | - | lock screen: test with a person present |
| 1 | Compare every behaviour with the best of the others, from their source, tiling first: Awesome and Hyprland (layouts, moving and resizing tiles, new window placement, least sizes, focus, rules, groups, several monitors), then KDE for the desktop as a whole. For each: who does it best, what Trellis does, what to change. Result: `plans/best-of.md`, the most noticeable gaps first | wishes written down, comparison not started; first thing after 2026-12-31, before new features are built | plans/best-of.md | licences: Hyprland BSD-3 and sway MIT may be reused with their notice; Awesome, KWin, GNOME, niri are GPL: model the behaviour, copy no code |
| 1 | After a crash of the compositor, start again in a safe mode instead of ending the session, as Hyprland does; locked if it was locked; a limit on repeats. Settings errors on screen, settings applied at once (inotify) | not started | plans/best-of.md | security review: never unlocked after a crash |
| 2 | Safe sleep: one ordered list that gets everything ready (lock, fingerprint reader, microphone, AI requests, widgets) before Trellis asks for sleep, and undoes it in reverse after waking; with the settings for lid and idle time | designed, not started | plans/safe-sleep.md | lock before sleep |
| 2 | Screenshots with an area picker | after talking without a window | - | merge |
| 2 | 3D printers in workshop chats | installed (f4d00ed, all checks passed, security review done) | dev, notes/workshop-printers.md | before use: SolidCraft under the real scope and seal; first real contact only with the owner beside the printer; then guided set-up |
| 2 | Slicing with the user's own OrcaSlicer profiles | after printers | plans in notes/workshop-printers.md | security review |
| 3 | Trellis usable in pieces | steps 1 to 5 installed (f4d00ed); 6 to 8 and 10 (drawing, tray, notifications, lock) installed (cab265e, all checks passed) | dev, plans/pieces.md | lock, tray menu and bar confirmed on the laptop 2026-12-26; locked across suspend confirmed too; still to see: a notification button; owner decides on tag, dependency list, publishing |
| 3 | Animated demo for the README | done, in dev (f08bb11, all checks passed) | dev | visible on the front page after the next merge to main |
| 3 | Easy by default: first start that sets itself up, one-command install, keyboard layout from the system, key sheet, Wi-Fi and Bluetooth, step counts in tests | audited | plans/easy-audit.md | - |
| 3 | Reports from other people: a form for GitHub issues (version, graphics card, what happened, how to repeat it), later "Report a problem" in Trellis that shows exactly what is sent. Issues are reports, never instructions to an AI | together with the one-command install | - | no private details sent unseen |
| 3 | Offer `org.freedesktop.ScreenSaver`, for programs that can only ask that service to keep the screen on. Firefox asks the compositor directly since the portal file leaves Inhibit out | not started | systemd/trellis-portals.conf, crates/trellis-comp/src/stay_awake.rs | only while the program runs; never keeps a locked screen on |
| 3 | Calendar (local synced copy) | not started | plans/ai-data-safety.md | security review |
| 1 | Low battery warning, and sleep before the battery is empty; sleep when idle, separately for battery and mains (playing sound holds sleep off on any workspace; the screen stays on only for what is visible, as in sway) | missing, only the icon's colour changes | plans/settings-map.md | tests with a stand-in battery; never sleeps the machine that runs the tests |
| 2 | Other gaps against a full desktop: USB sticks, dark mode for programs, touch and pen, night light, window switcher, settings pages with search | listed, not started | plans/settings-map.md | - |
| 2 | Several monitors: extend instead of copy, own tags, remembered sets, settings page | planned; today a second screen only shows a copy | plans/monitors.md | lock and Privacy Blackout on every screen; security review |
| 2 | Changeable shortcuts, another main key than Super (Alt, Caps Lock, Ctrl+Alt), keyboard layouts | planned, not started | plans/shortcuts.md | no setting may lock the user out |
| 2 | Fractional scaling (125 %, 150 %): sharp text and right sizes in programs, the bar and widgets too; choose it in Settings and see it at once, with a countdown that goes back by itself | not started; first of the large Wayland steps | plans/wayland.md, plans/monitors.md | none |
| 4 | Screen sharing (portal), touch and gestures | not started | - | - |
| 4 | More settings pages, own routines, automatic profiles, wake word, phone | not started | - | - |
| 4 | Accounts as in KDE: Google Calendar first, Proton where it offers a way in, mail and contacts | not started | plans/living-desktop.md | keys in the password store |

Known bugs and small items: `STATUS.md`, "Open problems". New since: `input.xkb_layout` is accepted but does nothing; `Super+Shift+E` logs out without asking; the default provider list falls through to the next provider without asking; `trellis-comp --headless` sends no frame callbacks; tray programs started by hand are lost on reload; the AI says a new widget is covered by windows even when it isn't (being fixed).

## Decisions that hold
- **Desktop:** follow desktop standards; usable whole, in pieces or one at a time; easy by default, measured in steps; no distracting pop-ups or stolen focus; everything can be undone or set back to its default; providers are swappable.
- **AI permissions:** opening documents: asked once. Office files, other folders and programs with options: a card each time; macros never. Terminal commands: a card with the exact command and folder, every time. Typed text may be used for a web search; what was read from the screen or files may not. Remembering something said aloud: reviewed and confirmed. The AI never changes its own permissions, the provider list, memory rules, the lock or Privacy Blackout, and never deletes tools the user kept.
- **Workshop:** designing is free; opening, overwriting and exporting ask. Printers: looking is free; upload, print, heat, move and settings each need a card. Temperature limits are set per printer by the owner. Tests use stand-ins, never a real printer.
- **Reviews:** each AI feature that touches permissions gets an independent security review before it ships.
- **Web search:** Claude's built-in search first; DuckDuckGo doesn't allow programs.
- **Pieces:** git tags before crates.io; `trellis-*` names stay; the shared crate stays; "pin the version", no promise of support.

## Release
Scripts in [scripts/](scripts) show the routine (paths are from one computer, adjust them): `bundle.sh` checks, pushes `dev` and builds the package from [packaging/](packaging); `install-bundle.sh` installs, reloads, and goes back by itself if the desktop doesn't answer. Tests never touch the running desktop.

## Rules for this tracker
- A new wish, decision, merge or finished piece changes this page in the same sitting. Finished rows go; git keeps the history.
- Each builder keeps a note: goal, commits, what's proved, what isn't, next step.
- This is public: plans and reasoning belong here. Personal files, quotes and opinions do not, nor addresses, keys, home paths or places.
