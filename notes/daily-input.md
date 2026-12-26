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

# floating-layout (branch, from dev c5e219a)
Code: workspace/floating.rs (floats, places, toggle, raise), wayland_headless/stacking.rs, tests/floating_layout_e2e.rs.
Next: queue turn (cmd = fmt, clippy, tests, doc), breaks3.py, commit, delete target/, hand back.

# Note: the divider drag is not smooth with a slow client (reading only, nothing built)
What happens per step (`pointer_drag.rs` `drag_step`/`split_step`, `layout_txn.rs`, `transaction.rs`):
1. Pointer motion does nothing by itself for a split. Once per pump, and only while NO layout
   transaction is pending, `split_step` takes the newest pointer position and sets `mfact`.
2. `relayout_all` changes both columns; `push_all_toplevel_configures` sends every tile whose size
   changed a configure; `record_layout` starts a transaction with all of them.
3. Until ALL have acked and committed, or 200 ms are over (`LAYOUT_TRANSACTION_TIMEOUT`), both
   columns are drawn at the OLD places with the OLD buffers (`presented_wm_state`).
4. Then both jump, and step 1 runs again. So the divider moves at the rate of the slowest client:
   with a client that needs 80 ms per size, about 12 steps a second, at worst 5. The pointer moves
   smoothly meanwhile, which makes the lag visible. Newest-only sending is already right.
Others (sources read 2026-12-25):
- niri (`window/mapped.rs` `configure_intent`, GPL, behaviour only): one size on its way per window;
  the next is sent when the last one was committed. Its comment says this also keeps interactive
  resize transactions consistent, so it waits for clients too.
- Mutter (`meta-window-wayland.c`, GPL, behaviour only): has a "tile match" and treats that
  neighbour as being resized as well during the drag.
- Hyprland (`src/render/pass/SurfacePassElement.cpp`, BSD-3): the frame does not wait. A surface that
  is too large is cropped to it (`squishOversized`); one that is too small is centred, except during
  an interactive resize, when it stays at the top left. That is the model proposed here.
Smallest change (only for `What::Split`; every other relayout keeps its transaction):
1. During the split the frames are live: `split_step` runs on every motion, and `record_layout`
   notes the new rectangles as shown without starting a transaction (a flag from `is_dragging_split`).
   Frames, borders and gaps then follow the pointer at once.
2. Configures are held back per window: skip the size in `push_all_toplevel_configures` while the
   last one is unanswered, send the newest at its commit. `FloatingResize::waiting` does this for one
   window; make it a small map window -> (serial, since), with the same timeout.
3. Drawing: the last buffer stays at its top-left at its own size, cropped by the frame's clip (the
   clip exists). Where the frame is larger, fill first: `SceneNode::backing` exists for fullscreen
   (black); give it a colour. The theme's window background is the cheap choice; the buffer's edge
   colour is nicer, easy for shm but needs a read-back for dmabuf, so not in the first version.
4. On release: one ordinary relayout with its transaction to settle both sizes.
Risks: a window's own right edge (scroll bar) is cropped or lags until it answers; X11 has no
serials, so use its buffer size as `ReadyWhen::BufferSize` does. Pointer hits use the core's
rectangles, which are then the shown ones.
Tests: a client that never answers: the frame follows anyway and exactly one configure is
outstanding; after an answer only the newest size is sent; the gap has the fill colour; the
release settles; and the tests of the present transactions stay as they are.

# floating-layout: DONE, commit f919536 on branch floating-layout. Handed back.
Clippy, tests of trellis-comp and trellis-proto (783 passed, 1 ignored), cargo doc: clean. 15 breaks caught
(breaks3.py, breaks4.py). verify.sh not run (coordinator). target/ deleted.
Next on this track, only when asked: the divider note above.
