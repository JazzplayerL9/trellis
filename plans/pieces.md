# Trellis in pieces: audit and plan

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

2026-12-25, `dev` at `e833377`. Read-only audit: nothing was compiled, so build times and
"would run on Sway" are stated as *to be measured* unless a test already covers them. Places are
`crate/file:line`. The plan is longer than the 3 to 5 pages first asked for because three
questions were added while it was written (another compositor, standards, the common crate).

## 0. The short version

- Trellis is already closer to "take a piece" than its size suggests. It has **no private Wayland
  protocol** (no `.xml` in the repository): the shell speaks `wlr-layer-shell` and
  `ext-session-lock`, capture is the standard `ext-image-copy-capture-v1`. What is private is
  JSON over Unix sockets and pipes, all of it in `trellis-proto`.
- What stops outsiders is mostly packaging, not architecture: one 51,000-line shell crate that
  pulls `eframe`/`wgpu` (the shell lists 322 crates) for a preview window only `main.rs` uses; libraries buried
  as modules (`tray/`, `notify/`, `text.rs`); defaults that assume Trellis (capture socket,
  supervisor as the only source of tags, config and battery).
- The other direction is the weaker one: `trellis-comp` serves 13 globals. Other people's bars
  and tools miss `ext-workspace-v1`, `xdg-activation`, primary selection, data-control,
  fractional scale, output management and portals (section 3).
- Recommended: seven extractions, two feature flags, one small trait in the bar, and one script
  that keeps the boundaries. No split of `trellis-proto`, no repository per program.

## 1. What someone can take today

"Deps" is the number of crates `cargo tree -e normal` lists, a stand-in for build weight.

| Piece | Outside Trellis today | What stops it (place) |
| :-- | :-- | :-- |
| `trellis-sandbox` (lib + `trellis-sandbox-exec`), 1,857 lines, 50 deps | **Yes.** Landlock + seccomp + descriptor sealing need only the kernel. | Uses `trellis-proto` for two path lookups (`policy.rs:163-166`) and so drags in `chrono`, `regex`, `schemars`, `toml`. Defaults say Trellis: `state/trellis/sandboxes` (`policy.rs:174`), `TRELLIS_SUPERVISOR_FD` (`handoff.rs:27`). No example. |
| `trellis-mcp` (lib + CLI), 2,474 lines, 99 deps | **Yes for the client:** `McpClient::connect<R, W>` takes any reader and writer (`client.rs:78`). The CLI works with no session: a missing supervisor is `NoSession`, not an error (`trellis-client/lib.rs`). | `launch.rs` needs `trellis-sandbox-exec` next to the binary (`launch.rs:106`); `McpError` has a `trellis_client` variant (`lib.rs:105`); config path is `~/.config/trellis/mcp.toml` (`config.rs:215`). All unconditional. |
| `trellis-speak` (lib + program), 3,407 lines, 97 deps | **Program: yes**, anywhere with `pw-cat`: JSON lines on stdin, or `--say`. Uses proto for 108 lines of message types and one path. **Library: no** for someone who wants only `units::spell_out` ("0.4mm" to "0.4 millimeters", 681 pure lines) or `pieces`: the crate always links `cadenzia` and ONNX Runtime. | No feature separates the pure text code from the voice. |
| `trellis-shot` (lib + program), 969 lines, 95 deps | **Library: nearly.** `capture(socket, target, options)` takes any Wayland socket and uses only standard protocols, so it should work on Sway, Hyprland, COSMIC, labwc (not niri, KWin, GNOME: no `ext-image-copy-capture`). Untested there. | Default socket is Trellis's capture socket (`lib.rs:169`); a window is found only by Trellis's `t1:` identifier (`lib.rs:405`); "the focused window" asks the supervisor (`main.rs:89`). `--output NAME --socket $XDG_RUNTIME_DIR/$WAYLAND_DISPLAY` is the form that should work elsewhere. |
| Lock screen (`trellis-shell --lock`) | **Should run** on any `ext-session-lock` compositor. Reads `trellis.toml` itself (`lock_screen.rs:533`), PAM service falls back from `trellis-lock` to `vlock` to `login` (`pam.rs:99-109`). | Only reachable by building all of `trellis-shell`. |
| Bar (`--layer-shell`), with tray, notifications, volume overlay | **Starts, but half empty.** Tray (SNI over D-Bus) and notifications (`org.freedesktop.Notifications`) are standard and would work. | Tags, title, layout, **config, battery and volume** all come from the supervisor (`ipc_client.rs`, `bar_loop.rs:145-171`). Without it: default theme, no tags, no pills. |
| Chat panel (`--chat`) | **Probably**, with `trellis-ai` installed: an `on_demand` layer surface (`chat/app.rs:270`, needs layer-shell v4, which every listed compositor has). A second `trellis-shell --chat` toggles the first, so a Sway key binding can replace the compositor's datagram (`proto/chat_signal.rs`). | Push to talk needs the compositor to watch the key release (`comp/wayland_headless/chat_panel.rs`). No Blackout or lock signal arrives. See section 2 for what must then be refused. |
| Power menu, note popup, drawer, widgets | **No.** Power menu talks to the compositor over its own stdin/stdout (`proto/power_menu.rs`); the note needs a Trellis window id; widgets need the supervisor and `trellis-rhai-host`. | By design; see "do not split". |
| `trellis-ai`, `trellis-desktop-mcp` | **Partly.** Providers, memory and the fallback chain need no desktop; `desktop.rs:127` treats no session as "no desktop". | The tools that see and act are Trellis's. |
| `trellis-comp` as a library | **A headless Wayland server for tests** (`HeadlessWaylandServer`, with `default-features = false`: no DRM, no winit) is usable by anyone testing a layer-shell or xdg client. Its pure modules (`look/motion.rs`, `transaction.rs`, `layer_geometry.rs`, `layout.rs`, `tags.rs`, `look/shape.rs`, `wayland_headless/shm_store.rs`) import no Smithay at all and only `trellis_proto::Rect`. | They can only be had with the whole 44,000-line crate and Smithay (251 deps). |
| `trellis-proto`, 14,635 lines, 39 deps | **Yes**, light (section 5). | Not documented for outsiders. |
| `trellis-supervisor`, `-workbench`, `-workshop`, `-rhai-host`, `-boot-guard`, `-client` | Only with Trellis. | They *are* Trellis. |

**Shell parts that use only standard Wayland protocols:** lock screen, bar surface, tooltips,
tray menu, notification cards, volume overlay, chat panel, drawer, power menu surface. The shell
binds nothing but core Wayland, `xdg-shell`, `wlr-layer-shell`, `ext-session-lock` and
data-device (via `smithay-client-toolkit`). What ties them to Trellis is never the protocol; it is
where their *data* comes from.

## 2. Another compositor under the shell, other bars on ours

Today nothing is missed in the surfaces; what is missed is `ext-workspace-v1`, on both sides.

### 2.1 What each side needs

| Need | Standard | In `trellis-shell` (client) | In `trellis-comp` (server) |
| :-- | :-- | :-- | :-- |
| Panels, popups | `wlr-layer-shell` v4 | yes | yes |
| Lock | `ext-session-lock-v1` | yes | yes |
| Workspaces / tags | `ext-workspace-v1` | **no** (supervisor only) | **no** |
| Window list, title | `ext-foreign-toplevel-list-v1` | **no** (supervisor only) | only on the capture socket (`capture_protocol.rs:225`) |
| Activate, close windows | `wlr-foreign-toplevel-management` | no (AI actions go through the supervisor) | **no** |
| Capture | `ext-image-copy-capture-v1` | yes (`trellis-shot`) | yes, trusted socket only |
| Idle | `ext-idle-notify-v1`, `idle-inhibit` | not needed | yes |
| Outputs | `xdg-output`; `wlr-output-management` | not needed | `xdg-output` yes; management **no** (kanshi, wdisplays do nothing) |
| Global keys | portal `GlobalShortcuts` | **no** (compositor starts the programs) | **no portal at all** |
| Tray, notifications, battery, lock hint | SNI, `org.freedesktop.Notifications`, UPower, logind | yes | not the compositor's job |

**Tags as `ext-workspace`.** One workspace group per output, nine workspaces named `1` to `9`
with coordinate `[n]`. Every tag in the view mask carries `active`; the protocol allows that
(activating one "may or may not deactivate all other workspaces in the same group"). `activate`
on a tag views only that tag, which is what every bar's click expects; `deactivate` on one of
several active tags removes it from the view. `urgent` maps directly. Two things do not fit and
stay Trellis-only: a window on several tags (the protocol does not relate windows to workspaces
at all) and the layout symbol.

### 2.2 A source trait in the bar, not a second shell

```rust
/// Where the bar's picture of the desktop comes from.
pub trait DesktopSource: Send {
    fn caps(&self) -> Caps;                 // what this compositor can tell and do
    fn view(&self) -> DesktopView;          // tags, focused title, layout, privacy, lock
    fn on_change(&mut self, wake: Waker);   // event-driven, as bar_loop is today
    fn activate_tag(&mut self, tag: u8) -> Result<(), SourceError>;
}
pub struct Caps { pub tags: Tags /* None | One | Several */, pub title: bool,
                  pub layout: bool, pub blackout: bool, pub trusted_capture: bool }
```

Two implementations: `trellis` (today's `ipc_client.rs`, everything) and `wayland`
(`ext-workspace` + `ext-foreign-toplevel-list`). The bar hides a segment whose capability is
missing; it never shows a guess. Config is read from `trellis.toml` when no supervisor answers,
as the lock screen already does. Battery and volume: the supervisor has no Wayland in it, so the
cheap answer is to run `trellis-supervisor` on the other compositor as well; reading UPower and
PipeWire in the bar a second time is not worth it.

**Needs our compositor for good:** Privacy Blackout (enforced where capture happens); refusing
capture while locked; the trusted capture socket; window actions with an audit log and undo
(`foreign-toplevel-management` can activate and close, nothing more, and nobody logs it);
push to talk on a held chord without a portal; widgets drawn under windows with windows making
way; live reload. **Works anywhere:** chat with a provider, memory, speaking, web lookup, MCP
servers in the sandbox, workshop chats, approval cards as far as section 2.4 allows.

### 2.3 Support elsewhere

From the support tables of [wayland.app](https://wayland.app/protocols/) read on 2026-12-25
(the pages do not define their marks; confirm with `wayland-info` before relying on a cell):

| | Sway 1.11 | Hyprland 0.57 | niri 26.04 | KWin 6.7 | COSMIC 1.11 | labwc 0.20 | Mutter 51 |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| [layer-shell](https://wayland.app/protocols/wlr-layer-shell-unstable-v1) | v4 | v5 | v5 | v5 | v5 | v4 | **no** |
| [session-lock](https://wayland.app/protocols/ext-session-lock-v1) | yes | yes | yes | **no** | yes | yes | no |
| [ext-workspace](https://wayland.app/protocols/ext-workspace-v1) | **no** | yes | yes | no | yes | yes | no |
| [ext-foreign-toplevel-list](https://wayland.app/protocols/ext-foreign-toplevel-list-v1) | yes | yes | yes | no | yes | yes | no |
| [wlr-foreign-toplevel-management](https://wayland.app/protocols/wlr-foreign-toplevel-management-unstable-v1) | yes | yes | yes | no | no | yes | no |
| [ext-image-copy-capture](https://wayland.app/protocols/ext-image-copy-capture-v1) | yes | yes | **no** | no | yes | yes | no |
| [security-context](https://wayland.app/protocols/security-context-v1) | yes | yes | yes | yes | yes | yes | no |

So: bar, chat and lock on Hyprland, niri, COSMIC and labwc with everything standard; on Sway
without tags (Sway 1.11 has no `ext-workspace`; a later release was not checked); on KWin panels
only, no lock; **GNOME not at all** (no layer-shell, confirmed by the table). Waybar's
`ext/workspaces` module [requires `ext-workspace-v1`](https://github.com/Alexays/Waybar/wiki/Module:-Workspaces),
so adding it to `trellis-comp` is what makes Waybar and quickshell show our tags.

### 2.4 Security on another compositor

What no longer holds, and what the shell must do about it:

1. **Privacy Blackout does not exist.** Nothing stops capture. The shell shows no Blackout
   badge and no key for it, and the chat panel says once, in words, that this desktop cannot
   hide the screen from programs. Today `trellis-ai` reads "no supervisor" as "no blackout"
   (`desktop.rs:127`): correct, but silent.
2. **Capture is not limited to trusted tools.** On wlroots compositors any client may capture
   unless it sits in a `security-context`. "The AI sees the screen only through `trellis-shot`"
   becomes "like every program you run". Say so in the README; nothing to refuse.
3. **A click may not be a click.** Sway and others offer virtual keyboard and pointer to every
   client; Trellis offers neither. A program of the same user could press the approve button.
   So outside Trellis, actions that need a card (terminal commands, opening things) are **off
   unless the user turns them on**, and the card says the approval cannot be proven here.
4. **Locked means locked only if the compositor keeps its word.** `ext-session-lock` is the
   right protocol and safe where implemented; the shell's own rules (panel closes on lock,
   notifications held) depend on being *told* about the lock. Without the supervisor it reads
   logind's `LockedHint`, and if it cannot, it treats the session as possibly locked for
   anything that speaks or shows message text.
5. **The sandbox is unchanged**: Landlock and seccomp are the kernel's. This is the one
   guarantee that travels whole.

## 3. Standards audit (Rule #10)

Ranked by what users and applications notice. "Track" says where it belongs in the order of work.

| # | Standard | State in Trellis | Who notices | Track |
| :-- | :-- | :-- | :-- | :-- |
| 1 | **xdg-desktop-portal** (ScreenCast, Screenshot, FileChooser, OpenURI, Settings/colour scheme, GlobalShortcuts) | `XDG_CURRENT_DESKTOP=Trellis` is set and `trellis-portals.conf` is mentioned (`systemd/trellis-session:30`), but no such file is installed | Screen sharing in browsers and calls, Flatpak apps, dark-mode detection | daily driver: with screen sharing. Ship a `trellis-portals.conf` (gtk backend for files and settings) early; it is a file, not code |
| 2 | **Primary selection** (`wp-primary-selection`) and **data-control** (`ext-data-control-v1`) | neither; `PrivacyGate` already has the rules (STATUS, open problems) | Middle-click paste; every clipboard manager | daily driver: primary selection is planned; add data-control behind the gate |
| 3 | **`xdg-activation-v1`** | missing | Clicking a notification or a link does not raise the app | daily driver, small |
| 4 | **`ext-workspace-v1`**, **`ext-foreign-toplevel-list`** on the normal socket, **`wlr-foreign-toplevel-management`** | missing / capture socket only / missing | Every third-party bar, dock and switcher | this plan, step 9 |
| 5 | **Fractional scale**, **cursor-shape**, **presentation-time** | missing | Blurry or oversized apps on HiDPI; cursor themes; video pacing | daily driver |
| 6 | **Pointer constraints + relative pointer**, **keyboard-shortcuts-inhibit** | missing | Games, VMs, remote desktops | daily driver: constraints are planned |
| 7 | **`text-input-v3` / `input-method-v2`** | missing | Anyone typing CJK or using an on-screen keyboard | after gestures |
| 8 | **`wlr-output-management`** | missing; `xdg-output` present | kanshi, wdisplays, docking | with "second screen" |
| 9 | **`wp-security-context-v1`** | missing; Trellis uses a second socket instead | Flatpak cannot mark its apps as sandboxed | after portals |
| 10 | D-Bus: `org.freedesktop.ScreenSaver` (inhibit), MPRIS in the bar, `org.freedesktop.impl.portal.*` | not present (`idle-inhibit` covers Wayland apps only) | Video players that inhibit over D-Bus; media keys | shell, small |

Already followed: `wlr-layer-shell`, `ext-session-lock`, `ext-idle-notify`, `idle-inhibit`,
`xdg-decoration`, `viewporter`, `linux-dmabuf`, `ext-image-copy-capture`, desktop entries and
`Exec=` codes, XDG autostart, base directories, icon themes (tray), notifications, SNI and
dbusmenu, logind, UPower, power-profiles.

**Own interfaces that are justified** (each should say so in its module docs, per Rule #10):
- *Supervisor socket* (state graph, config, roles): no standard carries privacy state, AI
  status, validated config and approvals. Keep; but tags and windows must **also** go out as
  `ext-workspace` and foreign-toplevel.
- *Trusted capture socket*: the standard protocol on a second socket. `security-context` solves
  the opposite problem (marking the untrusted). Keep, add `security-context` beside it.
- *Approval path* (`proto/confirm.rs`): no standard binds a decision to one proposal held
  outside the asking program. Keep.
- *Power menu over stdin/stdout*: only the compositor knows what would be lost. Keep.
- *Chat signal datagram*: half justified. Toggling is what a key binding running
  `trellis-shell --chat` does anywhere; the Blackout and lock flags are the part with no
  standard. Keep, and keep the plain toggle working without it.

**Own interface where a standard exists:** `t1:<id>:<generation>` inside the toplevel
identifier is allowed by the protocol (the string is opaque) but makes `trellis-shot --window`
useless elsewhere; accept any identifier, app id or title as well.

## 4. The pieces worth having

Ranked by value to others against effort. "Shim" means the old path keeps working through a
`pub use`, so no other file changes.

**1. `trellis-sandbox`** (exists; half a day). Run a program so it cannot touch your files,
sockets or network beyond what you grant.
`SandboxPolicy::baseline(scratch)`, `.validate(&HostLayout)`, `LaunchSpec::to_args()`, the
`trellis-sandbox-exec` launcher; or `enforce::restrict_self(&policy)` in your own process.
Must not depend on: anything in the workspace, `serde`, an async runtime. Change: read the two
directories itself, drop `trellis-proto` (this is the one place where the common crate should
go: a security boundary is read line by line, and most of its 50 crates arrive through proto).
Falls out: a smaller thing to audit; `trellis-mcp` and the supervisor are unaffected.

**2. `trellis-tray`** (from `shell/src/tray/`, 5,274 lines; one day, shim). A system tray host:
StatusNotifierWatcher + host + dbusmenu on a `zbus` thread, icon lookup, menu model.
A spawn function returning `TrayHandle` (as `notify::spawn_on` does), `TrayItemView`, `TrayCommand`, `MenuSnapshot`,
`icon::{IconLookup, IconImage}`. Must not depend on: `trellis-proto` (only `BarEdge` is used,
`menu_ui.rs:28`; pass it in), Wayland, a toolkit. The menu's *drawing* (`menu_ui.rs`) stays in
the shell or goes behind a `draw` feature. Falls out: any Rust bar gets a tray.

**3. `trellis-notify`** (from `shell/src/notify/`, 3,778 lines; one day, shim). A notification
daemon without a face: the D-Bus service, sanitising of untrusted content, rate limit, timers,
history, do-not-disturb, lock holding.
`notify::spawn_on(...) -> NotifyHandle`, `Center::{view, generation}`, `Action`, `CloseReason`.
Must not depend on: Wayland, proto (two default constants, `center.rs:247-249`). `card_ui.rs`
as for the tray menu.

**4. `trellis-draw`** (from `shell/src/{text,canvas,pixel_font}.rs`, 1,929 lines; one day,
shim). Text and shapes on a `wl_shm` buffer without a GPU: fontconfig lookup, shaping
(`harfrust`), anti-aliased glyphs (`skrifa`, `vello_cpu`), a built-in pixel font that cannot
fail, bounds-checked fills and rounded pills.
`TextRenderer`, `font_px`, `Canvas`. Must not depend on: `egui` (these three files use it for
`Color32` only; take `ecolor`, the same type), Wayland, proto. Falls out: 2, 3 and the lock screen can carry
their drawing without the shell.

**5. Features, not crates** (half a day each):
- `trellis-shell`: `preview` (the `eframe`/`wgpu` window, used only in `main.rs:110-233`),
  **off by default**; `widgets` (drawer and widgets with `trellis-rhai-host`, Rhai, SQLite),
  on by default. Falls out: the packaged shell stops building `wgpu`; someone who wants the
  bar and lock builds neither. Measure both.
- `trellis-speak`: `voice` (default) gates `cadenzia`, `worker`, `player`, `share`. Without it
  the crate is `units`, `pieces`, `quiet`, `lexicon`: pure text and samples.
- `trellis-mcp`: `launch` (sandbox) and `desktop` (the `trellis-client` error variant and the
  Blackout check), both default. Without them: `jsonrpc`, `protocol`, `client`.

**6. `trellis-lock`** (from `lock_screen.rs` + `pam.rs`, 2,104 lines; one day). A screen locker
for any `ext-session-lock` compositor, with password and fingerprint at once. A program
crate; `trellis-shell --lock` stays and calls it. Depends on `trellis-draw`, proto for theme
config. Falls out: the piece an outsider is most likely to want as a program.

**7. `trellis-wm-kit`** (from seven Smithay-free files of `trellis-comp`, about 3,100 lines; one
day, shim; `layer_geometry.rs` takes `OutputInsets` from `workspace.rs`, which moves with it). The parts of a compositor that are arithmetic: `Motions<S>` (which window is where
*now*), `LayoutTransactions<S>` (tiles change together, ghosts of closed windows), layer-shell
geometry, the tile solver, tag masks, damage clamping, rounded-shape distances.
Must not depend on: Smithay, tokio, zbus; proto only for `Rect`. Value to others is modest
(people writing a Smithay compositor). **The value is ours:** AGENTS.md wants `cargo mutants`
and Miri on exactly these files, STATUS lists runs skipped for heat, and today each run builds
Smithay. Do it for that reason and measure it.

**8. `DesktopSource` in the bar** (section 2.2; two days plus `ext-workspace` in the compositor).

### What should not be split

- **`trellis-proto`.** Accepted as the common crate; section 5.
- **The chat panel** (14,386 lines). One user, moving fast, on two branches now. Its reusable
  ideas (settle time before a button counts, markdown to pixels) are patterns to document.
- **Approval cards as a library.** Their worth is the whole path: the proposal held by the
  supervisor, the panel above everything, the compositor offering no synthetic input. Lift
  `Card`'s rules out of that and what remains is a button with a delay.
- **The capture protocol handlers** (`capture_protocol.rs`, bound to `HeadlessWaylandState`).
  Making them generic is Smithay's delegate pattern and several days; the right home is
  Smithay upstream. Check what upstream has before spending a day here.
- **`workspace.rs`, `wayland_headless.rs`, the supervisor, workbench, workshop, rhai-host,
  boot-guard, widgets, power menu, note popup.** They are the desktop.
- **One repository or one binary per program.** COSMIC has
  [31 repositories](https://github.com/pop-os/cosmic-epoch/blob/master/.gitmodules) and a team.
  `trellis-shell` as one multi-call binary shares its pages in memory and reloads as one.
- **Feature flags beyond the four above.** Each flag is a build nobody tests unless a check
  does (section 7).

Where splitting makes Trellis worse: every crate is a manifest, a `//!` page, an example and a
line in the dependency test to keep true; moved files break `git blame` and collide with five
branches; and published crates turn every rename into a version question. The list above stops
at seven for that reason.

## 5. `trellis-proto` as the common crate

**Verdict: good enough to share, with documentation work and three moves.**

- *Weight:* 39 crates, none heavy; `tokio` already optional. No Wayland, no sockets. Fine.
- *Shape:* 40 flat modules, and the message modules are knotted (`ai_actions`, `confirm`,
  `terminal_command`, `documents`, `ipc` all import each other), so a split would have been
  one crate anyway.
- *What an outsider cannot tell today:* which parts are safe to build on. Say it in `lib.rs`,
  in three groups:
  1. **Tools** (stable, useful alone): `xdg`, `runtime_paths`, `desktop_exec`, `desktop_apps`,
     `daylight` + `zone_place`, `clock`, `line_reader`, `Rect`.
  2. **Configuration**: `config` and the `*_config` modules; the file format users write.
  3. **Trellis's own messages**: `ipc`, `state`, `ai_*`, `confirm`, `documents`,
     `terminal_command`, `workshop_call`, `power_menu`, `chat_signal`, `speech`, `capture`.
     Each change here can break a running session; outsiders use them at their own risk.
- *Versions:* keep what exists and write it down in one table: the supervisor handshake
  (`CURRENT_PROTOCOL_VERSION` 0.1.6, minor must match before 1.0, `contracts.rs`), AI events
  (`AI_EVENTS_VERSION`), capture (`CAPTURE_CONTRACT_VERSION`), chat signal (`trellis-chat/1`),
  speech (none, by design). These are **wire** versions and stay separate from the crate's
  version. Live reload does not depend on the crate's shape: its checkpoint version is in
  `trellis-comp/reload.rs:55`. The one rule to add: a change to a group-3 type bumps its wire
  constant in the same commit.
- *Moves, because they clearly do not belong:* `tool_lifecycle` (465 lines) is used only by
  `trellis-rhai-host`: move it there. `claude_cli` (487 lines) is not a message between
  processes but shared know-how of `trellis-ai` and `trellis-workshop`: move to `trellis-ai`
  when workshop next changes (low priority). `contracts::{CompositorBackend, ConfigStore}`:
  one user (`workspace.rs`); keep, but stop presenting them as the swap point for the system.
- *Fix the claim:* `lib.rs` says "no I/O outside three modules"; true, so say it as the rule.
- *Not now:* a `schema` feature for `schemars` (niri-ipc has one); only if published.

## 6. Rules for new code (for AGENTS.md, under Rule #11)

1. **A crate of its own when** the code has a second user or could have one outside Trellis,
   needs none of {supervisor, compositor, shell} running, and is past 500 lines. Otherwise a
   module.
2. **Dependencies point down:** tools (`sandbox`, `draw`, `wm-kit`) → `trellis-proto` →
   libraries (`tray`, `notify`, `mcp`, `client`) → programs (`shell`, `comp`, `ai`, …).
   Nothing depends on a program. Only `trellis-comp` may depend on `smithay`; only shell-side
   crates on `smithay-client-toolkit`; `trellis-sandbox` on nothing of ours.
3. **A piece learns about Trellis through its arguments.** Paths, theme and limits come in as
   values with a neutral default; state comes through a trait the caller implements
   (`DesktopSource`, `Authenticator`, `Clock`); what it reports goes out as events on a channel.
   No piece opens the supervisor socket except through `trellis-client`.
4. **Standard first** (Rule #10): a program uses the standard protocol where one exists and
   reaches for Trellis's own only for what it lacks, and then says what is missing instead of
   failing when Trellis is not there.
5. **Features only for weight**: a GPU, a model runtime, a script engine, a second process.
   Never for behaviour. Every feature has a line in the build check.
6. **Each piece ships** a `//!` page (owns / does not own / needs at run time), one
   `examples/` program under 60 lines that runs without Trellis, and a README paragraph.
7. **Versions:** the workspace version is the version of every crate; before 1.0 a minor bump
   may break. Wire formats have their own constants and never follow the crate version.

## 7. Order of work

Each step is at most a day, leaves `dev` releasable, and ends with `./scripts/verify.sh`. The
existing end-to-end pixel tests are the "pixels identical" check; steps marked *moves* must
not change one line of logic. **Collides** names the branch to wait for or warn.

| # | Step | Check beyond verify.sh | Collides |
| :-- | :-- | :-- | :-- |
| 1 | Dependency test (section 8) with today's graph as the allow-list | It fails when a forbidden edge is added by hand | none |
| 2 | `trellis-proto` docs: three groups, version table; move `tool_lifecycle` | `cargo doc`; rhai-host tests | `lib.rs` is edited by **idle-chats** and **workshop-printers** (each adds a module): do the doc header only, after they merge |
| 3 | `trellis-sandbox` without proto; example `run_confined.rs` | `cargo tree -p trellis-sandbox` before/after; sandbox tests | **workshop-printers** touches `seccomp.rs` (one file): low |
| 4 | Features: `trellis-speak/voice`, `trellis-mcp/{launch,desktop}` | `cargo check --no-default-features` for both added to verify.sh | none |
| 5 | `trellis-shell`: `preview` (eframe) off by default; touches `Cargo.toml` and `main.rs` only | `cargo build --timings`, crate count and binary size before/after; package still installs `trellis-shell`; pixel tests | none |
| 6 | `trellis-draw` (*moves*, shim); in its three files `egui::Color32` becomes `ecolor::Color32`, the type `egui` re-exports | pixel tests; `cargo tree -p trellis-draw` has no `smithay`, no `egui` | none with the shim |
| 7 | `trellis-tray`, then `trellis-notify` (*moves*, shim), one day each | the D-Bus tests (`bus_tests.rs`, `bus_stress_tests.rs`) move with them and pass; example bar-less tray lister | none with the shim |
| 8 | `trellis-lock` program; `--lock` calls it | lock e2e tests; on hardware: password, fingerprint, idle lock (milestone package) | none |
| 9 | `ext-workspace-v1` and foreign-toplevel on the normal socket in `trellis-comp`, both behind the lock and Blackout gates | headless test with a real client; Waybar on the nested compositor | **daily driver** (`wayland_headless.rs`): give this step to that track, after pointer constraints |
| 10 | `DesktopSource` with the Trellis source only (pure refactor of `bar_loop`) | pixel tests of the bar unchanged | none |
| 11 | The `wayland` source, tested against **our own** compositor from step 9; capability hiding; the wording of section 2.4 | bar e2e with the supervisor stopped; then Sway and niri by hand | **idle-chats**, **web-lookup** for the chat panel's wording |
| 12 | `trellis-wm-kit` (*moves*, shim) | `cargo mutants -f` time on `layout.rs` before/after; comp pixel tests | **daily driver**: mouse move/resize may edit `layout.rs`, `transaction.rs`; do it between two of its steps, announced |
| 13 | `trellis-shot`: fall back to `$WAYLAND_DISPLAY`, accept app id, title or identifier | on Sway by hand | **daily driver** screenshots step: hand over |
| 14 | README "Take a piece", Arch split package | `makepkg`, `pacman -U`, smoke test, reload | **readme-demo** edits README |

Steps 1 to 8 and 10 can start today (2 after the two branches that edit `proto/lib.rs`). 9, 12
and 13 belong in the daily-driver queue; 11 waits for the chat branches. The standards of section 3 (portal config, activation, data-control) are
that track's, in the order of the table.

## 8. Keeping the boundaries

`scripts/check-deps.sh`, called from `verify.sh` before clippy. It needs only `cargo metadata`
and `python3`, runs offline in under a second, and reads the rules from a table at its top:

```sh
#!/bin/sh
# Fails when a crate gains a dependency its row does not allow. Normal dependencies only.
cargo metadata --offline --format-version 1 --no-deps | python3 -c '
import json, sys
ALLOW = {  # crate: workspace crates it may depend on
  "trellis-sandbox": set(), "trellis-draw": set(), "trellis-wm-kit": {"trellis-proto"},
  "trellis-proto": set(), "trellis-tray": {"trellis-draw"}, "trellis-notify": {"trellis-draw"},
  "trellis-client": {"trellis-proto"},
  "trellis-mcp": {"trellis-proto", "trellis-client", "trellis-sandbox"},
  # ... one row per crate; programs last
}
ONLY = {  # external crate: the only workspace crates that may name it
  "smithay": {"trellis-comp"}, "eframe": {"trellis-shell"}, "cadenzia": {"trellis-speak"},
  "smithay-client-toolkit": {"trellis-shell", "trellis-lock"}, "rhai": {"trellis-rhai-host"},
}
pk = json.load(sys.stdin)["packages"]; ws = {p["name"] for p in pk}; bad = []
for p in pk:
    for d in p["dependencies"]:
        if d["kind"] is not None: continue            # dev and build dependencies are free
        n = d["name"]
        if n in ws and n not in ALLOW.get(p["name"], ws): bad.append((p["name"], n))
        if n in ONLY and p["name"] not in ONLY[n]: bad.append((p["name"], n))
for a, b in bad: print(f"boundary: {a} must not depend on {b}")
sys.exit(1 if bad else 0)'
```

`cargo-deny`'s `bans.deny` with `wrappers` can express the `ONLY` half; the script is preferred
because it has no tool to install and one table to read. Beside it, verify.sh gains
`cargo check -p <crate> --no-default-features` for each crate with features (step 4, 5), so a
flag cannot rot.

## 9. How people take a piece

- **All of Trellis:** the Arch package, as today.
- **A program:** an Arch split package from one `pkgbase` (`trellis-shell`, `trellis-lock`,
  `trellis-speak`, `trellis-shot`, `trellis-sandbox`, `trellis-comp`, and `trellis-desktop`
  depending on all), or `cargo install --git https://github.com/JazzplayerL9/trellis trellis-lock`.
- **A library:** a git dependency on a tag first,
  `trellis-tray = { git = "…/trellis", tag = "v0.2.0" }`. crates.io later and only for the
  pieces with a small face (`sandbox`, `draw`, `tray`, `notify`, `mcp`, `wm-kit`); anything that
  depends on `trellis-proto` needs proto published first.
- **README:** one table, "Take a piece": name, one sentence, what must be running (nothing /
  a Wayland compositor with X / Trellis), how to get it, link to its example. And one honest
  line: tested daily on one laptop; on other compositors, tested by hand or not at all.

**For the user to decide** (my recommendation in brackets):
1. Publish on crates.io at all, and when? [Not yet. Git tags until two pieces have an outside
   user or three months of unchanged faces. `cadenzia` shows the account exists.]
2. The names. `trellis` on crates.io is an Adafruit keypad library; all `trellis-*` names
   checked are free today. [Keep `trellis-*`; reserve nothing until publishing.]
3. What is promised to outsiders? [Nothing but honesty: "0.x, may break in any minor, pin the
   version", niri-ipc's wording. Issues welcome, no support promise.]
4. Is "the shell on other compositors" a goal or a courtesy? It costs steps 9 to 11 and a
   standing duty to keep the wording of section 2.4 true. [A goal for bar, lock, tray and
   notifications; a courtesy for the chat panel, with approvals off by default there.]
5. May `preview` be off in the package, and `trellis-sandbox` leave the common crate? [Yes to
   both.]

## 10. What others do

- **Smithay**: one crate, [about 25 features](https://github.com/Smithay/smithay/blob/master/Cargo.toml),
  every backend and protocol optional; "[not a framework and does not impose constraints](https://github.com/Smithay/smithay/blob/master/README.md)";
  `anvil` as the sample compositor. *Copy:* weight behind features, a runnable example as the
  proof a piece stands alone, state types generic over the user's type (`Motions<S>` already
  is). *Avoid:* its feature count; nobody tests the combinations.
- **wlroots**: "[Pluggable, composable, unopinionated modules](https://github.com/swaywm/wlroots/blob/master/README.md)
  … about 60,000 lines of code you were going to write anyway", and it names standardising
  portable protocol extensions as a goal. *Copy:* that sentence as the test for a piece, and
  putting new protocols where others can adopt them. *Avoid:* nothing here; it is the model
  for `trellis-wm-kit`'s scope.
- **niri**: one repository, [three workspace crates](https://github.com/YaLTeR/niri/blob/main/Cargo.toml)
  (`niri-config`, `niri-ipc`, visual tests). `niri-ipc` is published and
  [says plainly](https://github.com/YaLTeR/niri/blob/main/niri-ipc/src/lib.rs) it "follows the
  niri version. It is **not** API-stable in terms of the Rust semver", pin with `=`.
  *Copy:* exactly this for `trellis-proto` and question 3; the small number of crates.
  *Avoid:* pinning Smithay to a git revision if anything is to go on crates.io (a published
  crate cannot have git dependencies).
- **COSMIC**: [31 repositories](https://github.com/pop-os/cosmic-epoch/blob/master/.gitmodules),
  own protocols in [`cosmic-protocols`](https://github.com/pop-os/cosmic-protocols), and
  `cosmic-comp` depends on `libcosmic` and `cosmic-protocols` by
  [git with no revision](https://github.com/pop-os/cosmic-comp/blob/master/Cargo.toml).
  *Copy:* a program per job that also runs elsewhere (their panel and notifications use
  layer-shell). *Avoid:* the repository count, unpinned git dependencies, and private protocols
  where a standard is coming: per the tables above COSMIC now serves `ext-workspace` and
  `ext-foreign-toplevel-list` beside its own protocols (their history was not read for this plan).
- **quickshell**: one toolkit with standard services (tray, PipeWire, UPower, MPRIS, PAM) and
  [workspace modules per compositor](https://quickshell.org/about/) ("Hyprland, I3, and Sway").
  *Copy:* services as libraries with no opinion on drawing (pieces 2 and 3). *Avoid:* one module
  per compositor; `DesktopSource` has two sources, Trellis and the standard, and stops there.
