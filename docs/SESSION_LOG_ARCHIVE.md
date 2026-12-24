# Trellis Desktop — Session Log Archive

Older entries moved out of [`STATUS.md`](../STATUS.md) to keep it cheap to read (see AGENTS.md
§3). Newest first. They are kept as they were written, so they describe the state on their date:
file names, numbers and "not verified" notes may since have changed. What is still open is
collected in STATUS.md. The [list of work completed up to Session 18](#completed-up-to-session-18)
is at the end.

---

### 2026-12-23 — Session 19 (Branch `dev`: Milestone 7 part 2 — `trellis-mcp`, `trellis-client`, window PIDs; Workshop started)
- **Author:** Claude (Opus 5.5) + User.
- **Direction from the user:** build toward a co-developer that is always present: commentary while playing or working becomes background fixes in the right project, and suggestions come only on request. Projects are discovered from the window's process, never from hardcoded titles.
- **Delivered:**
  1. **`crates/trellis-mcp`:** an MCP stdio client.
     - Protocol: MCP `2026-07-28` (`server/discover`, `_meta` on every request, no client capabilities) with the spec's probe-then-fallback to the `2025-*` `initialize` handshake. Bounded line reads, pagination caps, and server requests refused (`ping` answered).
     - Configuration: `mcp.toml` (with `deny_unknown_fields`) and a per-tool `allow`/`confirm`/`deny` policy; `readOnlyHint` only sets the default.
     - Sandboxing: every server runs inside `trellis-sandbox` with only its grants, a scratch `HOME`, and no supervisor socket. Shutdown closes stdin, then sends `SIGTERM`, then `SIGKILL`.
     - The `trellis-mcp` CLI refuses to start anything during Privacy Blackout.
  2. **`crates/trellis-client`:** a one-shot supervisor query (`query`, `require_clear`, `focused_window`). It fails closed on every error except a missing socket (no session).
  3. **Protocol 0.1.1:** `WindowSummary.pid` (an optional, wire-compatible field); `trellis-comp` fills it from the Wayland client credentials or `_NET_WM_PID`.
  4. **`trellis-sandbox`:** a new escape test showing that another process's `/proc/<pid>/{environ,maps}` and its `fd/*`, `cwd` and `exe` links are denied, while `/proc/self` stays readable.
- **Verification:** `./scripts/verify.sh` exit 0. Deliberate breakage of sampling refusal, the no-fallback-after-`-32022` rule, the blackout gate and network grants each failed the suite. `cargo mutants` on `trellis-mcp` before the test rework: 93 caught, 34 missed. Most misses came from CLI tests that skipped when the real launcher was absent; they now use a pass-through launcher and always run.
- **Commits:** `d024524` trellis-mcp + trellis-client + protocol 0.1.1 window PIDs + `/proc` escape test.
- **`crates/trellis-workshop` (co-developer loop, part 1):**
  - `note` files a remark against the project found from the window's process tree. The evidence, in order: executable, working directory, open files, command-line paths, then learned per-`app_id` answers. No titles and no per-project configuration.
  - `run` batches remarks into Claude Code headless (`--print --output-format json`, resumable `--session-id`/`--resume`) in a per-project worktree on `workshop/<date>-<time>`. Git commits decide "fixed".
  - Privacy Blackout blocks capture and stops a running batch, keeping its notes queued.
  - Verification:
    - End-to-end tests with a real running process, a fake supervisor and a fake `claude`.
    - Four deliberate breaks were each caught: always-fixed, working in the user's checkout, ignoring blackout, ignoring the executable.
    - A real Claude Code smoke run (Haiku, scratch repo) turned "teh should be the" into a commit on the workshop branch.
- **CI:** `.github/workflows/ci.yml` runs `./scripts/verify.sh --online` on every push and pull request (ubuntu-24.04 runner, not containerized, because Docker's seccomp profile can block the Landlock syscalls).
- **Commits:** `bd944ba` trellis-workshop; `0fd340c` GitHub Actions CI.
- **`Super+N` quick-note popup** (agent branch, merged):
  - `Super+N` opens a small `trellis-note` window (`wl_shm` + SCTK, like the lock screen) that runs `trellis-workshop note --window-id <ID> -- <TEXT>`. The window id and title are captured at the keypress, before the popup takes focus.
  - The popup is refused during Privacy Blackout, and an open one closes when blackout begins.
  - Closing any focused window now returns focus to the most recently focused one (dwl-style focus stack), so the game regains focus.
  - Override with `$TRELLIS_WORKSHOP_CMD` or `[workshop] note_command`.
  - Verification: headless end-to-end tests run the real shell binary; seven deliberate breaks were each caught; `resolve_keybind` mutants 34/34.
  - Known gaps: no key repeat or paste, uppercase-only pixel font.
- **Screen capture, the assistant's "eyes"** (agent branch, merged):
  - `ext-image-copy-capture-v1` + `ext-image-capture-source-v1` + `ext-foreign-toplevel-list-v1`, hand-written on `wayland-protocols` because Smithay 0.7 lacks them.
  - The globals are visible only to clients of a separate `0600` socket, `$XDG_RUNTIME_DIR/trellis-capture-$WAYLAND_DISPLAY`. That keeps out Flatpak apps, XWayland and sandboxed helpers; any unsandboxed process of the same user can still capture, as on niri, sway and COSMIC.
  - Refused during Privacy Blackout and while locked; running sessions stop when either begins.
  - `trellis-shot` CLI: focused window by default, or `--window <id>` / `--output <name>`, PNG output.
  - Verification:
    - 17 headless end-to-end tests with exact pixel checks; five deliberate breaks were each caught.
    - Mutants: `capture.rs` 62/62 after follow-ups, `proto::capture` 28/28. In `capture_protocol.rs`, 4 survivors remain: the XWayland branch, and a bit-shift that only matters after 136 years of uptime.
  - **The DRM/GPU capture path is untested on hardware.**
  - `trellis-comp --headless --capture-socket` turns the capture socket on outside a real session. With it, the binaries built for the package took a full 1920x1080 PNG of a private headless desktop. The normal Wayland socket was refused with "not offered screen capture".
- **First live Trellis session (hardware), 2026-12-23:** session, supervisor, shell, capture socket and `Super+N` all came up on `r114`. Two bugs found:
  1. **GPU captures were upside down.** Smithay's `GlesMapping::flipped()` is always `true` ("already flipped compared to a lower-left origin"), but `read_back` reversed rows when it was `true`. Now a pure `rows_top_first` helper with tests pins the meaning; the old condition is caught. Headless capture tests never hit the GPU path.
  2. **A refused note vanished silently.** The popup fired `trellis-workshop note` and closed. In a terminal sitting in `~` the workshop refused ("cannot tell which project"), and the error went to `/dev/null`. Now `run_workshop_note` waits up to 5 s for the verdict; on refusal the popup stays open with the reason and the text. Treating a refusal as accepted is caught by the tests.
  - Follow-up, **unsorted remarks**: a remark with no identifiable project is kept in `unsorted/` instead of refused.
    - `trellis-workshop assign <PROJECT> [IDs] [--remember]` files it; remembering the app is opt-in, so terminals are never misfiled. `status` lists unsorted remarks first.
    - The end-to-end test covers kept, assigned, opt-in learning and refused ids. Two deliberate breaks were each caught: the unsorted copy left behind, and always remembering.
- **Real fonts in the shell** (agent, 1298bb2): the bar, note popup and lock screen draw anti-aliased, kerned, normal-case text at the output's scale (`text.rs`: skrifa + harfrust + vello_cpu, already in the tree via egui), fonts from fontconfig, pixel font only as a fallback. Bar: rounded focused-tag pill, padding, muted secondary segments. Bundled OFL Noto subset for tests; 18 breaks caught. The user's `bar.font_family = "monospace"` keeps a mono bar until changed.
- **Cheaper redraws:** only the damaged rows of a `wl_shm` buffer are copied and uploaded (one 20x40 cell: 3,200 bytes instead of 11.7 MB), the 16 ms polling timer is replaced by wake-ups on file descriptors with a 250 ms idle tick, and hidden windows cause no redraw. `TRELLIS_PERF_LOG=1` logs counters every 10 s.
  - Run on the real GPU and DRM loop on 2026-12-24 (numbers in STATUS.md); Miri and mutants NOT RUN. One break is still uncaught (pending layout transactions in `frame_pacing.rs`).
- **Tools drawer placement:** its frame was 680 px wide around a 380 px panel, so wallpaper showed beside it. The frame is now the panel's size plus borders. Open: other clients whose toolkit ignores the size it is told can still leave a gap.
- **Day and night wallpaper:** `[theme] wallpaper_night` replaces `wallpaper` between sunset and sunrise, worked out offline from the time zone, with a slow crossfade. Not yet seen on hardware.
- **Notifications and on-screen display:** Trellis owns `org.freedesktop.Notifications` when the name is free: cards, a bell with history and do-not-disturb, and an overlay for volume, mute and brightness (`[notifications]`). Nothing is shown while locked; 3 open per sender; only the sender can replace or close its card.
  - Security review: merge with fixes, all made. 43 deliberate breaks, all caught. Mutants NOT RUN (heat). Not yet run on hardware or the live session bus.
  - Missing: sounds, SVG icons, inline reply; history is lost when the shell restarts.
- **Faster spoken replies** (dbe5728): `trellis-speak` keeps the cadenzia voice loaded and the panel sends it each sentence as it completes. About 0.7 s from a finished sentence to sound (was 2.5 to 5.6 s after the whole reply). It shares `say.conf` and `lexicon.tsv` with `trellis-say`, and exits after 5 idle minutes (about 300 MB while loaded). 15 deliberate breaks, one needed a new test. Not yet heard through speakers.
- **Review fixes for the tray, session and Workshop** (bd80ff9, df8b8c0, d04e6c8): all ten findings fixed, 44 of 45 deliberate breaks caught (the survivor is a flush worth about 50 ms).
  - Terminal programs from the launcher or the AI run in a shpool session (`trellis-comp --run-in-terminal`), so they survive a reload. `trellis-reload` refuses with exit code 3 and names what would be lost; `--force`, or Super+Ctrl+R twice, goes ahead.
  - Autostarted apps run in scopes that stop at logout, not on a reload. Logout and cold login are not yet tried on hardware.
- **Borders no longer cover window content** (fcffa2a): clients get their tile minus the border, for drawing, input, menus, X11 and window captures; a window covering the whole output keeps its full size. The rule lives in `wayland_headless/content.rs`. 13 deliberate breaks caught. Not yet run on the real GPU.
- **Bar icons** (11ca289): volume, battery, power profile, stay-awake and AI are drawn as icons with hover tooltips; `[bar] style = "icons" | "text" | "icons_and_text"`. Layer surfaces' input regions are now honoured, so clicks pass through tooltips. 12 of 13 deliberate breaks caught; the survivor removed a redundant line. Mutants NOT RUN (heat).
- **Chat panel, second round** (review findings and first use): a click gives a window the keyboard while the panel stays open; the compositor takes the keyboard back from a hung panel; a failed ask no longer drops the conversation; layout is cached and drawn at up to 15 fps while streaming; the panel hides before the screen locks.
- **AI action follow-ups:** X11 windows are matched to their process through the X server (some could take the focus); an invalid config makes the AI read-only until it is fixed; only visible windows can be closed. The remaining deliberate breaks are still to run.
- **Stay-awake follow-ups** (6dce520): a wake no longer shows the desktop before the lock it should arrive with; clicks right after a wake are swallowed; stuck battery reads are given up.
- **Look and motion:** rounded anti-aliased corners that clip content, soft shadows on floating windows, accent borders, a gradient backdrop or `[theme] wallpaper`, and short eased transitions (open, close, move, tag switch; `animations = false` for none). Locking stays immediate. New defaults: gaps 8/10, radius 10, shadow 28, 160 ms.
  - The CPU and GLES paths draw from one ordered `scene()`; the base frame is uploaded again only when it really changed.
  - 20 deliberate breaks: 19 caught, 1 survived (test strengthened, now caught). GLES is compared with the CPU path on software EGL only; dmabuf windows and the real GPU are not covered by tests.
  - Known: popups don't follow a window while it animates; click order between floating X11 and Wayland windows can differ from paint order (older bug). Next: the damage-tracking plan, since every change still redraws the whole screen.
- **Stay-awake part 2** (8e3a6ef): the screen can go dark while stay-awake is on and wakes unlocked (locked when it is off); the waking key is swallowed. On battery it warns at 15% and lets the laptop sleep again at 10%. The sleep block is held across a reload, so a closed lid no longer suspends mid-reload.
  - Security review: merge as is. Follow-ups open: a wake can show the desktop briefly before the lock it should arrive with; swallow button presses for about 300 ms after a wake; raise the reload helper's hold to about 45 s; give up on a stuck battery read.
  - On hardware (2026-12-23): `systemd-inhibit --list` sampled 5 times a second across a full reload always showed the block, and the user confirmed the dark screen. Upgrading from an older build drops the level once.
- **AI desktop actions** (5173d59, 676ed12): with `[ai.actions]` (all groups but `close` by default, `allow = []` for read-only) the AI can focus, move and arrange windows, switch tags, open installed apps, and set volume and brightness. No typing, clicking, commands or file access.
  - Actions run without a confirmation. Bounds: supervisor and compositor both check, 20 requests per 10 s and 3 launches per 30 s, refused while locked or blacked out, logged under `$XDG_STATE_HOME/trellis/audit/` (`trellis-ai log`, `trellis-ai undo`). Gemini stays read-only until tested for real.
  - Windows the AI opens never take focus from another app's window; `set_volume` never touches mute.
  - Security review: ship with fixes, all made. 16 of 78 deliberate breaks run: 11 caught, 5 survived (tests added). The remaining 62, including those for the review fixes, are running after the merge; mutants NOT RUN (heat).
  - Open: an invalid hot-reloaded config keeps the older, looser list; `request_close` reaches hidden windows; window ids after a compositor restart; no X11 test of the focus rule.
- **Bar AI label:** it always said "AI offline" because nothing ever set the state. The supervisor now names the first configured provider that is installed (`AI Claude`, `AI Gemini`, `AI local`); it does not check sign-in, quota or whether the local server runs.
- **AI chat panel** (`trellis-shell --chat`, `Super+Space`): streamed replies through `trellis-ai ask --events`, optional spoken replies (`[ai.voice]`). `trellis-ai` retries a lost conversation once and stops on lock or blackout. Headless e2e with fake providers only (7 panel tests); 1 of 34 prepared breaks run so far; mutants NOT RUN (heat). Real Claude streaming through `ask --events` checked 2026-12-23.
- **AI tool lockdown:** the Claude provider offered file reading together with web access, so text on the screen could steer it into leaking a file. It now gets only the desktop tools (`--tools ""` and no user settings; the real CLI reports 0 built-in tools, was 23). Gemini also denies `read_url(*)`. Still open: Gemini's deny list is empty if the global `mcp_config.json` does not parse (fix is on the desktop-actions branch).
- **`[session] keep_terminals_on_logout`** (default false): logout ended every `trellis-*` shpool session, so a logout would have closed running Claude sessions even with lingering on. When true, they are left running and the next login reattaches them. The logout step itself has no automated test (`shpool kill` would act on the host's real sessions).
- **System tray** (`tray` bar module): StatusNotifierItem host, plus the watcher when nobody else owns `org.kde.StatusNotifierWatcher`. Left click activates, middle is secondary, right opens the app's dbusmenu in an overlay layer surface (submenus, checks, separators, keyboard).
  - A custom `[bar] modules` list must include `"tray"`. nm-applet needs `--indicator`.
  - Not done: SVG icons (shows the app's initial), tooltips, menu icons and shortcuts, `org.freedesktop` watcher name. A hung app can stall tray updates up to 2 s per call.
  - 19 deliberate breaks caught; cargo mutants not run (heat). **Seen on hardware 2026-12-23:** the nm-applet icon registers, draws and disappears on exit; menus and clicks not yet tried. Possible race: apps autostarted before the watcher exists.
- **Bar volume stuck** (hardware report: volume changes not shown): `pw-dump --monitor` resends only the changed entries of a metadata object, and the tracker replaced the whole object, forgetting `default.audio.sink` and reporting another sink (100%). Entries are now merged (`keep_unmentioned_metadata`). **Verified on hardware 2026-12-23:** the bar followed 80% → 35% → 80%, including after a metadata change.
- **Startup programs, polkit agent, desktop identity:** `trellis-comp --session` (it outlives reloads) runs XDG autostart (`~/.config/autostart` overrides `/etc/xdg/autostart`; Hidden, X-GNOME-Autostart-enabled, OnlyShowIn/NotShowIn against `Trellis` (case-insensitive), TryExec), then `[[autostart]]`, once per login after the compositor is ready.
  - Each app runs in a systemd user scope `app-trellis-<AppID>-<hex>.scope`; logs via `journalctl --user -u 'app-trellis-*'`.
  - Reload rule: alive apps are left alone. Apps that died with the old compositor restart once. User-quit or crashed apps never restart, except the polkit agent. Three quick exits means give up.
  - `[session] xdg_autostart`, `autostart_skip`, `polkit_agent` (KDE agent default; falls back to polkit-gnome, lxqt, mate). `XDG_CURRENT_DESKTOP=Trellis` and related variables are pushed to systemd and D-Bus.
  - Fixed: the wrapper's Wayland socket leaked into children.
  - `trellis-session autostart --dry-run` prints the plan. Not yet verified on hardware; needs a fresh login.
- **Super+R launcher is now themed bemenu** (via `j4-dmenu-desktop`, usage-ranked, wrapped by `trellis-shell --exec-app` so Chromium and Brave keep their Wayland and keyring flags). `[launcher] command`/`lines`/`position`; falls back to the foot TUI if the tools are missing.
  - It needed real layer-shell support: placement from anchors, margins and zones; background/bottom drawn under windows and top/overlay above (CPU and GPU); pointer hit-testing; exclusive keyboard focus for the newest top/overlay surface, given back on destroy or unmap. The bar keeps its own path.
  - `on_demand` keyboard interactivity is not implemented. cargo mutants not yet run on `layer_geometry.rs` and `launcher.rs`. **Verified on hardware 2026-12-23:** "Perfect launcher."
- **Stay awake** (`trellis-awake on|sleep|off|toggle|toggle-sleep|status`; Super+Shift+A idle level, Super+Ctrl+A sleep level; bar shows "Awake", "Awake: no sleep" or "Awake (app)"; `[privacy] stay_awake_default`).
  - Apps can request it with `zwp_idle_inhibit_manager_v1`, counted while their window is shown on a selected tag: no idle lock, no idle screen-off, no ext-idle-notify "idled".
  - The sleep level holds a logind `block` inhibitor for `sleep:idle:handle-lid-switch`: a zbus fd on a worker thread, released on off, logout or exit, retried every 30 s if refused.
  - Survives reload; lock and blackout don't end it. **Verified on hardware 2026-12-23:** `trellis-awake sleep` → logind lists "Trellis … sleep:idle:handle-lid-switch … block"; status "sleep inhibitor: held".
  - cargo mutants on trellis-comp `stay_awake.rs` is partial: 7 of 40 missed when the 50 min cap hit, among them `set_blocker` (covered only by e2e) and the `&&`→`||` guard in `set_wanted`.
- **Close flash fixed** (hardware report: "flash to the default window on close"): foot commits a null buffer, then destroys the toplevel. The null commit dropped the buffer but kept the window tiled, so the base frame drew its card with nothing on it, and no ghost could be made at destroy. A null-buffer commit now unmaps: last frame → ghost, window leaves the layout, transaction starts, and the next initial commit maps it again (`unmap_toplevel_on_null_buffer`). **Verified on hardware 2026-12-23:** "close flash is gone".
- **AI providers with a fallback chain** (`trellis-ai`): Claude Code, Gemini via `agy`, and local llama.cpp, behind one `Provider` trait.
  - `[ai] providers = [...]` sets the order. A provider is skipped only if it's unavailable *before* it replies (missing program, refused endpoint, auth or quota error). `ask --provider NAME` overrides the chain.
  - Blackout is checked before every attempt (exit 3).
  - Gemini runs read-only: per-run `--settings` allows only the two trellis tools, denies commands, writes, URLs and the user's other MCP servers, and uses `--mode plan`.
  - Local: an OpenAI tool-call loop over the desktop MCP server; screenshots are sent only if `/props` reports vision.
  - Not verified live: agy actually calling a trellis tool, and a real llama-server.
- **After a lid-close suspend** (hardware report):
  - "Volume keys dead" was a muted sink: the keys ran `wpctl` (seen with strace) but volume up doesn't unmute. Volume up/down now also unmute (`MediaKey::also`), as GNOME and KDE do.
  - The fingerprint reader answers "transfer timed out" after resume until USB-reset. Host fix outside the repo: `/etc/systemd/system/elan-fprint-reset.service` runs `usbreset 04f3:0c4c` after suspend, hibernate, hybrid-sleep and suspend-then-hibernate. Verified: timed out before the reset, matched after.
- **Layout transactions for tiled windows** (agent, 74924a8 + 42f13e9), sway-style:
  - Resized tiles keep drawing their previous buffer at the previous geometry, and a closed tile leaves a snapshot.
  - Everything changes in one frame once each window acks its configure serial (X11: commits the new size when growing), or after `LAYOUT_TRANSACTION_TIMEOUT` = 200 ms.
  - Fails closed: commits at once on lock, blackout or output resize.
  - Code: pure `transaction.rs`, plus `layout_txn.rs` glue.
  - Tests: real-client exact-pixel e2e (close, open, timeout, lock, blackout, floating) and an X11 ghost test; mutants 34/36 viable caught, both missed now covered.
  - Not verified until a live session: the DRM/dmabuf path.
  - `trellis-desktop-mcp --capture-timeout-ms` (default 3000): the AI e2e test flaked in the release `makepkg` check, where a CPU capture took over 3 s; the test now allows 30 s.
  - Merge fix: the e2e timeout test's "before the deadline" check flaked under full-suite load (the 1 s window had already passed). It now asserts only when observed inside the window; the exact deadline stays pinned by the pure unit test.
- **Fingerprint: choose the unlock finger; brightness down fixed** (hardware report):
  - The ELAN Match-on-Chip reader cannot search all stored prints, so fprintd's "any finger" checked only the first enrolled one (left ring) and every other finger was "not recognized". New `[privacy] fingerprint_finger` (validated against fprintd's ten names) is passed as `fprintd-verify -f`; verified live, right index matched.
  - Brightness down did nothing: `brightnessctl -n 1%` reads `1%` as the command because `-n` takes an optional, attached value. Now `--min-value=1%`, pinned exactly in the test.
- **Volume, brightness and media keys; screens power off** (hardware report):
  - `media_keys.rs`: evdev `KEY_MUTE`/`VOLUME*`/`MICMUTE`/`BRIGHTNESS*`/`PLAYPAUSE`/`NEXTSONG`/`PREVIOUSSONG`/`STOPCD` run `wpctl` (5% steps, capped at 100%), `brightnessctl` (through logind, never below 1%) and `playerctl`. Handled before chords and clients, swallowed on release, working while locked.
  - `screen_power.rs`: DPMS off after `[privacy] screen_off_locked_secs` (default 30) idle on the lock screen, and opt-in `screen_off_idle_secs` while unlocked; any input wakes. DRM: `DrmSurface::clear` / `reset_state` + `reset_buffers`; no rendering while dark.
  - Breaks caught: brightness can reach black; lock and idle timeouts swapped.
  - Not verified until a live session: the DPMS calls themselves.
- **Fingerprint unlock survives fprintd crashes** (hardware report): the ELAN `04f3:0c4c` reader's libfprint (`libfprint-elanmoc2-git`) crashes `fprintd` on a mismatch (`free(): invalid pointer`, 2 core dumps today). The next `fprintd-verify` failed at once, and the lock screen read that as "no fingerprint support" and stopped listening. Now only a definite "unavailable" answer or a missing `fprintd-verify` stops it. A fast failure shows "Fingerprint reader restarting..." and retries after 1, 2, 4, 8, then every 10 s. Pure decision `pam::fprint_next`; the old give-up behaviour is caught. The driver crash itself is upstream; repo `libfprint` 1.94.100 claims the sensor with `elanmoc`, which would mean re-enrolling.
- **Remarks carry a picture** (agent, 3f64de5): `trellis-workshop note` captures the window (2 s cap) and stores a PNG beside the note; the worker's brief names it and `--add-dir` lets Claude read it. Blackout re-checked after capture; `[worker] attach_screenshots` (default on); at most 20 MiB a picture, newest 20 finished pictures kept per project. Real-compositor tests; 11 breaks caught. Not yet tried with the real Claude Code.
- **AI loop, first slice (`crates/trellis-ai`):**
  - `trellis-ai ask …` streams a reply from Claude Code run headless; `trellis-ai new` starts a fresh conversation.
  - `trellis-desktop-mcp` serves the desktop over MCP: read-only `desktop_state` and `screenshot`, answering both protocol eras.
  - Verified live: Claude listed the open windows and saw the screen.
  - Tests: 16 unit tests, plus a real-compositor e2e (screen capture scaled 2560x1600 to 1568x980, a missing window, blackout refusal without a supervisor). Three breaks were caught: no scaling, user MCP servers not excluded, a missing supervisor blocking screenshots.
  - Fixed along the way: `trellis-shot`, the note popup and the lock screen treated `WouldBlock` after a ready poll as fatal. Live window captures failed 3/3 before and passed 3/3 after; the lock screen could have closed at random. Shared helper: `trellis_shell::wayland_connect::read_ready`.
  - Next: provider choice with fallback (Claude, Gemini, local llama.cpp), a chat panel, voice, action tools.
- **Popup says when a note went to unsorted:** `trellis-workshop note` starts its stdout with `kept as unsorted` (the `UNSORTED_MARKER` contract). The popup shows "NO PROJECT FOUND: KEPT AS UNSORTED" in the accent colour for 1.5 s, then closes; Enter during the notice does not resend. The break "unsorted treated as queued" is caught.
- **Flicker and missing content with `Super+N` over foot** (agent, hardware report): every new `xdg_toplevel` was mapped at `get_toplevel`, before its `app_id`, so the floating note popup was tiled for one request. Each tiled window got a shrink then a restore `configure`, and foot passed both to its pty: two `SIGWINCH`s, so full-screen TUIs like Claude Code redrew at the wrong width and lost content.
  - Fix `66225f2`: windows are mapped at their initial commit, as in dwl and niri, so rules see the `app_id`. Rule-floated windows are centred at map.
  - Fix `c78a871`: configures go only to windows whose size or states changed (`send_pending_configure`).
  - Verification: real foot with `WAYLAND_DEBUG` confirmed the double configure; `floating_over_tiled_e2e.rs` uses a foot-like double-buffered partial-damage client with exact pixel checks. Five deliberate breaks were each caught; mutants 5/5 on the centring.
  - Side effect: `tag`, `sticky` and `scratchpad` rules now apply to Wayland apps at map; before, only `floating` worked, through the late path.
  - Not yet: layout transactions for tiled open and close (smaller effect).
- **Health loop: one line reader.** `trellis_proto::line_reader::BoundedLineReader` (feature `tokio`), the supervisor's cancel-safe, size-capped reader, replaces the shell's and `trellis-mcp`'s copies (`7a9a79e`).
  - The MCP client is now cancel-safe under its request timeouts.
  - Helper stderr no longer buffers the rest of an oversized line without limit, and a long line is reported once instead of once per chunk.
  - Two deliberate breaks were each caught: one byte over the cap, and dropping partial data between reads.
- **Health loop: one Wayland connect.** `trellis_shell::wayland_connect` serves the bar, lock screen and note popup (`bad31da`).
- **Health loop: shared XDG paths.**
  - New `trellis_proto::xdg` (`BaseDir`, `base_dir`, `trellis_path`, plus pure `*_from` variants for tests) replaces hand-rolled copies in `trellis-mcp`, `trellis-workshop` (config and store), `trellis-sandbox`, `trellis-supervisor` and `trellis-rescue-tui`.
  - The copies disagreed. Now a relative or empty `XDG_*` value is always ignored, as the spec requires (the supervisor and rescue TUI used to accept one), and `HOME` must be absolute.
  - Follow-up: the compositor (`runtime_config.rs`) and shell (`drawer.rs`, `lock_screen.rs`, `safe_shell.rs`) copies now use it too. No hand-rolled `XDG_*_HOME` lookups remain.
- **First CI run found two real test bugs:**
  1. Ubuntu's `dash` `echo` expands `\n`, which split the fake Claude's JSON. Fake replies now use `printf '%s\n'`.
  2. A latent `ETXTBSY` race when a test writes and then runs a script while other test threads fork.
  - The fix for (2) is the new dev-only crate `crates/trellis-test-support` (`install_executable`, `install_file`). The bytes are piped to `install(1)`, so the test process never opens the file for writing. A first version that wrote a staging file in-process still raced (about 7 failures in 8 stress runs); the piped version passed 20 of 20. The stress test reproduces the race with a plain in-process write.
  - It is now used by the `trellis-mcp`, `trellis-supervisor` and `trellis-workshop` tests.
  - The runner kernel reports Landlock ABI 8 (`fully_enforced=false resolve_unix=false`), and the sandbox suite passes there.

### 2026-12-23 — Session 18 (Branch `dev`: Milestone 7 part 1 — AI/MCP Helper Sandbox & Role-by-Connection)
- **Author:** Claude (Opus 5.5) + User.
- **Why:** the supervisor only checked a privileged `Hello` against `/proc/<pid>/exe`, which any same-UID process defeats. No IPC check can fix that for unsandboxed code, so the boundary moved: model-written helpers run sandboxed and get a connection whose role the supervisor assigns.
- **Delivered:**
  1. **`crates/trellis-sandbox`** (new crate + `trellis-sandbox-exec` binary): policy validation, Landlock (`ResolveUnix` on ABI ≥ 9; host reports ABI 11), seccomp (incl. x32 guard; the zen kernel has `CONFIG_X86_X32_ABI=y` and the unsandboxed x32 control call succeeds), descriptor handoff and sealing, versioned launcher contract, scrubbed env, no core dumps.
  2. **`trellis-supervisor`:** `server::ConnectionBinding::{Public, Assigned}` + `check_role_claim` + `serve_assigned_connection`; `helpers::{HelperLauncher, HelperSpec, HelperError}`; `role_verify.rs` docs point at the new boundary.
  3. **Docs & packaging:** `ATTRIBUTION.md` Milestone 7 survey, `ARCHITECTURE.md` §3.7/§3.9, README status table + core idea 3, ROADMAP Phase 3, both PKGBUILDs install `trellis-sandbox-exec`.
- **Verification:** `./scripts/verify.sh` exit 0 (fmt, clippy `-D warnings` all targets+features, 280+ tests, rustdoc `-D warnings`). `trellis-sandbox` escape tests (13) each run an unsandboxed control first; deliberately breaking the x32 guard, descriptor sealing, signal scoping, assigned-role matching and pre-`Hello` role assignment each failed the suite. `cargo mutants` on `trellis-sandbox` (`policy`, `args`, `seccomp`, `enforce`, `handoff`, `lib`): **84 caught, 1 missed** (the `cfg(not(target_arch = "x86_64"))` stub, never compiled here), 27 unviable. `cargo mutants` on the new `trellis-supervisor` helper/role code: **20 caught, 0 missed**, 7 unviable. Miri NOT RUN: the new `unsafe` is FFI (`close_range`, raw fd ownership), which Miri cannot execute.
- **Commits:** `8aafadf` AI/MCP helper sandbox (`trellis-sandbox`) + role-by-connection in `trellis-supervisor`, docs and research survey.
- **Next recommended step:** wire the first real helper: `trellis-mcp` running MCP servers as `HelperSpec`s (or a config-driven autostart), then the restricted Wayland listener and cgroup freezing listed in Next Up.

### 2026-12-11 — Session 17c (Branch `dev`: Bare-Metal Screen-Lock, Socket Discovery & Idle Hot-Reload Hotfixes)
- **Author:** Antigravity + User.
- **Delivered:**
  1. **Continuous `fprintd` retry (`crates/trellis-shell/src/pam.rs`):** updated `FprintdWatcher` to re-arm `fprintd-verify` after `verify-no-match` or sensor timeout (650 ms cadence, cleanly stopped in `Drop`, while keeping instant `Unavailable` bailout when no reader/prints exist).
  2. **Lock focus & Wayland socket discovery (`crates/trellis-shell/src/lock_screen.rs`, `src/bin/safe_shell.rs`):** bound keyboard/seat state via an initial `roundtrip` before claiming `ext-session-lock-v1`, seeded a default XKB `Keymap::new_from_names` state fallback + `SeekFrom::Start(0)` on compositor keymap fds, added an active vertical caret inside the password field, added `--wayland-socket` to `trellis-safe-shell`, and added `discover_wayland_socket_in_dirs` fallback across `$XDG_RUNTIME_DIR` / `/run/user/<uid>` / `/tmp/trellis-<uid>`.
  3. **Compositor focus & idle hot-reload hardening (`crates/trellis-comp`):** released held modifier keys (`Super+Shift+L`) on `SessionLockHandler::lock()`, re-synced keyboard/pointer focus on first `LockSurface` commit, re-armed `idle_tracker` on unlock and `apply_config()`, ignored `0,0` pointer deltas, updated `ConfigFilePoller::for_user_config()` to detect file creation + size changes, and added `apply_config_idle_lock_timeout_arms_latches_and_rearms_on_input`.
- **Verification:** `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`, `cargo test -p trellis-shell --test session_lock_e2e --offline` (5/5 consecutive runs), `cargo test -p trellis-comp --lib --test headless_wayland --test popup_e2e --offline` (111 passed), `cargo test --workspace --exclude trellis-comp --offline` (113 passed), and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline` all passed cleanly.
- **Live Bare-Metal Confirmation:** Verified on Arch Linux `--drm` (`trellis-desktop-local-0.1.0.r91.gb8bb97e-1`): continuous `fprintd` fingerprint retries after mismatches, reliable password entry/focus, `trellis-safe-shell --lock` socket discovery, and live hot-reloaded `idle_lock_timeout_secs` auto-lock all confirmed working by the user.
- **Voice/AI Note:** Noted `cadenzia` (user-authored Rust text-to-speech crate on crates.io) as a native-Rust TTS candidate for the upcoming Voice Workshop / AI phase (`VoiceState` / `Super+Shift+Space`, gated by `PrivacyGate`).

### 2026-12-11 — Session 17b (Branch `dev`: Milestone 6 `ext-idle-notify-v1`, `trellis-safe-shell`, & `trellis-rescue-tui`)
- **Author:** Antigravity + User.
- **Delivered:**
  1. **Idle Configuration & Safe-Shell Rule (`crates/trellis-proto/src/config.rs`):** added `PrivacyConfig::idle_lock_timeout_secs` (default `300`, validated `0..=86_400`, backwards-compatible TOML) and floating rule for `^trellis-safe-shell$`.
  2. **Wayland `ext-idle-notify-v1` & Safe-Mode Wiring (`crates/trellis-comp/src/wayland_headless.rs`, `tests/headless_wayland.rs`):** implemented `Send`-safe `IdleTracker` + `ExtIdleNotifierV1` global (`v2`), activity resets on keyboard/pointer input, `pump_once()` idle auto-lock trigger, automatic `trellis-safe-shell --lock` fallback in `spawn_screen_locker`, `Super+Ctrl+Shift+R` (`safe_mode`) floating terminal launcher (`spawn_safe_shell`), and isolated E2E test `ext_idle_notify_fires_idled_after_timeout_and_resumed_on_input`.
  3. **`trellis-rescue-tui` Minimal TTY Console (`crates/trellis-boot-guard`):** added `src/rescue.rs` (`RescueContext`, `ConfigHealth`, `inspect_system`, `rollback_config_to_default`, `render_rescue_report`, `execute_rescue_action`), binary `src/bin/rescue_tui.rs`, and CLI integration test `tests/rescue_tui_cli.rs`.
  4. **`trellis-safe-shell` Fallback Binary & Packaging (`crates/trellis-shell/src/bin/safe_shell.rs`, PKGBUILDs):** built zero-GPU/`egui`-free `trellis-safe-shell` (`--lock`, `--check`, `--rollback-config`, interactive menu) and updated both `trellis-desktop-local` and `trellis-desktop-git` `PKGBUILD`s to install `trellis-safe-shell` and `trellis-rescue-tui`.
- **Verification:** `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`, `cargo test -p trellis-comp --lib --test headless_wayland --test popup_e2e --offline` (110 passed), `cargo test --workspace --exclude trellis-comp --offline` (112 passed), and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline` all passed cleanly.

### 2026-12-11 — Session 17 (Branch `dev`: Milestone 5 PAM / `fprintd` `ext-session-lock-v1` Screen Locker Client)
- **Author:** Antigravity + User.
- **Delivered:**
  1. **PAM + `fprintd` Auth Backend (`crates/trellis-shell/src/pam.rs` & `systemd/trellis-lock.pam`):** volatile byte zeroization (`zeroize_string`), PAM service fallback (`trellis-lock` -> `vlock` -> `login`), direct `libpam` FFI + C-heap conversation callback with `pam_acct_mgmt` validation and RAII `pam_end`, and non-blocking `fprintd-verify` `FprintdWatcher` killed cleanly on `Drop`.
  2. **Wayland Session-Lock Client (`crates/trellis-shell/src/lock_screen.rs`, `main.rs --lock`):** multi-output `ext-session-lock-v1` surface creation via SCTK `SessionLockState`, direct `wl_keyboard` + `xkbcommon 0.8` key/UTF-8 handling, `LockUiState` password zeroization on submit/unlock/drop, themed BGRA lock card (`TRELLIS LOCKED`, clock, masked dots, denial highlights, `fprintd` status), `event_queue.roundtrip` unlock sync, and PAM verification on a worker thread.
  3. **Compositor & `logind` Plumbing:** `Super+Shift+L` escape hatch (`CompositorAction::LockSession` -> `ActionOutcome::LockSessionRequested` -> `HeadlessWaylandServer::spawn_screen_locker`) in `trellis-comp`, `HeadlessWaylandServer::inject_evdev_key` test helper, and `SleepInhibitor::activate_session_lock` launching `trellis-shell --lock` on `PrepareForSleep(true)` in `trellis-supervisor`.
  4. **Packaging & E2E Tests:** added `pam` dep, `fprintd` optdep, and `/etc/pam.d/trellis-lock` install to both `trellis-desktop-local` and `trellis-desktop-git` `PKGBUILD`s; added `crates/trellis-shell/tests/session_lock_e2e.rs` verifying real Wayland lock + Privacy Blackout + rejected password + accepted unlock across 5 consecutive runs.
- **Verification:** `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`, `cargo test -p trellis-comp --lib --test headless_wayland --test popup_e2e --offline` (109 passed), `cargo test --workspace --exclude trellis-comp --offline` (107 passed, including `session_lock_e2e` passing 5/5 consecutive runs), and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline` all passed cleanly.

### 2026-12-01 — Session 16 (Branch `dev`: Keyring Compatibility, Graceful Browser Reload Close & Per-Surface `wl_shm` GPU Texture Cache)
- **Author:** Antigravity + User.
- **Delivered:**
  1. **Brave/Chromium keyring compatibility across KDE Plasma ↔ Trellis:** added `/usr/lib/pam_kwallet_init` to `systemd/trellis-session`, and auto-detected existing `kwallet6` (`~/.local/share/kwalletd/kdewallet.kwl` + `kwalletd6`) or `gnome-libsecret` in both `trellis-shell` (`launcher.rs`) and `trellis-comp` (`persistence.rs`), injecting `--password-store=<store>` unless explicitly specified.
  2. **Graceful GUI close before `trellis-reload`:** `should_gracefully_close_on_reload` + `HeadlessWaylandServer::gracefully_close_relaunch_apps` sends polite `xdg_toplevel.close` / `X11Surface::close` to saved browsers/non-reconnecting GUI apps after checkpointing & freezing spawns (waiting up to 3s for clean exit so Firefox flushes session state without crash dialogs, while sparing `QT_WAYLAND_RECONNECT=1` Qt6 apps).
  3. **Per-surface `wl_shm` GPU texture cache (`ShmTextureCache`):** `gles_composite.rs`, `wayland_headless.rs`, `wayland_drm.rs`, and `wayland_nested.rs` now cache `GlesTexture` per `ObjectId` + monotonic `revision` and cache the software cursor sprite by `cursor_scale`; `wl_shm` commits mark only `redraw_hints.gpu = true` and never rebuild/re-upload `base_tex`.
  4. **Hotfix for surface-tree mutex deadlock & session unit polish:** replaced re-entrant `with_states(surf, ...)` calls inside `with_surface_tree_upward` (`collect_wayland_tiled_shm_overlays` and `collect_floating_shm_overlays`) with lock-free `shm_physical_size_from_states(states, ...)` (covered by `popup_e2e` regression assertions on both tiled and floating `wl_shm` surfaces); prefixed `QT_QPA_PLATFORM=offscreen` on `pam_kwallet_init` so `ksecretd` never aborts before `WAYLAND_DISPLAY` is live; broke the `trellis-supervisor.service` ↔ `trellis-session.target` ↔ `trellis-shell.service` systemd ordering cycle.
- **Verification:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`, full workspace `cargo test` (including `xwayland_e2e` and new unit tests), `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`, and `sh -n systemd/trellis-session` all passed cleanly.

### 2026-11-29 — Session 15 (Branch `dev`: Full Review Round 1, Session-Lock Security, Popups & Reload Persistence)
- **Author:** Claude (Opus 5.5) + User.
- **Process:** five parallel read-only reviewers (Wayland frontend; backends/session/packaging; core logic + proto; supervisor/shell/boot-guard/rhai; docs/directives) → verified fixes with regression tests, most mutation-checked by breaking the fix once.
- **Commits (one line each, Rule #9):**
  - `fa10d12` session lock: only the confirmed locker can unlock (deferred, post-dispatch check), second lock refused, focus pulled off the desktop, keybinds + reload trigger blocked while locked, black base + GPU lock surfaces; privacy lock blackout latched against config hot-reload; `clock_format` validated (a typo used to crash every login).
  - `1261f0a` focus invariants (hidden tags/scratchpads/swallow), private `/tmp/trellis-<uid>` runtime dirs (`trellis_proto::runtime_paths`), O_EXCL/O_NOFOLLOW checkpoint I/O, reload fail-closed (checkpoint saved before committing to reload), Rhai has no filesystem imports, supervisor bridge drains replies + reconnects.
  - `a928f23` terminals run in `shpool` sessions and reattach after reload; GUI relaunch waits for the old PID, uses `$PATH` launchers, `--restore-last-session` for Chromium-family.
  - `4c8d5d4` `scripts/verify.sh` canonical gate.
  - `a5d231f` `trellis-comp --session` holds the Wayland socket across reloads (`--wayland-fd`), `QT_WAYLAND_RECONNECT=1`, no duplicate relaunch of reconnected apps, new binary after upgrade, reload-loop cap.
  - `aa33e90` `trellis-reload` restarts the compositor only if its binary was upgraded (`--force` to override).
  - `4f57754` `xdg_popup` menus rendered/hit-tested/dismissed; `CompositorHandler::destroyed` frees buffers of every surface kind.
  - `f37e31b` no `unreachable!` in client data path, shm/framebuffer size caps, VT-switch key release, mount-namespace check before trusting `/proc` cmdline, libseat retry, deterministic primary output.
  - `c54ece0` E2E suite free of `unwrap`/`expect`.
  - `e036380` one stacking order for paint + hit-test; click focus = click target.
  - `f207970` floating X11 move/resize requests update core geometry.
  - `f31870f`, `673a91a` docs/directives (README, ARCHITECTURE *(planned)* markers, ROADMAP, ATTRIBUTION, AGENTS Rule #9 + mandatory mutants, module map).
  - `a009cdc`..`d2f75c5` (worktree agent) supervisor: cancel-safe bounded frames, duplicate Hello rejected, peer-exe role verification (not a security boundary), pw-dump bounded + respawn, non-blocking sleep-lock loop + logind reconnect; shell: bounded frames, backoff, spec Exec codes; boot-guard: durable writes, per-path pstore errors, dash GRUB entries rejected, counted-stem collisions; rhai: scaffold injection fixed.
  - `d80cebe` unverified `Cli` / no-`Hello` clients severed on blackout; `cd71455` + `019cf3c` no `unwrap`/`expect`/`panic!`/`unreachable!` in any test, `clippy::unreachable` lint.
  - **Review round 2:** `115819f` only the confirmed locker may show a lock surface (fake-lock-screen password capture); `4ef2cd4` lock during pending reload cancels it; `d757ff1` second quick reload keeps unmapped work; `b1b8900` atomic privacy check+write, privacy-before-titles, `InhibitorLost`, stuck-suspend recovery, parent-dir swap check; `e3b7115` shpool only for foot/kitty/alacritty, kill session only if its terminal mapped, PID in session names, orphan sessions reattached at startup, clamp panic, focus after unplug.
  - `15a1fac`, `f24ddec`, `c9c785f` (worktree agent) tests killing surviving mutants.
- **Mutants** (`workspace.rs`, `privacy.rs`, `persistence.rs`, lib tests): before 142 caught / 66 missed / 31 unviable; after **216 caught / 1 missed / 31 unviable**. Remaining: `persistence.rs` `shpool_available -> true` (thin `$PATH` wrapper; the logic is covered via `shpool_available_in`; killing it would require mutating the process environment).
- **Deliberately not changed:** after resume, the supervisor's logind ScreenLock blackout is lifted by the compositor's next state update. With no lock client the user is at an unlocked desktop; with a real locker the compositor keeps reporting the lock until unlock.
- **Verification:** `./scripts/verify.sh` exit 0 at every commit from `4c8d5d4` on; 199 tests.
- **Review rounds 3–6** (each by fresh reviewers; critical/important counts per round: R1 many, R2 1 critical, R3 0/4, R4 0/1, R5 0/1 (a regression from R4's fix), **R6 0/0 — converged**):
  - `f722f3f` privacy written+broadcast under one guard, GetSnapshot gated under the same guard, 5s send timeout, StrictModes-style ancestor walk for runtime dirs.
  - `c378c68` no duplicate relaunches (X11 `_NET_WM_PID` counted as mapped), one shpool session per terminal process, reattach only via session-capable terminals, wait for pending kills before reload, exited PIDs drop restore slots, bridge holds window state behind an unqueued privacy change.
  - `fa9aa1e` supervisor blackout **epoch** (a blackout that started and ended while a connection was stalled still severs it; Lagged severs blocked roles), shell subscribes before snapshot, spawns frozen after a reload checkpoint, closing terminals not resurrected, per-tick publish retry, bounded logout kills.
  - `e04c447` cancelled reload unfreezes spawning (R5 regression), bounded `shpool list`, closing terminals' sessions ended before reload.
  - latest commit: logout removes a same-dispatch checkpoint, Hello re-baselines the epoch, `shpool list` drains via `output()` on a helper thread, no kills after a committed reload.
- **Known remaining minors (accepted):** a lagging trusted subscriber (shell) is not re-sent a snapshot (self-heals on the next change of that category); duplicate health-event line possible in the shell around connect; `export_wm_state` cloned every 16 ms tick; a lagging blocked client gets `PrivacyBlackoutDisconnect` even without a blackout (fail-closed, reconnects).
- **Live hardware feedback (same day):** VLC/XWayland works. Firefox right-click menus missing → root cause: Trellis forced libinput *clickfinger*, turning corner presses into left clicks (`d6344ae`: device default + `[input] touchpad_click_method`; HiDPI popup content size via `wp_viewport`; `info` logging by default). Found by running real Firefox against an isolated headless compositor with GPU dmabuf on the render node (probe kept at `~/.cache/trellis-probes/popup_probe.rs`, not committed).
  - `bac4702` popups shown only once mapped (Firefox commits menu content to a subsurface before acking configure → one-frame flash at the window's top-left).
  - `73987ba` pointer sluggishness: cursor motion / GPU-client frames reuse a cached base texture (GPU passes only) instead of a ~20–30 ms CPU re-render + 16 MB upload per motion at 2x; cursor always GPU-drawn.
- **Merged `dev` → `main` at `d6344ae`** (fast-forward, user request). Rule #8: mutants run on changed core files this session (216/1); **Miri afterwards: clean** — `trellis-proto` 33/33, `trellis-comp` core (`workspace`, `tags`, `layout`, `privacy`) 53/53, no UB (`-Zmiri-disable-isolation`).
- **Hardware re-test (user):** pointer much better; right-click menus OK; reloads keep shpool terminals; kcalc (Qt6) survives reloads via socket handover; Firefox reopens after reload but shows a crash report (it exits on lost Wayland connection).
- **Next Step:** (1) before a reload, send `xdg_toplevel.close` to GUI apps and give them a few seconds to exit cleanly (Firefox saves its session; no crash report), falling back to the current path for apps that block on a dialog; (2) per-surface cached GPU textures for `wl_shm` windows (terminal output still rebuilds the CPU base). Known remaining perf cost: every `wl_shm` commit (e.g. foot output) still rebuilds the CPU base; fix = per-surface cached GPU textures for shm windows.

### 2026-11-29 — Session 14 (Branch `dev`: `XWayland` Bridge Completed, `Send`-Safe Server & X11 Reload Restore)
- **Author:** Claude (Opus 5.5) + User, continuing Antigravity's unfinished Session 14 XWayland work.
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
- **Author:** AI Assistant + User — *developed live from inside bare-metal Trellis Desktop!*
- **What Changed:**
  - Upgraded `crates/trellis-shell/src/layer_shell.rs` + added `crates/trellis-shell/src/pixel_font.rs`: replaced the Phase-1 empty-square bar with a crisp numbered `1..=9` tag bar (pixel-aligned with `trellis-comp::headless_render::hit_test_bar_tag`), layout symbol, width-truncated focused window title, live **PipeWire audio/hot-mic** pill (`VOL %` / `MUTE` / `MIC`), live **UPower battery & power-profile** pill (`BAT`/`CHG`/`FULL` + `PERF`/`SAVE`), **AI status** pill, **Privacy Blackout** badge, and live ticking wall-clock honoring `bar.clock_format` & `bar.font_size_pt` (plus 7.5s startup retry loop in `trellis-shell/src/main.rs` so it never races `trellis-comp` on boot or hot-reload).
  - Created `crates/trellis-comp/src/supervisor_bridge.rs` (`SupervisorBridge`): non-blocking bounded-channel background thread connecting to `$XDG_RUNTIME_DIR/trellis/supervisor.sock` as `ClientRole::Compositor`, coalescing and streaming live `PublishWmState` + `SetPrivacyState` updates from `trellis-comp --drm` to `trellis-supervisor` and `trellis-shell`.
  - Added **`Super+R`** interactive `.desktop` application launcher (`crates/trellis-shell/src/launcher.rs`, `trellis-shell --launcher`, `CompositorAction::SpawnLauncher` launching centered floating `foot -a trellis-launcher` with automatic `--ozone-platform=wayland` for Chromium/Brave, default `^trellis-launcher$` auto-float rule, and live `app_id` rule re-evaluation in `CompositorCore::update_window_metadata`).
  - Improved z-order & multi-pass GLES compositing (`wayland_headless.rs`, `gles_composite.rs`): floating windows always hit-test and render above tiled windows—including floating `wl_shm` overlays (`Super+R` launcher) rendered on top of GPU `dmabuf` windows (Firefox/Brave)—and `bar_buf` honors `BarEdge::Bottom`.
  - Unified config file discovery across `trellis-comp` and `trellis-supervisor` (preferring `~/.config/trellis/trellis.toml` when present, falling back to `~/.config/trellis/config.toml`).
  - **Verification:** `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings), `cargo test --workspace --offline` (**100/100 passing**), `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline` (0 warnings).

### 2026-11-29 — Session 11 (Branch `dev`: Live Environment Hot-Reload — `trellis-reload`, `Super+Ctrl+R`, Atomic Reload Checkpoint & Crash-Safe `trellis-session` Loop)
- **Author:** AI Assistant + User
- **What Changed:**
  - Created `crates/trellis-comp/src/reload.rs`: atomic `0600` `ReloadCheckpoint` (`selected_tags`, `layout`, `mfact`, `nmaster`, fail-closed `user_privacy_blackout` & `clipboard_masked`, and terminal working directories via `/proc/<pid>/task/<pid>/children` + `/proc/<pid>/cwd`), 30-second staleness expiry, 64 KiB cap, and atomic `reload.trigger` consumption.
  - Added `CompositorAction::ReloadSession` (`Super+Ctrl+R`), `ActionOutcome::ReloadRequested`, `SessionExit::{Logout, Reload}`, and dedicated `EXIT_CODE_RELOAD = 42` in `trellis-comp`.
  - Updated `systemd/trellis-session` to catch exit code `42`, restart `trellis-supervisor.service` & `trellis-shell.service`, and immediately relaunch the upgraded `/usr/bin/trellis-comp` in-session without dropping back to SDDM/GDM (while exiting safely on `0` or any crash code).
  - Created `/usr/bin/trellis-reload` (`systemd/trellis-reload`, installed by both Arch `PKGBUILD`s): `trellis-reload` for full live in-session binary reload and `trellis-reload --shell` for zero-disruption supervisor/shell restart.
  - Added 3 unit tests for reload checkpoint roundtrip, staleness/corruption rejection, and one-shot trigger consumption (**98/98 passing**, 0 Clippy warnings, 0 rustdoc warnings).

### 2026-11-29 — Session 10 (Branch `dev`: Daily-Driver Ergonomics — Sloppy Focus-Follows-Mouse, Cross-App Clipboard, Live Bar Clock, Real Window Titles & Live `trellis.toml` Hot-Reload)
- **Author:** AI Assistant + User
- **What Changed:**
  - Added configurable `input.focus_follows_mouse` (default `true`) in `trellis-proto::InputConfig` and implemented sloppy focus-follows-mouse in `HeadlessWaylandState::handle_pointer_absolute` (entering another window shifts focus & green border automatically while drifting onto gaps/status bar preserves last focus).
  - Wired `set_data_device_focus` inside `sync_keyboard_focus()` so Wayland `wl_data_device` cross-app clipboard copy/paste works natively between `foot`, Firefox, Brave, and Qt6 apps (still gated by `PrivacyGate::notify_user_clipboard_copy()`).
  - Implemented `XdgShellHandler::title_changed` / `app_id_changed` + `CompositorCore::update_window_metadata` and width-aware title truncation in `headless_render.rs` so real app/tab titles appear cleanly in the top status bar.
  - Added `crates/trellis-comp/src/runtime_config.rs` (`format_local_clock()`, `default_user_config_path()`, `load_config_or_default()`, and `ConfigFilePoller`) wiring a live ticking wall-clock and live `~/.config/trellis/trellis.toml` hot-reload (including live repeat-rate/delay & FFM toggling) into `trellis-comp --drm` and `--nested`.
  - Added 3 new unit & real multi-client Wayland E2E tests (**95/95 passing**, 0 Clippy warnings, 0 rustdoc warnings).

### 2026-11-29 — Session 9 (Branch `dev`: `zwp_linux_dmabuf_v1` v4 GPU Compositing, Subsurfaces, `wp_viewporter`, Stale DRM Cursor Fix & Repeat Tuning)
- **Author:** AI Assistant + User — *developed live from inside bare-metal Trellis Desktop!*
- **What Changed:**
  - Reset stale DRM planes (`disable_connectors = true` in `DrmDevice::new` and `drm.activate(true)`) so SDDM/GDM's frozen hardware cursor plane is cleared on startup and VT resume.
  - Added `zwp_linux_dmabuf_v1` (v4 `DmabufFeedback` bound to the GPU render node, with v3 fallback), `wp_viewporter`, `wl_surface::preferred_buffer_scale` (`send_surface_state`), and full subsurface-tree (`with_surface_tree_upward`) buffer ingestion, compositing, and frame-callback delivery in `crates/trellis-comp/src/wayland_headless.rs`.
  - Created shared 3-pass GLES compositor (`crates/trellis-comp/src/gles_composite.rs`) wired into both `--drm` and `--nested`: Pass 1 renders base/bar/SHM windows (`foot`, `trellis-shell`), Pass 2 imports & composites GPU `dmabuf` surfaces zero-copy on GPU via `GlesRenderer::import_dmabuf`, and Pass 3 renders solid GPU focus borders, fail-closed Privacy Blackout border, and the crisp software cursor sprite on top of all surfaces.
  - Tuned default key repeat from `200ms/25cps` to `400ms/25cps` (`InputConfig::default()` wired into `seat.add_keyboard`) and added `focus_follows_mouse` to `Next Up`.
  - Added `dmabuf_v4_feedback_subcompositor_and_viewporter_advertise_for_gpu_clients` E2E test (**92/92 passing**, 0 Clippy warnings, 0 rustdoc warnings).

### 2026-11-29 — Session 8 (Branch `dev`: Live Self-Hosting Fixes — Multi-Client `ObjectId`, Auto-`HiDPI` Retina Blitting, Clickable Workspace Bar & Trackpad Tap-to-Click)
- **Author:** AI Assistant + User — *developed live from inside bare-metal Trellis Desktop!*
- **What Changed:**
  - Fixed multi-client surface tracking collision in `crates/trellis-comp/src/wayland_headless.rs` by keying `toplevels` and `shm_buffers` on globally unique Wayland `ObjectId` instead of per-client `protocol_id()` (fixes pressing `Super+Enter` a second time overwriting the first `foot` window).
  - Added auto-`HiDPI` scale detection (`compute_auto_output_scale` in `wayland_drm.rs` — picks `scale = 2` for 3000×2000 14" screens, plus `--scale <1..=4>` override), `wl_output.scale(scale)` negotiation, `Framebuffer::upscale_integer`, `Framebuffer::blit_rgba_scaled` (native 1:1 Retina SHM blitting when `buffer_scale == output_scale`), and visible focused/unfocused border strokes around real Wayland clients.
  - Wired clickable status-bar workspace tag pills (`hit_test_bar_tag` in `headless_render.rs` + `handle_pointer_button`), automatic `sync_pointer_focus()` on map/unmap/tag-switch/click, and `libinput` `DeviceAdded` tap-to-click / tap-drag / DWT / `ClickMethod::Clickfinger`.
  - Added 5 new unit & real multi-client Wayland E2E tests (**91/91 passing** across all 6 crates, 0 Clippy warnings, 0 rustdoc warnings).

### 2026-11-29 — Session 7 (Branch `dev`: Bare-Metal `--drm` + `libseat` Backend, `--nested-mod alt`, and Phase 3 `trellis-rhai-host` + SQLite Quiet Tool Archive)
- **Author:** AI Assistant + User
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
- **Author:** AI Assistant + User
- **What Changed:**
  - Added live `zbus 5.19` system D-Bus bridge (`crates/trellis-supervisor/src/dbus.rs`: `systemd-logind` sleep `delay` inhibitor + `PrepareForSleep` + 4s fail-closed timeout, `UPower`, and `UPower.PowerProfiles` / `net.hadess.PowerProfiles`) and live `PipeWire` audio graph bridge (`crates/trellis-supervisor/src/pipewire.rs`: bounded `PwDumpJsonFramer`, incremental `PwDumpGraphTracker`, cubic volume conversion, hot-mic capture-stream counter), with `--no-system-bus` / `--no-pipewire` flags and graceful degradation in headless environments.
  - Wired `ext-session-lock-v1` (`SessionLockManagerState`, `SessionLockHandler`, auto-Privacy Blackout + lock-surface commit tracking) into `trellis-comp/src/wayland_headless.rs` with isolated Wayland E2E test (`ext_session_lock_engages_privacy_configures_full_output_and_unlocks`).
  - Added `CompositorAction::ExitSession` (`Super+Shift+E`), bitmask `EvdevKeyTracker`, `Framebuffer::blit_rgba`, `HeadlessWaylandState::composite_shm_overlays`, and interactive `trellis-comp --nested` (`crates/trellis-comp/src/wayland_nested.rs` using Smithay `winit` + `GlesRenderer`).
  - Added executable `systemd/trellis-session` display-manager login/logout wrapper, updated systemd user units to `/usr/bin/...`, and created sibling Arch Linux packaging directory `../TrellisDesktop-pkgbuilds` (`trellis-desktop-local/PKGBUILD`, `trellis-desktop-git/PKGBUILD`, `README.md`).
  - Verified host now has `libseat 0.9.3` installed for upcoming bare-metal `--drm` backend work.
- **Verification Results:**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`: **PASS (0 warnings)**
  - `cargo test --workspace --offline`: **PASS (79/79 tests across all 5 crates)**
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`: **PASS (0 warnings)**
  - `sh -n systemd/trellis-session` & `bash -n ../TrellisDesktop-pkgbuilds/*/PKGBUILD`: **PASS**
- **Recommended Next Step:** Wire bare-metal `trellis-comp --drm` (`smithay` DRM/KMS + `libseat 0.9.3` + `libinput` + `udev`) so logging into Trellis Desktop from a display manager drives physical outputs cleanly, and display live Audio/Power pills in `trellis-shell`.

### 2026-11-29 — Session 5 (Branch `dev`: Phase 2 Foundations — Research Survey, `trellis-boot-guard`, and Zero-Flash `SleepLockMachine` + Audio/Power State Graph)
- **Author:** AI Assistant + User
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
- **Author:** AI Assistant + User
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
- **Author:** AI Assistant + User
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
- **Author:** AI Assistant + User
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
- **Author:** AI Assistant + User
- **What Changed:**
  - Completed architectural interview, chose **Trellis Desktop**, surveyed prior art (`egui_mcp`/`AccessKit`, Cupertino, `smithay-egui`, `Ephemera`/`Moldable`, `ai-usagebar`, `morluto/rea`, CraftAnything).
  - Created `/home/user/Projects/TrellisDesktop`, added remote `origin = git@github.com:JazzplayerL9/trellis.git`, and authored full continuity/manual docs (`README.md`, `AGENTS.md`, `CONTRIBUTING.md`, `STATUS.md`, `docs/ARCHITECTURE.md`, `docs/ROADMAP.md`).
  - Implemented and tested `trellis-proto`, `trellis-supervisor`, `trellis-comp` (pure `dwl` core + `PrivacyGate`), `trellis-shell` (`egui 0.37` + `wgpu 30` hot-reload status bar), and `systemd/` templates.
- **Verification Results:**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`: **PASS (0 warnings)**
  - `cargo test --workspace --offline`: **PASS (43/43 tests — 15 proto, 19 comp, 5 shell, 4 supervisor integration)**
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --offline`: **PASS (0 warnings)**
  - `cargo mutants -p trellis-comp -f crates/trellis-comp/src/privacy.rs -f crates/trellis-comp/src/tags.rs -- --offline`: **PASS (49 caught, 0 missed, 7 unviable)**
  - `MIRIFLAGS="-Zmiri-disable-isolation" cargo +nightly miri test -p trellis-comp -p trellis-proto --lib --offline`: **PASS (34/34 tests — 19 comp + 15 proto, 0 UB, 0 leaks)**
- **Recommended Next Step:** All work now happens on **`dev`** (merging to `main` only on tested milestones). Start with TODO #1 (`cargo mutants` on remaining pure modules) or jump straight into TODO #2 & #3 (researching GNOME/KDE/Hyprland/XFCE/Niri/COSMIC/`dwl` compositor patterns + wiring Smithay `--headless` virtual Wayland self-test mode into `trellis-comp`).

---

## Completed up to Session 18

- [x] Full architectural blueprint finalized in [`docs/ARCHITECTURE.md`](./ARCHITECTURE.md) and roadmap in [`docs/ROADMAP.md`](./ROADMAP.md)
- [x] Git repo initialized at `/home/user/Projects/TrellisDesktop` with remote `git@github.com:JazzplayerL9/trellis.git`
- [x] Engineering & model-handoff rules documented in [`README.md`](../README.md), [`AGENTS.md`](../AGENTS.md), and [`CONTRIBUTING.md`](../CONTRIBUTING.md) (including Rule #2 adversarial testing, Rule #5 Research-First surveying GNOME/KDE/Hyprland/XFCE/Niri/COSMIC/`dwl`, Rule #6 Versioned Swappable Contracts, and Rule #7 Isolated Headless Sandbox Self-Testing)
- [x] Workspace `Cargo.toml` configured for **Rust 2024 Edition** (`rust-version = "1.95"`) with harsh workspace Clippy lints and latest compatible crate versions
- [x] **`trellis-proto`** (`crates/trellis-proto`):
  - Declarative `TrellisConfig` (`theme`, `bar` with reorderable `BarModule`s, `tiling`, `input`, `privacy`, regex `rules`, `autostart`), strict semantic validation, and `schemars` JSON Schema generation
  - Versioned swappable contracts (`contracts.rs`: `CURRENT_PROTOCOL_VERSION = 0.1.0`, `ProtocolVersion::accepts_client`, `ConfigStore`, `CompositorBackend`) and organic Living Tool Lifecycle contract (`tool_lifecycle.rs`: `Ephemeral`, `Pinned`, `ColdStorage`, `CompostedConcept` with `ConceptCard`, `GraduatedProject`, `ToolSurfaceMode::SlideOut`, unambiguous active slugs)
  - Reactive State Graph (`StateSnapshot`, `StateDelta`, `WmState`, `PrivacyState`, `AiStatusState`, bounded `HealthRingBuffer`)
  - Bounded newline-delimited JSON IPC (`MAX_IPC_FRAME_BYTES = 1 MiB`)
  - Adversarial unit tests (including 7/7 `cargo mutants` caught on `contracts.rs`)
- [x] **`trellis-supervisor`** (`crates/trellis-supervisor`):
  - `SupervisorBroker` with in-memory TOML validation before swap, previous-config retention on error, and structured health event emission
  - Async Unix socket server with bounded streaming line reader (OOM defense), SemVer `Hello` handshake enforcement (`incompatible_protocol`), role-based Privacy Blackout gate, and instant AI/MCP socket severance on blackout
  - `notify` parent-directory config watcher + safe fallback to defaults on corrupt startup config
  - Async Unix-socket integration tests
- [x] **`trellis-comp`** (`crates/trellis-comp`):
  - Pure-Rust `dwl`-modeled core (`TagMask`, overflow-safe `layout::solve_layout` + `center_rect`, `CompiledRuleSet` + auto-float dialogs/PiP, `PrivacyGate` with independent hotkey/lock triggers & post-blackout clipboard mask, `CompositorCore` with smart dock/undock origin recall, named scratchpads, terminal window swallowing, urgency indicators, `CompositorBackend` impl)
  - Research-First compositor survey documented in [`docs/RESEARCH_COMPOSITOR.md`](./RESEARCH_COMPOSITOR.md) and [`ATTRIBUTION.md`](../ATTRIBUTION.md)
  - **Smithay 0.7.0 headless Wayland server (`--headless`)** in `wayland_headless.rs` advertising `wl_compositor`, `wl_shm`, `wl_seat`, `wl_output` (`HEADLESS-0`), `xdg_wm_base`, `zxdg_decoration_manager_v1` (enforcing `ServerSide`), and `zwlr_layer_shell_v1`
  - **Isolated `wayland-client` ↔ Smithay E2E test (`tests/headless_wayland.rs`)** verifying real `wlr-layer-shell` bar anchoring, SSD override, master-stack tiling split, and window close re-expansion in a throwaway `/tmp/trellis-wl-*` runtime dir
  - **Deterministic headless PNG preview renderer (`headless_render.rs`)** + authentic Phase 1 screenshots embedded in [`README.md`](../README.md) (`docs/screenshots/trellis-phase1-tiling.png` and `trellis-phase1-privacy.png`)
  - Unit + real Wayland E2E tests; **`cargo mutants` on `privacy.rs` + `tags.rs`: 49 caught, 0 missed**; **Miri: 34/34 passed across `trellis-comp` + `trellis-proto`**
- [x] **`trellis-shell`** (`crates/trellis-shell`):
  - Event-driven `egui 0.37` + `eframe` (`wgpu 30`) status bar preview + **native Wayland `wlr-layer-shell-v1` + `wl_shm` client (`layer_shell.rs`, `--layer-shell`)** via `smithay-client-toolkit 0.19`
  - Live `ResolvedTheme` conversion with corrupted-hex fallback + reconnecting supervisor IPC client
  - **Full 3-daemon isolated E2E test (`tests/full_stack_e2e.rs`)** proving `trellis-supervisor` hot-reload → Unix IPC → `trellis-shell --layer-shell` `wl_shm` repaint → `trellis-comp` dynamic exclusive-zone tiling + exact SHM pixel capture!
  - Unit tests + a full 3-daemon E2E test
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
  - `systemd/trellis-session` + `/usr/bin/...` unit updates + sibling Arch packaging folder `../TrellisDesktop-pkgbuilds` (`trellis-desktop-local` & `trellis-desktop-git` `PKGBUILD`s)
- [x] **Daily-driver session persistence (Session 13):** per-tag focus memory, deterministic reload ordering, independent per-workspace layout/`mfact`/`nmaster`, and GUI app (Firefox/Brave/…) save & restore in exact slots/tags across `trellis-reload`
- [x] **`XWayland` support (Session 14):** rootless `Xwayland` + Smithay `X11Wm` bridge (`crates/trellis-comp/src/xwayland_bridge.rs`), X11 windows tiled/auto-floated by `CompositorCore`, override-redirect menus rendered on top, `DISPLAY` propagated to spawned apps, X11 apps restored across `trellis-reload` via `_NET_WM_PID`, and an isolated `tests/xwayland_e2e.rs`
- [x] **Reload persistence & review round 1 (Session 15):** `trellis-comp --session` socket handover (Qt6 apps survive), `shpool` terminals reattach across reloads, PID-aware GUI relaunch, compositor restarts only on upgrade; `xdg_popup` menus; hardened `ext-session-lock-v1`; private runtime dirs; fail-closed reload checkpoints; consistent stacking/focus; `scripts/verify.sh`
- [x] **Keyring compatibility, graceful reload close & per-surface `wl_shm` GPU cache (Session 16):** `pam_kwallet_init` in `systemd/trellis-session` + auto `--password-store=kwallet6`/`gnome-libsecret` for Chromium/Brave in `trellis-shell` launcher and `trellis-comp` reload relauncher; polite `close` + 3s drain for non-reconnecting browsers before `trellis-reload` (sparing `QT_WAYLAND_RECONNECT=1` Qt6 apps); `ShmTextureCache` per-surface GPU textures + cached cursor sprite in `gles_composite` so `wl_shm` commits never rebuild `base_tex`
- [x] **Bi-directional X11 ↔ Wayland clipboard (Session 16):** wired `XwmHandler::{allow_selection_access, new_selection, cleared_selection, send_selection}` and `SelectionHandler::{new_selection, send_selection}` with focus-gating for X11 reads, session-lock protection, bounded Wayland→X11 send queue drained on the `XWayland` calloop thread, clean disconnect teardown, and real `xclip` ↔ `wl-copy`/`wl-paste` E2E test in `tests/xwayland_e2e.rs`
- [x] **Live DRM output hotplug (Session 16):** `UdevBackend` monitor + pure `plan_output_hotplug` reconciliation in `wayland_drm.rs` (plug/unplug/mode-swap/all-disconnected without crashing, plus `ActivateSession` re-scan) and live `HeadlessWaylandState::resize_output_scaled` propagating `wl_output` mode/scale, `xdg_toplevel` tiling, `wlr-layer-shell` bar width, and `ext-session-lock-v1` lock surface sizes
- [x] **Interactive `trellis-shell` bar widgets & Rhai `UiNode` slide-out drawer (Session 16):** layer-bar `wl_pointer` routing in `trellis-comp`; `SeatHandler`/`PointerHandler` + hit-tested clickable/scrollable Audio, Power Profile, and `TOOLS` pills in `trellis-shell --layer-shell`; sandboxed `trellis-rhai-host` `UiNode` drawer (`trellis-shell --drawer` / `Super+Shift+D`) with built-in live System Sprout, `~/.config/trellis/sprouts/*.rhai` loader, quick controls, and Privacy Blackout suspension
- [x] **PAM / `fprintd` `ext-session-lock-v1` screen locker client (Session 17 / Milestone 5):** `crates/trellis-shell/src/pam.rs` (volatile zeroization, `trellis-lock` -> `vlock` -> `login` PAM service selection, `libpam` FFI + conversation callback, concurrent `fprintd-verify` `FprintdWatcher`), `crates/trellis-shell/src/lock_screen.rs` (`--lock` `ext-session-lock-v1` multi-output `wl_shm` UI + direct `wl_keyboard`/`xkbcommon 0.8`), `Super+Shift+L` immutable keybind + `HeadlessWaylandServer::spawn_screen_locker` in `trellis-comp`, `SleepInhibitor::activate_session_lock` in `trellis-supervisor`, `systemd/trellis-lock.pam` + PKGBUILD packaging, and isolated Wayland `crates/trellis-shell/tests/session_lock_e2e.rs`
- [x] **`ext-idle-notify-v1`, `trellis-safe-shell`, & `trellis-rescue-tui` (Session 17 / Milestone 6):** `PrivacyConfig::idle_lock_timeout_secs` + `trellis-safe-shell` floating rule in `trellis-proto`; `Send`-safe `IdleTracker` + `ExtIdleNotifierV1` global, `pump_once()` auto-lock, `spawn_screen_locker` fallback to `trellis-safe-shell --lock`, `Super+Ctrl+Shift+R` (`safe_mode`) launcher, and `ext_idle_notify_fires_idled_after_timeout_and_resumed_on_input` E2E test in `trellis-comp`; `crates/trellis-boot-guard/src/rescue.rs`, `trellis-rescue-tui`, and `tests/rescue_tui_cli.rs`; minimal no-GPU `trellis-safe-shell` binary + updated PKGBUILDs

- [x] **AI/MCP helper sandbox & role-by-connection (Session 18 / Milestone 7 part 1):** `crates/trellis-sandbox`: `policy.rs` (canonicalized grants; refuses `/`, `$HOME` and its ancestors, anything overlapping the runtime dir, and writable `$HOME` paths outside `$XDG_STATE_HOME/trellis/sandboxes/<name>`), `enforce.rs` (Landlock up to ABI 9 `ResolveUnix` + TCP + abstract-socket/signal scopes, fails closed below ABI 6 or without `no_new_privs`), `seccomp.rs` (no new `AF_UNIX` sockets, `AF_INET`/`AF_INET6` denied unless allowed, no `io_uring`/`ptrace`/`process_vm_*`, x32 guard spliced after `seccompiler`'s arch check), `handoff.rs` (socket on stdin → fd ≥ 3, `close_range(CLOEXEC)` seal, helper-side `take_inherited_ipc_fd`), `args.rs` (versioned launcher contract `--contract 1`), scrubbed environment, `RLIMIT_CORE=0`. `trellis-supervisor`: `server::{AssignedRole, ConnectionBinding, check_role_claim, serve_assigned_connection}` (role fixed from the first byte, `role_mismatch` on any other claim, blackout cut at connect time) and `helpers::{HelperLauncher, HelperSpec}` (refuses to start during Privacy Blackout, `kill_on_drop`). Research survey (Mutter, KWin, Hyprland, COSMIC, Niri, sway/wlroots, Flatpak/`wp_security_context_v1`, Landlock ABI history) recorded in `crates/trellis-sandbox/src/lib.rs` and `ATTRIBUTION.md`; PKGBUILDs install `trellis-sandbox-exec`

### "Next Up" as it stood after Session 18

1. **Known gaps from review round 1 (deferred, feature-sized):** fractional/mismatched `wl_shm` buffer scale (integer-division blit); popup keyboard grabs; confirmation for destructive keybinds (`Super+Shift+E`). (Role spoofing by AI/MCP code is closed by the Session 18 helper sandbox; the desktop's own components still connect to the public socket with the best-effort exe check, see `role_verify.rs`.)
2. **`XWayland` follow-ups:** honor X11 `move_request`/`resize_request` (interactive moves), confirm HiDPI rendering of X11 surfaces on bare metal.
3. **Helper sandbox follow-ups:** a restricted Wayland listener for helpers (Flatpak / `wp_security_context_v1` / niri `-restricted` model), cgroup v2 freezing of helpers during Privacy Blackout (today their socket is cut but the confined process keeps running), resource limits (memory, CPU, process count), and starting helpers from config.
4. **Bidirectional `trellis-mcp` & remaining `zbus` integrations:** (`trellis-mcp` servers run as `HelperSpec`s through `HelperLauncher`) NetworkManager / BlueZ / backlight / `wlr-gamma-control` + MCP server gated by `PrivacyGate` (plus Phase 4 Workshop Voice evaluation of the `cadenzia` Rust TTS crate from crates.io).
