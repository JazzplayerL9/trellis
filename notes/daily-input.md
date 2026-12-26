# daily-input: hand-off notes (keep current)

Goal: daily-driver input track, parts A to D, then hand back to the coordinator.
A mouse move/resize; B primary selection + X11 PRIMARY; C pointer constraints + relative pointer;
D cursor shape + xdg-activation (urgent only without a fresh user action).
Worktree: the one with branch `daily-input` checked out. Nothing is pushed or installed.

## Design
- `crates/trellis-pointer`: pure geometry and rules. Depends on trellis-proto for `Rect` only.
- A: `trellis-comp/src/wayland_headless/pointer_drag.rs`, `workspace/drag_ops.rs`, `cursor.rs`.
  Own drag state instead of a Smithay grab; no client has the pointer meanwhile. Checked before every
  step: lock, blackout start, window gone/hidden/fullscreen/tiled<->floating. Also ended by reload,
  VT switch, nested focus loss, output change. Wayland resizes: one configure in flight, the frame
  follows the size the client commits. X11: at once. Tiles: left swaps, right sets the master share.
- B: generalise the clipboard bridge functions by `SelectionTarget`; same focus and lock gates; a
  primary selection must NOT lift the post-blackout clipboard mask (it is no copy).
- C: `wayland_headless/pointer_constraint.rs`, region + confine in trellis-pointer. Active only if the
  surface has pointer AND keyboard focus, unlocked, no drag. Pressing Super releases it until the
  window is clicked again. Hint applied when the client gives the lock up. `cursor_image` Hidden.
  Relative motion needs unaccelerated deltas + time from libinput.
- D: cursor_image Named -> CursorShape; activation focuses only if the token was made by the focused
  window for a real press and the user has pressed nothing since; AI windows only urgent.

## State: A to D done, handed back
Branch `daily-input`, four commits on dev c51d9b0: 614ef87 (A), efd35bc (B), 349a399 (C), 6a7242a (D).
Not pushed, not installed. verify.sh at 6a7242a: exit 0, 2003 tests passed, 8 ignored.
Deliberate breaks: 52 caught (breaks.py, breaks2.py); three tests were extended for it, and three
lines whose removal changed nothing were taken out. Not proved: anything on real hardware, real games, a real touchpad.
verify.sh must run WITHOUT TMPDIR in a hidden folder.

## Next step
Merge into dev; try on the real desktop (list in the report). Then the pieces below.

## After A to D (from the coordinator; not started, separate hand-back)
ext-workspace-v1 + foreign-toplevel management + data-control behind the lock/blackout gates
(modular/PLAN.md step 9); `input.xkb_layout` working with the system layout as default; key bindings
as one data table (launcher, Super+/ key sheet, changeable keys); offer network/Bluetooth applets at
first start (easy/AUDIT.md).
- verify.sh must run WITHOUT TMPDIR=~/.cache/tm (hidden folder: two trellis-ai tests refuse it). Running: final.sh, logs ~/.cache/tm/final.log and verify.log.
