# Trellis Desktop — Status

The current state for people and AI agents who pick up the work. Read this and
[`AGENTS.md`](./AGENTS.md) first, and update this file before you stop. Older entries, word for
word, are in the [session log archive](./docs/SESSION_LOG_ARCHIVE.md).

---

## Current state (2026-12-26)

Trellis runs as the author's daily desktop on one Arch Linux laptop. `dev` holds everything below;
`main` was brought up to `dev` on 2026-12-25, after a full `verify.sh`, a green CI run, a morning's
use on the laptop, and `cargo mutants` and Miri on the parts listed under Session 21.

## Active Work in Progress

On branch `clipboard-list`: the list of earlier copies, see the newest log entry. Started or agreed:

- 3D printers in workshop chats: in `dev`, tried against stand-ins only; guided set-up and slicing are not started
- Daily-driver track, in this order: screenshots of an area; screen sharing; configurable keys and keyboard layouts; touch and gestures, then fractional scaling
- Using Trellis in pieces: the first steps are in `dev`. Still to do, among others: standard protocols for workspaces and windows (`ext-workspace-v1`), so that the shell runs on other compositors
- Web search for the AI: in `dev` for typed questions; spoken ones are refused for now

## Completed

Finished work is ticked in the [roadmap](./docs/ROADMAP.md) and logged below. What has and has not
been seen working on a real machine:

### Confirmed on hardware

- Bare-metal session (`--drm`), supervisor, shell, capture socket and `Super+N` start together
- `trellis-reload` with terminals, Qt 6 apps and browsers
- Lock screen: password, repeated fingerprint attempts, choosing the finger, idle lock with live settings
- `Super+R` bemenu launcher
- Closing a window without a flash (null-buffer commits)
- Bar volume follows real changes, also after a metadata change
- Stay-awake: the logind block is held, also across a full reload; the dark screen
- System tray: the `nm-applet` icon appears, draws and disappears
- Claude lists the open windows and sees the screen; its reply streams through `ask --events`
- `trellis-shot` with GPU readback on `--drm`, used many times (upside-down captures were found and fixed there)

On 2026-12-24, on an HP Spectre x360 with Iris Xe, `dev` at `9d03ad5`:

- Privacy Blackout with `Super+Shift+P`: red border, conversation hidden, `Super+N` did not open; `trellis-shot`, `trellis-ai ask`, and `desktop_state` and `screenshot` of `trellis-desktop-mcp` were refused. Capture worked again afterwards.
- Cheaper redraws on the real GPU and DRM loop. Compositor CPU with the same two terminals open: 16.6% of a core before (`e2850f1`), 4.9% after; one 20 s sample each.
- Notifications: a card from `notify-send`, and the bell
- Night wallpaper and night accent, before sunrise
- Chat panel with real Claude, including actions and undo
- Lock and unlock, several times, with the fingerprint and with the password: capture was refused while locked and worked again afterwards, and stay-awake kept its inhibitor.

On 2026-12-25, on the same laptop, the package of `658f4f1`:

- Reload into it from `ac46b20`: terminals, Insync and KeePassXC came back, both with a tray icon
- The power button and `Super+Escape` open the power menu; Trellis holds logind's power key block
- The tools drawer with widgets used inside it; `Super+Shift+W`
- Fullscreen, with floating widgets making way
- AI memory with real Claude
- A terminal command proposed by real Claude, approved on its card, run in a new terminal
- Push-to-talk with the built-in microphone (package of `0aaf7f0`): no first word cut off; a spoken request led to a terminal command, another to a description of the screen

On 2026-12-26, on the same laptop, the package of `cab265e`:

- The lock screen from its own crate: unlocked by fingerprint, and still locked after a suspend
- A tray icon's menu, and the look of the bar
- The floating layout (`Super+F`): moving and resizing windows
- A web lookup from a typed question

On 2026-12-26, on the same laptop, the package of `8583553`:

- `Super+Ctrl+Space` talks to the AI without its window, also after the chat was opened with a click in the bar; typing elsewhere carries on, and an approval is announced
- A playing video in Firefox reaches the compositor as an idle inhibitor, with the portal file changed after that package (the lock was not waited for)

On 2026-12-27, on the same laptop, the package of `c1ddc73`:

- From KDE to Trellis and back: Brave stays signed in (with `--password-store=kwallet6`), Qt programs and the portal stay dark
- Typing into a game from Steam; a browser at the edge of the screen: submenus open to the other side, the buttons of a bubble (the bookmark one) take clicks
- After a `trellis-reload`, every autostarted program is back, and its tray icon
- The lid: sleep, hibernation after an hour, and the session as it was

On 2026-12-30, on the same laptop, `dev` at `44c0420`:

- Show desktop (`Super+Ctrl+D`): a press and the next press, and holding `Super+Ctrl` while tapping `D` through all steps
- `Super+Tab`: tapped twice, and held while tapping on; `Super` and `Super+Shift` with the arrow keys
- Night light through the display's gamma table: `trellis-night warm` and `trellis-night off`
- Two browser videos on two workspaces keep the screen on; ending one of them does not end that

Later on 2026-12-30, the packages of `66ab0f8` and `939da62`:

- The tiling layouts by key (`Super+]`, `Super+[`), the list of layouts in the bar and the wheel on their picture
- The list of shortcuts
- The clipboard keeper: a copy stays after its program closed, and was dropped by a lock (the rule of that version)

### Not yet confirmed on hardware

- **Painting only what changed on screen (2027-01-01):** compared with whole frames on the software renderer only. Look for leftovers of windows, menus and the pointer, after waking the screen and after a VT switch as well. `TRELLIS_WHOLE_FRAMES=1` turns it off.
- **The screen stays on at a login and a reload (2027-01-01):** with one screen that runs already, only leftovers such as the login screen's mouse pointer are removed. Look for: no dark moment, no second pointer that stands still, and how long "DrmDevice initializing" to "session running" takes in the log (3.0 s before).
- **A compositor that hangs is started again (2027-01-01):** tested with stand-ins only. It needs a new login, because the session's process is not replaced by a reload. To try it: `kill -STOP` the `trellis-comp --drm` process and wait 30 s; windows close as after a crash.
- **Watchdogs and `trellis-pieces` (2027-01-01):** a frozen copy of the supervisor was replaced by systemd; the bar and the widgets were not frozen on purpose yet. The numbers of a real session are still to be looked at.
- **Clock widgets after sleep (2027-01-01):** one without seconds runs every minute, and at once when the wall clock is set or the machine wakes up. Look at one right after opening the lid.
- **Widgets and the bar rest while nobody can see them (2027-01-01):** on a dark screen, behind a window that says it is opaque, and the bar behind a fullscreen window. They must be right again at once when they come back.
- The window keys across two screens, and the ones without arrows (`Super+Shift+J`/`K`, `Super+Ctrl+Enter`, `Super+O`, `Super+U`, `Super+Ctrl+Tab`)
- Shortcuts for single layouts (`[keys.layouts]`), and `tag_layouts` changed while running
- The clipboard keeper: a copy staying across a `trellis-reload` and, since the list, a lock; gone after `wl-copy --clear`
- The clipboard list (`Super+V`): one tap and `Enter`, holding `Super` and tapping on, search, `Delete`, "Clear all", a copied picture; no copy and paste while locked
- Voices: "My voice" unchanged, the nine voices, a sentence of one's own, Stop, a sample while the AI speaks, a change heard in the next reply; file dialogs with the portal file
- Talking without the chat window: six seconds are enough to notice a mishearing, "Speaking" ends with the voice
- After a restart of the bar alone (`trellis-reload --shell`) every tray icon is back, and with KDE's `kded6` running too
- A new terminal knows the session bus and Wayland: a browser started there keeps its logins
- Typing into X11 programs other than games: a browser in X11 mode, Reaper and Wine
- Programs other than browsers keeping the screen on while they play (Wayland or `org.freedesktop.ScreenSaver`)
- Web lookups: a typed address, Stop, a spoken question refused
- The stay-awake cup: click, menu, a time running out, across a reload; the third level (the screen stays on)
- Moving the divider between tiles with the mouse works (2026-12-25), but not smoothly with Firefox
- Floating windows: a click raises, places kept after `Super+T` and a reload; `Super+Shift+Space` floating one window and back; middle-click paste between Wayland and X11 programs; pointer lock in a real game, freed by Super; a clicked link raising the browser on another tag
- Idle conversations across real sleep and a reload
- Opening a folder in a terminal, Dolphin or Gwenview; the card with three buttons at the real scale; a folder synced by Insync
- Workshop chats with SolidCraft and a real model; systemd scope, process namespace and the real SolidCraft together
- Opening documents: the first card, an office file, a real old `.doc`, the focus, a stutter with files near 50 MiB
- Rounded corners, shadows, animations and borders with dmabuf windows
- Layout transactions with dmabuf windows
- The wallpaper and accent change at sunrise and sunset
- Night light (`[night_light]`, `trellis-night`, `Super+Shift+N`): a screenshot staying neutral, the change at sunset and sunrise, the lock screen, sleep and resume, a VT switch, a second screen plugged in, reload, logout, and the drawn way with `TRELLIS_NIGHT_LIGHT_SHADER=1`
- Scenes: a program that runs in the background without a window (starting one by command, launcher, shortcut and the AI, the master after a splash screen, and saving one all work, 2026-12-30)
- Notification buttons and clicks in the history; volume and brightness overlay
- Tray menus and clicks
- A real `llama-server`
- `trellis-speak` through real speakers
- Startup programs and polkit agent after a fresh login; logout and cold login with the new scopes
- The battery limit of stay-awake
- Workshop pictures with the real Claude Code
- Plugging in a second screen: it shows a copy of the first, cut off if the sizes differ. The session has one Wayland output; tags per screen exist in the core only
- Each entry of the power menu. During the first reload into this version a press may still switch the computer off
- The battery cost of the tools drawer, and timers of widgets kept only there
- Fullscreen: an X11 game, and what shows above a fullscreen window
- Show desktop (`Super+Ctrl+D`): widgets hidden with `Super+Shift+W` shown for the widgets step; a browser video keeping the screen on behind it; an open X11 menu
- The bar's new loop: idle wake-ups, brightness keys, the clock after suspend, changing tray icons; `LockedHint` with the real logind

## Open problems

Collected from all entries. Remove a line only when it is fixed or decided.

**Security and AI**
- If `trellis-ai` is ended while a provider takes more than a second to start, that program can be left running (`watch.rs`).
- Put off: `trellis-comp` does not protect its own memory (`trellis_sandbox::harden`), as the
  clipboard keeper does. With Yama's `ptrace_scope = 1`, the default of most distributions, only a
  parent process can read it. Without that setting any program of the same user can. Hardening it
  would cost crash dumps, and `role_verify.rs` could not read its `/proc/<pid>/exe` any more; that
  check needs another way first. `/proc/self` would belong to root, too: ask `getuid` instead.
- Programs of the same user outside a sandbox can use the capture socket and can defeat the supervisor's check of who is connecting (`role_verify.rs`).
- Window ids start again after a compositor restart.
- Of the deliberate breaks prepared for the AI actions (62 left) and the chat panel (33 of 34 left), the rest had not been reported as run.
- Privacy Blackout does not freeze helper processes (cgroups), mute the microphone, cut the network or stop other programs. `PrivacyGate` has rules for clipboard observation (data-control) and synthetic input (virtual keyboard and pointer), but the compositor offers data control only to its own clipboard keeper and no protocol for input, so nothing uses those rules yet; whoever adds the protocols must connect them. `trellis-sandbox` sets no memory, CPU or process limits.

**Compositor**
- Fullscreen is not kept across a reload and has no direct scanout; the output a client asks for is ignored.
- Fractional or mismatched `wl_shm` buffer scale; popup keyboard grabs; no question before `Super+Shift+E`.
- Popups do not follow a window while it animates. Click order between floating X11 and Wayland windows can differ from paint order.
- X11: `move_request` and `resize_request` need checking for interactive moves; HiDPI drawing needs confirming on hardware.
- `on_demand` keyboard focus exists for the chat panel; other layer surfaces need checking.
- Clients that ignore the size they are told can leave a gap in their frame.
- One uncaught break: pending layout transactions in `frame_pacing.rs`.
- Settings accepted without effect: `input.xkb_layout`, `input.three_finger_tag_swipe`, `tiling.focus_policy`, `tiling.warp_pointer`. `bar.enabled = false` does not hide the bar of `trellis-shell`.

**Shell**
- Tray: no SVG icons, tooltips, menu icons or shortcuts; no `org.freedesktop` watcher name; a hung app can stall updates for up to 2 s per call; apps started before the watcher exists may be missed.
- Notifications: no sounds, SVG icons or inline reply; the history is lost when the shell restarts.
- Note popup: no key repeat or paste.
- Approved commands run without a sandbox, and a program of the same user can pose as the chat panel.

**Session**
- Tray apps started by hand that die in a reload (Qt 5) are not started again. Each launched app first needs a scope named after its desktop entry.
- The logout step of `keep_terminals_on_logout` has no automated test: `shpool kill` would act on real sessions.
- `fprintd` with the ELAN `04f3:0c4c` reader crashes on a mismatch (upstream driver). The lock screen retries. After a resume the reader needs a USB reset, done by a systemd unit outside this repository.

**Tests not run**
- `cargo mutants` NOT RUN because of laptop heat: AI actions, chat panel, notifications, tray, bar icons, cheaper redraws. Not run on `layer_geometry.rs` and `launcher.rs`.
- `cargo mutants` partial: `stay_awake.rs` in `trellis-comp`, 7 of 40 missed when time ran out (`set_blocker`; the guard in `set_wanted`). `capture_protocol.rs`: 4 survivors. `trellis-mcp`: 34 missed before its test rework, not repeated since.
- Miri NOT RUN on the cheaper redraws, nor on `trellis-sandbox` (its `unsafe` is FFI, which Miri cannot execute).

## Next Up (Ordered TODO)

The agreed order is in the [roadmap](./docs/ROADMAP.md#what-comes-next). Next:

1. `trellis-conjure` on the laptop: widgets after a reload and a login, hiding on lock and in Privacy Blackout. (Confirmed 2026-12-24 with Claude: conjuring, changing by request, floating.)
2. Check the two security fixes with the real programs: one Workshop batch with a build in the sandbox, one Claude question that looks at the desktop, one Gemini question.
3. Try the list under "Not yet confirmed on hardware" in a live session.
4. `cargo mutants` and Miri on what the merge to `main` of 2026-12-25 left out; see Session 21.

Technical follow-ups:

1. A restricted Wayland listener for sandboxed helpers (as with `wp_security_context_v1` or niri's `-restricted` socket), freezing helpers during blackout, resource limits, and starting helpers from the settings.
2. NetworkManager, BlueZ, backlight and `wlr-gamma-control`.

## Known Blockers / Environment Notes

- **Toolchain:** Rust 1.95 or newer (Edition 2024); development uses `rustc 1.101`, `cargo-mutants 27.1.0` and nightly with Miri on Arch Linux.
- **CI:** GitHub Actions runs `./scripts/verify.sh --online` on every push and pull request. Its kernel reports Landlock ABI 8.
- **`/tmp`:** a tmpfs. For large mutant runs use `TMPDIR=$HOME/.cache/trellis-mutants cargo mutants ...`.
- **Build folder:** this Cargo puts test binaries under `target/debug/build/<pkg>/<hash>/out/`, not `target/debug/deps/`. Tests that look for workspace binaries search upwards (`crates/trellis-supervisor/tests/helpers.rs::real_launcher`).
- **Offline builds:** a new crate needs one online `cargo fetch`; after that `--offline` works for clippy, tests, docs and mutants.
- **Packaging:** the Arch `PKGBUILD`s live in a folder next to the checkout (`../TrellisDesktop-pkgbuilds`), not in this repository.

---

## Session Handoff Log

Newest first. One short entry per piece of work: what changed, what is not done, how it was
checked. The full text of Session 19 and earlier is in the
[archive](./docs/SESSION_LOG_ARCHIVE.md).

### 2026-12-30 — Three bugs from daily use (branch `chat-starter`)

| Bug | Fix | Checked |
| :-- | :-- | :-- |
| The screen flickered at each copy and paste: `wl-copy` and `wl-paste` open a window for some milliseconds and never draw; the terminal beside it was made smaller and larger again | Neighbours keep their size until a new window draws, 100 ms at most (`wayland_headless::newcomer`) | the real tools, headless, 12 runs; seen failing without it |
| All windows at full width, one above the other: `Super+D` went to no master window since the layouts came | `Super+I` and `Super+D` are gone (decided by the user: with the layouts to choose from they only caused accidents); the number comes from the setting `nmaster` or the AI's tool, and a 0 left over from the key is put right at the reload | unit and end-to-end test |
| Clicks in the 3D view of `OrcaSlicer` did nothing: each press and release came with a motion that never happened, which it takes for a drag | No motion without a change of place, as in wlroots | end to end, headless; seen failing without it. Confirmed by the user with the real `OrcaSlicer` |

- Two races in the clipboard keeper, found by repeating its tests under load (500 runs each, none
  fails now): a choice made with the shortcut was dropped now and then, because the keeper saw the
  window end before it read the order (8 of 500); and a paste that came together with the end of
  the lock got nothing (2 of 40).
- Accepted (fifth review of the clipboard list): if the session is locked again within microseconds
  of an unlock, a program may be served a paste of an entry that it could read before the lock.
- A copy or paste with `wl-copy` and `wl-paste` ended the fullscreen of the terminal, because a new
  tiled window did so when it opened. It does so when it draws now. Tested with the real tools,
  headless; seen failing without it.

### 2026-12-30 — Stay-awake keeps the screen on too (branch `chat-starter`)

A third level, `screen`: as `sleep`, and an unlocked screen never goes dark by itself. The cup goes
off, no idle lock, no sleep, screen on, off; `trellis-awake screen` and `toggle-screen`;
`stay_awake_default = "screen"`. Commit `bac963c`.

- Checked: the tables of `screen_power` for every level, a headless end-to-end test in
  `screen_power_e2e`, the cup's icon at three scales. No key of its own. Not tried on hardware.

### 2026-12-30 — Clipboard list (branch `clipboard-list`)

`Super+V` shows the earlier copies (step 2 of the clipboard history). Decided by the user: the list
survives locking, and copy and paste are off while locked.

| Work | Checked | Commits |
| :-- | :-- | :-- |
| The keeper holds a list (`[clipboard] entries`, `enabled`, `clear_on_lock`) and serves it to a window; it may replace only an empty clipboard, its own offer, or what the user chose to replace: the race of the second review is gone. Nobody is offered or can set a selection while locked, X11 included | end to end with Wayland and X11 programs, headless | `1409d28` |
| The window: `trellis-shell --clipboard`, one tap or hold and walk, search, `Delete`, "Clear all", small pictures; left out of captures | end-to-end tests with the real window and keeper, headless; looked at as a picture | `fc53181` |
| X11 programs hear of a new selection at once. Before, a paste in an X11 program could find nothing until other X11 traffic came along (Smithay 0.7 does not flush the request); older than this branch | 48 runs under load without a failure, about 1 in 15 before | `f2dd9bd` |

- Each new end-to-end test was seen failing with the code broken, by hand (two of them only after the
  security review). Not caught by any test, as each is a second barrier: the list's own check for the
  lock (locking turns on Privacy Blackout too) and the keeper's wait for the unlocking (the compositor
  waits as well). mutants NOT RUN: asked not
  to on this branch. `verify.sh` as a whole not run.
- Not done: a program that got an offer before the lock can still ask a *living* program for its
  content while locked (Smithay hands that through), and X11 programs can among themselves; the
  window's memory can be swapped; pictures other than PNG have no small copy; the GPU path of
  leaving the list out of captures has no end-to-end test. Not tried on hardware.
- A `trellis-reload` is enough in a session that already runs a keeper: the old one does not understand
  the new orders and ends, and the session starts the installed one (read in the code, not tried).
  The copy it kept is lost then. In a session from before the keeper, log in once.
- Security review of the list: "ship after fixes". Fixed: the window gets its Wayland connection as it
  is started instead of looking for the socket; it is known by that and not by a namespace, so no other
  program can hide from captures; text that comes with files is shown; a choice that the compositor
  refuses changes nothing; clicks go by what was drawn; locking ends pastes under way; three small ones.
  Documented only: hibernation writes the copies to disk. **Open:** any unsandboxed program of the
  user can read windows' shared memory through `/proc/<pid>/fd` of `trellis-comp`; making it
  non-dumpable is a step of its own, as it may affect `trellis-reload`. The other windows that
  the compositor starts (power menu, list of shortcuts, chat) still connect by path.
- Next: hardware.

### 2026-12-30 — Clipboard keeper (branch `clipboard`)

What was copied stays when its program closes (`trellis-clip`), and the findings of its first
security review are fixed.

| Work | Checked | Commits |
| :-- | :-- | :-- |
| The keeper with one entry; the rules for a longer list exist without keys or surface | end to end with Wayland and X11 programs, headless | `2a18e7c`, `f67ac35` |
| An empty or hidden password hint counts, a slow reload loses nothing, no older copy after a password, a foreign offer with the keeper's mark, old Nautilus "cut", the blackout mask fails closed | a test for each | `3962f34` |
| No socket in the file system: `trellis-comp --session` starts the keeper and holds a private channel to it (`clipboard_process`); it lives through a reload and ends with the session; it confines itself; its systemd unit is gone | the real program against the headless compositor (`trellis-clip/tests/process.rs`) | `c5b504e` |
| Locking drops what is kept; nothing is read while locked or in Privacy Blackout; a clear on purpose stays clear | end to end, headless | `112ebdd` |

- Checked: clippy for `trellis-proto`, `-clip` and `-comp`; most new end-to-end tests seen failing
  with the code broken. `verify.sh` as a whole not run. mutants NOT RUN: asked not to on this
  branch.
- **Needs one new login after the package is installed.** The process that starts the keeper is the
  one a `trellis-reload` keeps, so after a reload alone there is no keeper. After going back to
  an older package, a reload starts the older `trellis-comp`, which rejects `--clip-fd`, once more
  without it: the session goes on without a keeper.
- The second security review passed; its robustness points are fixed. Known race, to be solved
  before the list: a new copy in the instant the keeper takes over is replaced by the kept one
  (nothing leaks).
- Not done: a clear by an X11 program is undone (Smithay does not pass on the reason); content
  beyond `RLIMIT_MEMLOCK` can be swapped; no switch to turn it off; the capture socket still has
  the weakness this one had. After a reload the keeper is still the old program until the next login.
- Next: try it on hardware, then the race above and step 2 of the plan (the list on `Super+V`).

### 2026-12-30 — List of shortcuts (branch `key-sheet`)

| Work | Checked | Commits |
| :-- | :-- | :-- |
| All shortcuts are one table, a value the compositor holds (`trellis-comp::key_table`); `resolve_keybind` and the README are checked against it. To add a shortcut, add one line there | every combination of modifiers and keys against the old code | `1182abb` |
| `Super+S` / `Super+F1`: a window with that table (`trellis-shell --keys`), handed over by the compositor; type to filter, scrolls on small screens | tests of `trellis-proto`, `trellis-comp` and `trellis-shell`; end to end with the real window, headless. Not seen on hardware or in a nested session. Not done: changing shortcuts, a way in by mouse. mutants NOT RUN: the queue for heavy jobs is shared with other builders | `key-sheet` |

### 2026-12-30 — Window keys (branch `window-keys`)

| Work | Checked | Commits |
| :-- | :-- | :-- |
| Windows by keyboard: `Super` + arrow keys focus the window on that side (Hyprland's rule: shared edge, then the one used last; tiles before floating; over the edge to the next screen), `Super+Shift` + arrow keys swap or send to that screen, `Super+Shift+J`/`K` swap with the next and previous, `Super+Ctrl+Enter` master, `Super+O` next screen, `Super+Tab` the window before and, held, on through all windows on screen (`Shift` backwards, `Escape` back), `Super+Ctrl+Tab` the tags before, `Super+U` the urgent window. `tiling.new_window` = `end`, `master` or `after_focused`. Arrow keys and Tab are in the key table; the release of a key that ran a shortcut no longer reaches the program | tests of `trellis-proto` and `trellis-comp`, clippy for both; 11 end-to-end tests with a client keyboard, each seen failing with the code broken once; two screens only in the core's tests (the headless Wayland side has one output); no real keyboard yet. Not done: moving a floating window by key, a window list on screen while `Super+Tab` is held. mutants NOT RUN: the queue for heavy jobs is shared with two other builders and a run over `workspace` takes hours | `window-keys` |

### 2026-12-30 — Show desktop (branch `show-desktop`)

`Super+Ctrl+D` takes the windows of the output out of view, the next press brings them back; with
`Super+Ctrl` held, further taps of `D` walk on (widgets only, wallpaper only, windows). A view of
the output, no state of any window (`workspace::show_desktop`); the hold is `hold_gesture`, made for
other held shortcuts too. Protocol 0.1.9: `wm.outputs[].show_desktop`.

- Checked: 11 end-to-end tests in `show_desktop_e2e`, one each in `frame_pacing_e2e`,
  `idle_inhibit_e2e`, `capture_e2e`, `popup_e2e`, `xwayland_e2e` and the shell's `widgets_e2e`, and
  unit tests in the core, `hold_gesture`, `actions`, `trellis-proto` and the shell; each new
  end-to-end test seen failing once with the code broken (27 breaks, by hand). Clippy clean for
  `trellis-proto`, `-comp`, `-shell`, `-ai`.
- mutants NOT RUN: the package was waiting for this branch; `hold_gesture.rs` and
  `workspace/show_desktop.rs` are the files to run it on. `verify.sh` not run on this branch.
- Not done: more than one output in the server (the core keeps a step per output, the server has
  one output); widget scripts keep running at the wallpaper step; nothing tried on hardware.
- Seen on the way, not looked into: in the new `popup_e2e` test the pointer over the open menu
  is given to the parent window, not to the menu.

### 2026-12-30 — Layout menu in the bar (branch `layout-menu`)

A click on the layout's picture opens a list of all layouts with picture, name and shortcut; the
wheel steps. The bar writes `layout.trigger`, the compositor checks it (`trellis-proto::layout_request`,
`wayland_headless::bar_request`, `CompositorCore::change_layout`). Protocol 0.2.1: `wm.layout_keys`.
Commits: `cab7554` compositor and protocol; the bar, its tests and these documents after it.

- Checked: tests of `trellis-proto`, `-layout`, `-comp` and `-shell`; six headless end-to-end tests
  with the real bar in `bar_layout_e2e`; clippy for the four crates. `verify.sh` not run on this
  branch. mutants NOT RUN: `layout_request.rs`, `workspace/layouts.rs` are the files to run it on.
- Not done: the bar is on one screen and shows the focused one's layout, so the list is about that
  one; layouts that only a later compositor knows would not be listed.
- Not tried on hardware.

### 2026-12-30 — Tiling layouts (branch `layouts`)

- New crate `trellis-layout`: the `Layout` trait, the `Registry`, the gap rule and 19 layouts
  (tile on four sides, centre, fair, fair-horizontal, dwindle, spiral, four corners, magnifier,
  monocle, fullscreen, columns, rows, floating). `LayoutKind` became the open `LayoutId`;
  protocol 0.2.0. Old settings and reload checkpoints load.
- Settings: `tiling.default_layout`, `tiling.tag_layouts`, `column_count`, `master_fill`,
  `layout_cycle`, `nmaster = 0`. Keys: `Super+]` and `Super+[` for the next and previous layout.
- The bar shows the active layout as a small picture that the layout itself draws.
- Not done: `fullscreen` does
  not cover the bar; column count and fill have no keys and are not per workspace; no weights
  per window, least sizes, scripts, groups or tree.
- Checked: unit tests and invariants of the crate (0 to 9 windows, tiny and odd areas),
  headless end-to-end tests in `tests/layouts_e2e.rs`. Not confirmed on hardware.

### 2026-12-24, evening — Session 21 (branch `dev`)

| Work | Checked | Commits |
| :-- | :-- | :-- |
| Terminals pass `COLORTERM` on to the shell (`shpool_config`): `ls` printed no color in foot, as it does not know `TERM=foot` | full `verify.sh`; a real `shpool` in `shpool_environment`, seen failing without the change; mutants NOT RUN: only a list of names changed | `dev` |
| Voices after listening to them: CrispNarratorMale has another man and runs words together, PeppyCheerleader is higher and cuter, SugarDoll is gone; DryLabComputer stays as it is | tests of `trellis-speak` and `trellis-settings`; full `verify.sh`; both voices chosen by ear | `voice-tuning` |
| A click on the AI's name in the bar has the compositor open the chat, so `Super+Ctrl+Space` works whichever way the chat was opened first (it was ignored without a word after such a click); the AI is told the date and time with each message and takes no screenshot of the clock for it | full `verify.sh`; independent security review, nothing blocking; not yet used on the laptop | `chat-starter` |
| Pieces, steps 6 to 8 and 10: drawing, tray, notifications and lock are crates of their own (`trellis-draw`, `trellis-tray`, `trellis-notify`, `trellis-lock`), each with an example; a locker that is killed leaves the session locked; the bar's state has a source, so far only the supervisor. A package recipe for releases, `packaging/arch`, never built | full `verify.sh`; each new test seen failing once; the lock not yet tried with a real password or finger | `pieces` b12e125 |
| 3D printers in workshop chats (Klipper with Moonraker): look freely; upload, print, heat, move and settings each need a card; commands and temperatures are checked against a list and the printer's limits, and every call of a macro counts. Independent security review in four rounds, all blocking findings fixed | full `verify.sh` on `d3db020` and with this merge; no real printer yet | `workshop-printers` 361d35f |
| Voice profiles: ten built-in voices (nine since 2026-12-26) and `trellis-settings` with a voice page, a test box, sliders, undo; the same by command line. A chosen voice may also colour the AI's wording (off by default, one line of at most 300 characters; independent security review, no conditions) | full `verify.sh` on `016256b`; 38 breaks caught; not heard on the desktop yet | `voice-profiles-clean` 016256b |
| Pieces, steps 1 to 5: crate boundaries checked in `verify.sh`; the sandbox stands alone (44 to 16 crates); voice, launcher and preview window are features; shell 44 to 29 MB; portal backend named | full `verify.sh` on `4eb3cb0` | `pieces` 4eb3cb0 |
| Talking without the chat window: hold `Super+Ctrl+Space`, the answer is spoken and the bar shows what the AI does; profiles `quiet` (default), `standard`, `silent` in `[ai.workflow]`. Proposals last 5 minutes. Cards are approved only in the open panel, never by voice. Independent security review, no conditions | full `verify.sh` on `138dc29`; 11 breaks caught; not tried with a microphone | `quiet-talk` 138dc29 |
| Web lookups (`[ai.web] search`, off by default): the AI can have looked up what the user typed, with Claude Code's search, or open an address the user typed; afterwards that conversation has tighter limits. A new conversation is refused while another question is being answered. Independent security review in two rounds, all blocking findings fixed | full `verify.sh`; 25 breaks caught; no real search on the desktop yet | `web-lookup-dev` 08bdeec |
| README animation: `scripts/record-demo.sh ai` plays a storyboard (`crates/trellis-shell/examples/readme_demo`) in a headless desktop of its own and makes a GIF of the chat panel and `trellis-conjure` with real Claude; `--rehearse` uses a stand-in; without `ai` it records the other clips of the README, with made-up windows. Replies in a terminal break between words; the AI hears of covering windows only where they cover the widget | full `verify.sh`; 17 breaks caught; the frames looked at one by one | `aa882ee` |
| Floating layout (`Super+F`): windows move, resize, stack and keep their places; `Super+Shift+Space` floats one window and puts it back | full `verify.sh`; 15 breaks caught; not tried on hardware | `f919536` |
| The stay-awake cup is always on the bar: a click goes through the levels, a right click has levels, times, screen off and lock; stay-awake can end by itself (`trellis-awake on --for 1h`) | `bar-awake` be1623d |
| Windows move, resize and swap with Super and the mouse (new crate `trellis-pointer`); primary selection shared with X11; pointer lock, confinement and relative motion; `xdg-activation` without focus stealing; `cursor-shape` | `daily-input` 6a7242a |
| A provider ends with `trellis-ai` even when that is killed outright (before, it went on answering nobody and using quota); a short press of push-to-talk is told by the key events' own times; choosing to continue names the conversation. New tracker on the `handoff` branch | `late-tap` 7eefb84 |
| Idle conversations: the next question after 30 idle minutes starts a new conversation, said beforehand; Ctrl+O continues the old one, kept for 24 hours. "For this chat" ends with it. Independent security review; two rare mix-ups with a terminal starting a conversation at the same time are open | full `verify.sh` on `a2a2f29`; 29 of 31 breaks caught, the other two cover for each other; not tried on hardware | `5379186` to `a2a2f29` |
| Microphone tests: the CI failure of `2e8a302` was a flaw in the test (it counted other connections); letting go during a slow start is tested in every order now | full `verify.sh` | `a47c52d`, `6bf3e25` |
| Opening things elsewhere: documents outside the two folders, and foot, kitty, Dolphin and Gwenview in a folder, each with a card that can allow the same application and folder for the rest of the chat; synced folders ask every time. Independent security review, its two code findings fixed | full `verify.sh` on `fbe98c9`; 50 breaks caught; not tried on hardware | `2310807` to `a452324` |
| Workshop chats: `/workshop FOLDER` starts a separate chat with one project folder and a confined SolidCraft; overwriting, deleting and files that run by themselves need a card, old versions are kept. Two rounds of independent security review; its four low findings fixed. SolidCraft runs in a process namespace, because a child that ignores signals outlived the systemd scope | full `verify.sh` on `75fd52a`; real SolidCraft 0.72.0 in an isolated home; not tried on the desktop or with a real model | `45cce73`, `4c4233c`, `1b31261` |
| Opening documents: the AI opens text, PDF and pictures in `~/Projects` and `~/TrellisWorkspace` after the user agreed once; office files, formulas and remote pictures get a card each time; programs, scripts and macros are refused. Three rounds of independent security review, all findings fixed | full `verify.sh`; all breaks of the last round (28) caught; not tried on hardware | `c8be900` to `1d75d51` |
| Live AI settings: an open chat panel follows `[ai.actions]` and `[ai.voice]`, a card is withdrawn when commands are turned off, and the AI can say where commands are allowed | full `verify.sh`; 25 breaks caught | `9984e96` to `3b6f1ce` |
| Spoken units: `trellis-speak` says quantities as an engineer does (`0.4mm`, `±0.005"`, `N·m`, `1/4-20`), and leaves "5 in stock" alone | full `verify.sh`; 8 breaks caught; checked by ear | `cb1dd16`, `3b28ae6` |
| Push-to-talk: hold `Super+Ctrl+Space` (or `Ctrl+Space` in the panel), speak, let go. Recognised on this computer by whisper.cpp; nothing spoken approves a card or a memory. Two independent security reviews | full `verify.sh`; 118 of 121 breaks caught, three are second layers; works with a real microphone | `89934cf`, `fb0d06f` |
| Rare failures of `shm_upload_gles` were flaws in the tests, not stale pixels: two draws straddled a minute of the bar clock, and parallel tests closed the EGL display they share. `look_gles` had the second one too | full `verify.sh`; 760 clean runs; a broken partial upload is still caught | branch `fix-partial-upload` |
| Power menu: a short press of the power button or `Super+Escape` opens Lock, Sleep, Restart, Shut down, Log out | full `verify.sh`; 37 deliberate breaks caught; not tried on hardware | `2b8bd98`, merge `a6671f2` |
| Widgets out of the way: `Super+Shift+W` hides and restores them all, floating ones leave for a window that covers the screen; timers survive the lock and a failed notification | full `verify.sh`; 31 breaks caught | `6c5e559`, `eb72571` |
| Fullscreen windows: `Super+Shift+F` and requests of Wayland and X11 apps. The focused window decides what covers the screen; bar and floated widgets go below, cards, overlays and menus stay above | full `verify.sh`; 24 of 25 breaks caught, one has no visible effect | `0d45bee`, `77f5f19` |
| Terminal commands: the AI proposes one, a card shows the exact command and folder, and only a click on Run or `Ctrl+Enter` runs it. Two independent security reviews, their findings fixed | full `verify.sh`; deliberate breaks caught, but for one whose rule a second check now enforces as well | `06bcd62`, `7fbf7bd`, merge `73c598b` |
| Widgets used inside the drawer; timers that notify after it closed (`alert_at`); locked sessions refuse the AI's widget tools; reviewed | full `verify.sh`; 32 breaks caught | `45809b1`, `6fb7bbf`, merge `fab29ec` |
| Tools drawer rebuilt: a widget is in the user's tools or not, and on the screen or not; live previews, Recently closed, Deleted with a day to undo; the AI cannot keep, float or delete. The old volume and power buttons are gone (the bar and keys have them). Independent security review, its findings fixed | full `verify.sh`; 57 breaks caught; upgrade and downgrade tried on a copy of a real archive | `f21ab1c`, `ae372a3`, merge `684e8f0` |
| Small fixes: the bar sleeps until something changes (headless: 154 wake-ups in 4 s before, 0 after), dark tray icons are lightened, started commands are reaped, logind learns about the lock | full `verify.sh`; 10 breaks caught | `4dbbd62` to `ed749df`, merge `d214bf4` |
| Memory in the chat panel: `Ctrl+Enter` accepts a waiting entry, or shares a local one after a second press; independent security review, its findings fixed | full `verify.sh`; 91 of 92 breaks caught, one does not compile | `5c92a1a`, `3d2ff1d`, `f1cd33a` |
| AI memory: written only from the user's own typed words or the command, with labels and a review list | full `verify.sh`; 59 of 60 breaks caught, one does not compile | `948476d`, merge `1b05a46` |
| Smoother voice in `trellis-speak`: no gaps inside sentences, but speech starts later | full `verify.sh`; 11 breaks caught; approved by ear on the laptop | `e157658` |

`cargo mutants`, 2026-12-25, for the merge to `main`: `terminal_command.rs`, `confirm.rs`, `power_menu.rs`,
`clock.rs` and `ai_memory_config.rs` in `trellis-proto` (101) and `workspace/fullscreen.rs` in `trellis-comp` (28).
No defect found; 12 changes had survived, and new tests catch them all. NOT RUN on the other files of this
session: one change in `trellis-comp` takes over a minute on this laptop.

Miri, 2026-12-25, on `658f4f1`: no undefined behaviour. `trellis-proto`: 139 of 145 tests, 6 stopped after
5 minutes. `trellis-comp` (`workspace`, `tags`, `layout`, `rules`, `privacy`, `power_losses`, `power_button`,
`shm_store`): 99 of 101, one stopped after 5 minutes, one calls `kill`, which Miri does not support. Run it with
`cargo miri nextest run -j2`: one test after the other takes hours.

### 2026-12-24 — Session 20 (branch `dev`: documentation before the merge to `main`)

- README rewritten for newcomers. Settings moved to [`docs/CONFIGURATION.md`](./docs/CONFIGURATION.md), checked against the code. New: one table of key bindings, and a section on security and privacy.
- STATUS shortened: open problems and "not run" notes from all sessions collected above, full entries moved to the archive.
- ROADMAP with the agreed order; ARCHITECTURE corrected where the code had moved on.
- Hardware results of the day added above.
- Personal paths and private project names removed from documentation and test data.

### 2026-12-23 and 24 — Session 19 (branch `dev`)

| Work | Commits |
| :-- | :-- |
| Touchpad scrolls are ended with `axis_stop` and wheel steps are passed on (Firefox stopped scrolling on hardware; not yet confirmed there) | `fix(comp): end touchpad scrolls` |
| Conjure: widgets the AI makes from a sentence, as sandboxed Rhai scripts; independent security review, its three must-fix findings fixed. Later: pausing by total running time, a watchdog, a permanent mark on floating AI widgets, `read_widget` in the rate limit and log, a blackout that begins during a tool call. First widget conjured with Claude on the laptop on 2026-12-24 | `trellis-conjure` |
| Security: Gemini is chat only; the Workshop worker is caged, gets no window titles, and pictures only where allowed; Claude runs with unknown tools are stopped; a stopped worker's commits never reach the project | `ai-step0` |
| Video no longer freezes: a frame request without a new buffer is answered without a redraw (hardware: 46 fps shown instead of 30, longest gap 100 ms instead of 850, under build load) | `bda5ebc` |
| Cheaper redraws: only damaged parts of `wl_shm` buffers are copied and uploaded, wake-ups instead of a 16 ms timer, `TRELLIS_PERF_LOG` | `434539e` |
| Day and night wallpaper and colours | `a319dfa` |
| Notifications, volume and brightness overlay | `a36843e` |
| Resident voice `trellis-speak` | `dbe5728` |
| Bar icons and tooltips | `11ca289` |
| Look and motion: corners, shadows, borders, animations | `89642c7`, `fcffa2a` |
| Chat panel, event stream, spoken replies | `37d94b2` |
| AI desktop actions, `trellis-ai log` and `undo` | `5173d59`, `676ed12` |
| AI providers with a fallback chain; tool lockdown for Claude | see the archive |
| Stay-awake, dark screen, battery limit | `8e3a6ef`, `6dce520` |
| System tray; startup programs and polkit agent; terminals that survive a reload | `bd80ff9`, `df8b8c0`, `d04e6c8` (review fixes) |
| Themed bemenu launcher and layer-shell placement | `a4edd57` |
| Layout transactions | `74924a8`, `42f13e9` |
| Media keys, screen power, fingerprint fixes, real fonts | `1298bb2` (fonts) |
| Screen capture and `trellis-shot` | see the archive |
| Workshop, note popup, pictures, unsorted remarks | `bd944ba`, `3f64de5` |
| `trellis-mcp`, `trellis-client`, CI | `d024524`, `0fd340c` |
