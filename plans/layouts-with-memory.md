# Layouts with memory: tree, scrolling, zones

Design of 2027-01-01. Built since: steps 1 to 4, 6 and 7, and step 5 in part (`even`, `main`). Open: [PUNCHLIST.md](../PUNCHLIST.md).
Continues `plans/tiling.md` (step 11). Trellis paths are under `crates/`.

## 0. What was read

Upstream, default branch as fetched on 2027-01-01 (commit ids were not recorded):

| Project | Licence | Files opened | How far |
|---|---|---|---|
| Hyprland | BSD-3 (code reusable with notice) | `layout/algorithm/tiled/dwindle/DwindleAlgorithm.{cpp,hpp}` | whole |
| | | `tiled/scrolling/ScrollingAlgorithm.{cpp,hpp}` | header whole; adding, removing, view fitting, tape movement, snapping; message names only |
| | | `ScrollTapeController.cpp` (fit and centre), `layout/algorithm/Algorithm.cpp` (`updateTiledAlgo`) | those parts |
| sway | MIT (reusable with notice) | `input/seatop_move_tiling.c` | whole |
| | | `commands/resize.c` (`container_resize_tiled`), `tree/container.c` (split, flatten, reap), `tree/view.c` (where `view_map` puts a window) | those parts |
| niri | GPL-3 (behaviour only) | `layout/scrolling.rs`: state, view-offset rules, adding and removing columns, gestures | about a fifth of 5,800 lines |
| | | wiki: Design Principles (whole), Gestures (whole), Layout configuration (headings, defaults) | |
| KWin | GPL-2 (behaviour only) | `tiles/tile.cpp`: arrange, manage, least sizes, interactive tiling; `tiles/tilemanager.cpp`: load and save; `plugins/tileseditor/Main.qml`, `TileDelegate.qml`: controls only | those parts |
| mutter (GNOME) | GPL-2 (behaviour only) | `core/window.c`: tile fraction and tile match | those functions |
| COSMIC | GPL-3 (behaviour only) | `shell/layout/tiling/mod.rs`: data types only | first 350 lines |
| Awesome | GPL-2 (behaviour only) | `layout/init.lua`, `suit/tile.lua` searched | has none of the three |

GNOME has two side-by-side halves that share one fraction and nothing more. Awesome's layouts
are pure functions of the window list. Neither gives anything here.
Not opened: i3, PaperWM, FancyZones, GNOME Shell extensions, niri's renderer and IPC.

Trellis (worktree `clipboard-list`): `trellis-layout` (`types.rs`, `registry.rs`, `host.rs`
whole), `trellis-layout-script` (docs, where memory is passed), `trellis-comp/src/workspace.rs`
(state, map, unmap, view, restore, relayout), `workspace/{layouts,drag_ops}.rs` (most),
`workspace/{window_keys,groups,scene_place,rule_place}.rs` (docs and the functions named below),
`transaction.rs`, `wayland_headless/{pointer_drag,frame_pacing}.rs` (module docs), `reload.rs`
(checkpoint types), `trellis-proto/src/scene.rs` (format), `AGENTS.md`.

## 1. What Trellis has today

- **How a layout is called.** `CompositorCore::relayout_all` (`workspace.rs:1405`) gathers,
  per output, the tiled windows in view from the global `window_order` and calls
  `arrange_tiles` (`workspace/layouts.rs:152`), which calls `Registry::arrange`
  (`trellis-layout/src/host.rs:279`). That calls `Layout::arrange` up to four times with
  different least sizes (`arrange_fairly`) and all of it up to three times with smaller gaps:
  **up to twelve calls for one relayout**.
- **Memory is reserved but dead.** `Memory` (a map of `Value`, 16 KiB cap), `Placement.memory`,
  `Change`, `Layout::{resize, added, removed, message}` and `Info.has_memory` exist. The host
  always passes `&Memory::default()` (`layouts.rs:195`) and throws `Arranged.memory` away. No
  hook is ever called.
- **State per tag.** `ManagedOutput.per_tag_layout: BTreeMap<u16, TagLayoutState>`, keyed by
  the *mask* of viewed tags; `TagLayoutState` is `Copy` (layout, mfact, nmaster). Viewing tags
  1 and 2 together is another key than tag 1. A window may be on several tags.
- **Sizes** belong to windows (`ManagedWindow.weight`) and the master share to the workspace.
  Mouse and keys go through `grip_tile`, `pull_grip`, `resize_focused` (`drag_ops.rs`), which
  work from the rectangles (tiles that share a row or column), not from the layout.
  `swap_tiles` swaps two entries of `window_order` and their weights.
- **Least and greatest sizes** are the host's business (`host.rs`): a layout gets `Tile.min`
  and is asked again with smaller wishes; a window with a greatest size stands in the middle
  of its place.
- **Groups.** A group is one tile. When another tab is shown, *the tile's window id changes*
  in place (`groups.rs` `trade`, `replace_tab`). A swallowed terminal is replaced the same way.
- **Dragging.** A tile swaps with the tile the pointer enters, at once; an outline shows its
  place after 9 px (`pointer_drag.rs`).
- **Reload.** `ReloadCheckpoint` keeps the per-tag map and, per window, slot, tags, share, tab.
  Windows come back **one at a time with new ids** and are sorted by `restore_slot`.
- **Scenes** name windows by application id or terminal folder (`sizes`, `groups`, `master`).
- **Scripts** get no memory; their answer is kept for the same windows.
- **Checks that assume tiles are on screen:** `host.rs` `checked` refuses a rectangle that is
  nowhere on the output and cuts the others to it; `moved_inside` pushes tiles back in.
- **Touchpad gestures** are not handled at all; `three_finger_tag_swipe` is "not used yet".

## 2. One interface for layouts that remember (question 4)

Keep the shape the crate already has: a layout is stateless, memory goes in and comes out. It
stays usable alone, with no Wayland types. Six additions, one removal.

```rust
pub enum Value { /* as now */, Window(u64), Reserved(String) }

impl Memory {
    pub const MAX_DEPTH: usize = 32;                 // checked on load and before keeping
    pub fn windows(&self) -> Vec<u64>;               // every Value::Window in it
    /// Window(id) -> Reserved(name) for a file; ids without a name are left out by the layout later.
    pub fn detached(&self, name_of: &dyn Fn(u64) -> Option<String>) -> Self;
    /// The first Reserved(name) becomes Window(id). `false` if there is none.
    pub fn claim(&mut self, name: &str, id: u64) -> bool;
}

pub struct Input<'a>  { /* as now */ pub expecting: bool }  // windows are still coming back
pub struct Placement  { /* as now */ pub order: Option<Vec<u64>> }  // the tiling order this stands for
pub struct Change     { /* as now */ pub focus: Option<u64> }
pub struct Info       { /* as now */ pub overflow: bool }    // rectangles may lie outside the area
pub struct Drop       { pub outline: Rect, pub change: Change }

pub trait Layout {
    fn info(&self) -> Info;
    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError>;
    fn resize(&self, input: &Input<'_>, at: usize, edges: Edges, by: (i32, i32)) -> Option<Change>;
    fn message(&self, input: &Input<'_>, text: &str) -> Result<Option<Change>, LayoutError>;
    /// Tile `at` is sent one step in a direction. None: the host swaps by rectangles, as now.
    fn moved(&self, input: &Input<'_>, at: usize, to: Direction) -> Option<Change> { None }
    /// Tile `at` is held over `point`. What would happen if it were let go; None: swap on entering.
    fn drop_at(&self, input: &Input<'_>, at: usize, point: (i32, i32)) -> Option<Drop> { None }
    /// The view is pushed by `by` pixels; `end` carries the speed when the fingers lift.
    fn scrolled(&self, input: &Input<'_>, by: (f64, f64), end: Option<(f64, f64)>) -> Option<Change> { None }
}
```

Remove `added` and `removed`. They cannot work alone: a window opens or closes on a tag that is
not in view, or is seen in a second view (tags 1+2), and no event reaches that view's memory.

**The rule instead: `arrange` reconciles.** Every layout with memory compares the window ids in
its memory with `Input.tiles` and repairs its memory before it places anything:

- R1. Equal sets, equal order: nothing to do.
- R2. An id is gone and a new id stands at the same place of the tiling order: the new one
  takes its place unchanged (tab switch, swallowing).
- R3. Other ids that are gone are removed, by the layout's own rule.
- R4. Other new ids are put in next to the tile before them in the tiling order (after them, if
  first), by the layout's own rule.
- R5. Equal sets, other order (the host swapped tiles): the windows are dealt out again to the
  places in tiling order. The shape does not change.
- `Reserved` entries are kept but take no room while `Input.expecting`; otherwise removed.
- Memory that cannot be read counts as none: the layout starts from the tiling order.

**Invariant: the layout's own order (tree leaves left to right, columns then rows) is the
tiling order.** Where R3/R4 or a command changes it, the layout returns `Placement.order` or
`Change.order` and the host adopts it. Everything that works on the order or on rectangles
(focus and swap by direction, next/previous, `Super+Tab`, scene master, rules) then needs no
knowledge of the layout. Test the invariant after every operation; it is the main safeguard.

**Why window references are a `Value` of their own.** The host can then, for any layout and for
scripts, find them (drop memory whose windows are all gone), turn ids into names for a file,
and hand a returning window its place, without understanding the layout's format.

**Host side, in the crate:** `Registry::ask(id, request, question) -> Option<Change>` builds the
same `Input` as `arrange` (clean parameters, least sizes with gaps) for `resize`, `message`,
`moved`, `drop_at`, `scrolled`, and checks the answer: `order` is a permutation of the tiles,
`focus` is a tile, shares are finite, memory fits in size and depth. `Registry::arrange` passes
`order` through and, for `Info.overflow`, neither refuses nor cuts rectangles outside the area.

**Host side, in `trellis-comp`:** `LayoutHost.memory: BTreeMap<(output, tag mask, LayoutId),
Memory>`, not inside `ManagedOutput` (that struct is cloned on every relayout) and not in
`TagLayoutState` (it is `Copy`). Read in `arrange_tiles`, written back from `Arranged.memory`.
At most 64 entries, least recently used out first; an entry whose windows are all gone is
dropped on unmap. Kept when an output is unplugged (windows come back on re-docking).

**Switching layouts.** Memory is kept under its layout id. Going `tree -> tile -> tree` gives
the tree back, repaired by R2-R5 for whatever changed meanwhile. Hyprland moves every window
from the old algorithm into a new one and loses the tree (`Algorithm.cpp` `updateTiledAlgo`);
this is better and costs nothing. The "next layout" key tries layouts (`step_layout_on`): a
trial must not write memory; store only after the choice is final.

**Scripts (Rhai): yes, through the same trait, last.** `ctx.memory` in, `memory` in the answer,
optional `fn message(ctx, text)` and `fn resize(ctx, at, edges, dx, dy)`; a helper `window(id)`
makes a reference so reload and scenes work. The memory becomes part of the key under which an
answer is kept. Memory is per output, tags and layout, which avoids Hyprland's one Lua state
shared by all workspaces (noted in `tiling.md`). Not `drop_at` or `scrolled` at first: they run
on every pointer motion and the script budget (5 ms, in the main loop) does not allow it.

## 3. Tree (`tree`)

### Data
A binary tree, as in Hyprland's dwindle. Memory, which is also the file format:

```
root = node
node = { window = <ref> }
     | { split = "columns" | "rows", share = 0.1..0.9, first = node, second = node }
next = { side = "left" | "right" | "up" | "down" }     # one-time choice for the next window
back = [ { window, beside, side, share } ]              # at most 8; see "returns"
```

`columns` is side by side, `rows` one above the other. `share` is the first child's part of
the length (Hyprland uses 0.1 to 1.9 of one half; a plain fraction is the same thing and
easier to read). An n-ary tree as in sway, KWin and COSMIC was weighed: it gives equal rows
of three for free, but needs flattening rules (sway `container_flatten`, "i3 doesn't split
singleton containers") and Trellis has `fair` and `columns` for that.

### Where a new window goes
- It splits the **focused tile**; the new window is the second half (right or below). The
  split is `columns` if the tile is wider than high, else `rows` (Hyprland, `splitTop`).
  This falls out of R4 once the host puts a new window after the focused one in the tiling
  order when the layout has memory (one line in `new_window_slot`); rules and a scene's master
  still come first.
- Hyprland's default is the tile **under the pointer**, and the half the pointer is in
  (`addTarget`); it offers `use_active_for_splits` and `force_split` for the above. The
  focused tile is recommended: it is predictable with the keyboard, and a pointer that rests
  somewhere should not decide.
- **Chosen side** (`preselect` in Hyprland): message `next left|right|up|down` sets `next`; the
  next window takes that side of the focused tile, then `next` is cleared. `next off` clears.
- The first window takes the area. With no memory (first use, or after `tile`): windows are put
  in one by one in tiling order, which gives the picture of today's `dwindle`; the first cut is
  at the workspace's master share, so the first window is the large one on the left.
- Hyprland floats a window whose greatest size is below its tile. Trellis keeps it tiled and
  centred, as everywhere else (`host.rs`).

### What each action does
| Action | Result | From |
|---|---|---|
| Close | the sibling takes the parent's place; shares elsewhere stay | Hyprland `removeTarget` |
| Float, then tile again | it returns beside the same neighbour, same side and share, if that neighbour is still there (`back`); else R4 | COSMIC `RestoreTilingState` (behaviour) |
| Swap with next/previous, swap by direction into a non-sibling, drag onto the middle of a tile | the two windows trade leaves; sizes stay with the places (R5) | Hyprland `swapTargets`, Awesome |
| Make master | **swap with the first leaf**, not "move to front": moving to the front would shift every window one place (host: use `swap_tiles` when the layout has memory) | own |
| Move by direction (`moved`) | taken out and put beside the neighbour on that side, on the side it came from; if that neighbour is its sibling, the halves trade; no neighbour: the host sends it to the output there | Hyprland `moveTargetInDirection` |
| Resize, mouse or keys (`resize`) | the edge moves the nearest ancestor split of that axis which has the tile on the matching side; an edge at the screen border stands for the opposite one (Trellis's rule today). `share` stays in 0.1..0.9 | Hyprland `smart_resizing` |
| `flip` | the parent split turns (columns <-> rows) | `togglesplit` |
| `swap` | the parent's halves trade | `swapsplit` |
| `rotate` | a quarter turn of the parent split | `rotatesplit` |
| `root` | trades with the other child of the root, so it gets half the screen | `movetoroot` |
| `share 0.6`, `share +0.05` | the parent split | `splitratio` |
| `even` | every share 0.5; the existing even-out key sends it | own |

`resize` gets the memory **as it was when the drag began** and the total distance since then,
so a drag cannot drift and stops cleanly at a limit. Hyprland adds each motion's delta; sway
first snaps all fractions to whole pixels "to avoid rounding issues". The host keeps the
starting memory beside its `TileGrip`.

### Drag and drop (`drop_at`)
From sway (`seatop_move_tiling.c`) and KWin (`RootTile::interactiveTile`):
- within 30 % of the short side from an edge of another tile: that tile is split and the
  dragged window takes that side (sway 0.3; KWin 0.25);
- the middle: swap (sway; Trellis today);
- within 30 px of the work area's edge: beside everything, as a new root split (sway's
  `DROP_LAYOUT_BORDER`, applied here to the root only);
- on a tab strip: becomes a tab, as today; over its own place or with one tile: nothing, which
  is also how a drag is cancelled (sway refuses these cases on purpose).
The outline shows the landing place and the change happens **on release**, not on entering:
with three zones per tile, swapping on entering would make the tiles jump under the pointer.

### Master, least sizes, groups
- **Master.** `master` in `Info` stays `None`; master count means nothing. The master-share
  keys move the root split. "First in the order" is still the first, largest leaf, so a scene's
  `master` and the master rules keep their meaning.
- **Least sizes.** A subtree needs the sum of its children's least sizes along its split and
  the larger across it. The cut is `share x length`, moved only as far as needed so that both
  sides fit; if they cannot, the length is shared in proportion to the two needs. The stored
  `share` is not changed, so the cut returns when there is room. None of Hyprland, sway or
  COSMIC does this for a tree (as far as read); KWin stops a tile at 100 x 50 or the window's
  least size. It is needed here because the host asks `arrange` again with other least sizes.
- **Groups** are one leaf. A tab switch is R2. Dropping on the tab strip removes the leaf (R3).

### Kept where
- **Per tag and screen:** `LayoutHost.memory[(output, mask, "tree")]`. A view of several tags
  has its own tree, built from the order the first time.
- **Reload:** the checkpoint gets `layout_memory: Vec<{ output, tags, layout, memory }>`
  (`#[serde(default)]`), written with `detached`, each window named `slot:<slot_index>`. After
  the reload `Input.expecting` is set while windows return; each returning window is given its
  leaf with `claim("slot:N", id)` in `apply_restored_window_placement`. Leaves still waiting
  take no room, so nothing jumps twice. When the restore ends (or a time limit passes),
  `expecting` goes off and the leaves left over are removed.
- **Scene file:** a workspace gets an optional `memory`, with the same names as `sizes` and
  `groups`. Starting a scene uses the same `expecting`/`claim` path; saving uses `detached`.
  This is i3's `append_layout` idea (named in `scene.rs`; i3 itself was not re-read).

```toml
[[workspace]]
number = 2
layout = "tree"
[workspace.memory.root]
split = "columns"
share = 0.6
first = { window = "org.kde.kate" }
second = { split = "rows", share = 0.5, first = { window = "~/Projects" }, second = { window = "firefox" } }
```

## 4. Scrolling (`scroll`)

### Data
```
columns = [ { width = 0.5, windows = [ <ref>, ... ] }, ... ]   # left to right, top to bottom
anchor  = <ref>        # a window of the column the view hangs on
offset  = -8           # pixels from that column's left edge to the view's left edge
```
Width is a fraction of the work area; presets 1/3, 1/2, 2/3 and 1, default 1/2 (niri's presets;
Hyprland's default list is the same plus 1.0). Heights inside a column use the per-window
weights and the least-size sharing that exist. The view is stored **relative to the focused
column** (niri: "offset of the view computed from the active column"), so a column opening or
closing to the left never moves the window in use (niri's second principle).

### Rules
- **New window:** a new column to the right of the focused one; nobody else changes size (niri's
  first principle; Hyprland `newTarget`). Into the focused column only by command.
- **Close:** the column goes; columns to the right move up. Focus is Trellis's history, which
  gives what niri builds by hand (`activate_prev_column_on_removal`). The view is clamped so no
  empty strip is left (Hyprland `removeTarget`).
- **The view follows the focus** (`needs_focus`), by niri's `compute_new_view_offset`: a column
  fully in view moves nothing; otherwise the view moves the shorter way until the column is in,
  with the gap beside it; a column wider than the view is left-aligned. Option later:
  `center = never | overflow | always` (both projects have it). When the focus came from a
  **button press**, the host arranges only on release (Hyprland: "click-down shouldn't cause
  viewport moves"), or the click lands on another window. Focus that follows the pointer onto
  a sliver must not scroll (Hyprland `follow_min_visible`).
- **Keys:** focus by direction works from rectangles, so it already reaches columns off screen
  (`candidates_on` takes every window of the viewed tags), and that must win over "go to the
  output on that side". `moved` left/right moves the whole column; up/down moves inside it.
  Messages: `consume` (take the window to the right into this column), `expel` (own column),
  `width next|prev|0.5`, `fit` (show the focused column whole), `center`. Names from niri and
  Hyprland's `layoutmsg`.
- **Resize:** the right or left edge changes the column's width (`resize`); top and bottom
  edges fall through to the host's pair logic, which already fits tiles in a column.
- **Drag and drop:** within 30 % of a tile's left or right side: a new column there; else above
  or below that tile in its column (Hyprland `newTarget`, "30 %, because I said so"). Later:
  scroll the view when a drag reaches the screen edge (niri).
- **Least sizes:** a column is at least as wide as its widest window needs.

### Touchpad and mouse (`scrolled`)
- niri: three fingers sideways move the view, three fingers up and down change workspace;
  `Mod`+wheel and `Mod`+middle-drag do the same with a mouse. Hyprland: the tape moves by the
  swipe in parts of the screen width, then snaps to the column nearest to where the movement
  would end (`snapToProjectedOffset`), and that column gets the focus.
- Trellis: while the fingers move, `scrolled(by, None)` shifts `offset` freely. On lifting,
  `scrolled(_, Some(speed))` picks the snap point nearest to the projected end (column edges,
  and centres for columns wider than the view), bounded by the first and last column, and
  returns `focus` if the focused column is no longer whole. niri does not handle a cancelled
  gesture, on purpose; neither need we.
- Needed first: swipe events from libinput reach the compositor at all. Sideways = the strip if
  the layout scrolls, else the tag before or after; up and down = tags.

### What must change because tiles can be off screen
Found by reading; each needs a test before `scroll` ships.
1. `host.rs`: `checked` (`OffScreen`, cutting to the output) and `moved_inside` - skip for
   `Info.overflow`; the layout must keep the focused tile inside instead.
2. `frame_pacing.rs`: "presented" means "the core shows it". A column off screen would be
   drawn at full rate for nothing. Add: its rectangle meets the output.
3. Drawing: tiles must be cut at the output's edge, or a column shows on the next screen. The
   renderer was **not read**. A second screen only shows a copy today (`tiling.md`, step 7).
4. Layout transactions wait for every tile. A window off screen gets slow frame callbacks and
   may answer late, so the 200 ms limit would be hit: leave windows outside the view out of
   the wait.
5. `WmState`: `WindowSummary.geometry` will lie outside the output; the bar and the AI tools
   that list "windows on screen" (`is_on_display`, `is_window_shown`) need "in view" as a
   separate fact.
6. Pointer: swapping by drag and resizing only meet tiles in view; fine. Popups of a window
   that is half in view go through the existing placement.
7. `step_layout_on` passes over layouts that leave every tile where it is; compare tiles in
   view only.
8. The view jumps without animation at first. niri and Hyprland animate; whether Trellis's
   motion code can move tiles was not read.

### The bar and hidden windows
- `OutputState` gets `strip: Option<{ before, after }>`: columns wholly outside on each side,
  worked out by the host from the rectangles (protocol minor version up, Rule #6). The bar
  shows it in the layout mark, for example `2< ||| >1`. Quiet, no pop-up.
- A window off screen that asks for attention marks its side of that sign.
- Anything that focuses a window (task list, `Super+Tab`, the urgent key, the AI) brings it into
  view, because the view follows the focus. Nothing else is needed to reach a hidden window.

## 5. Zones (`zones`)

### What KWin does (read)
Tiles are a tree of splits stored as fractions, as JSON in the settings, per desktop and per
output (keyed by an output id, with a fall-back to an older id scheme; a file that cannot be
read gives the default). Default: three columns, 25/50/25. A tile can hold several windows, on
top of each other. Dragging a window over the tiles offers: the middle of a tile = into it; a
band of 25 % at an edge = split that tile; the outer 50 px = a new tile beside it. Tiles made
that way are not persistent and vanish when empty; drawn ones stay. A tile is never smaller
than 100 x 50 or its windows' least size. The editor is a full-screen overlay: every tile has
"Split Left/Right", "Split Top/Bottom", "Delete"; borders are dragged; a padding field; "Load
Layout" with three ready-made sets (two columns, three columns, one left and two right).
Which key starts such a drag was not read (it is outside `src/tiles`).

> **Built 2027-01-02, simpler than below:** each file is a layout of its own, in the folder of the
> layout scripts (`~/.config/trellis/layouts/<id>.toml`), so there is no "set" in the memory and no
> separate setting. Windows beyond the number of zones share the zone of the focused window.

### Format
One file per set, `~/.config/trellis/zones/<id>.toml`; the user's own, like scenes and layout
scripts. Plain rectangles in percent of the work area, so a person, a script or the AI can
write one without knowing about trees:

```toml
name = "Wide screen"
[[zone]]
x = 0
y = 0
w = 25
h = 100
[[zone]]
x = 25
y = 0
w = 50
h = 100
```

Checked on load: 1 to 32 zones, each inside 0..100 and not empty; overlaps and holes are
allowed. A bad file keeps the old set and says so once, quietly. The host loads the set and
hands it to the layout in `Params.options["zones"]`, so the layout stays pure. Which set a
workspace uses is in its memory (`set = "wide"`), default from `[tiling] zones`. Built in: the
three sets KWin offers.

### Assigning windows
- Memory: `set`, and `places = [ [<ref>, ...], ... ]`, one list per zone.
- A new window goes to the **first empty zone**; if none is empty, into the focused window's
  zone. Closing leaves the zone empty; nothing else moves. (That is why one picks zones.)
- **More windows than zones:** the windows of one zone share it, as rows or columns by its
  shape, by weight and least size. KWin stacks them on top of each other, which hides windows
  with no sign. Tabs remain the user's choice: `Super+G` works in a zone as anywhere.
- Drag: the zone under the pointer is outlined and gets the window on release (`drop_at`);
  onto a window in a full zone: swap. `moved` by direction: to the zone on that side.
- Order: zones in file order, then windows in a zone. R2-R5 as everywhere.
- The set changes (file edited, other set chosen): windows keep their zone number; those of
  zones that no longer exist go to the last zone.

### Editor
A compositor overlay like the key sheet, opened from the layout menu in the bar and by a key.
First version, KWin's way, which cannot produce holes or overlaps: zones are numbered; click or
arrows choose one; `H`/`V` (and two buttons) split it; `Delete` gives its room to a neighbour;
borders are dragged, snapping to 5 %; `Enter` saves, `Esc` leaves. Three ready-made sets to
start from. The model (`split`, `remove`, `move_border`, to and from rectangles) is pure and
lives in `trellis-layout::zones`; only drawing and input are in `trellis-comp`. Drawing free
rectangles with the mouse can follow; the file format already allows it.

## 6. Build order (question 5)

**State 2027-01-01:** steps 1 to 4 are built, step 7 too (`trellis-comp/src/workspace/layout_restore.rs`), in a simpler way than described here:
no `Reserved` or `claim`; until all windows are back the layout gets the saved memory with the ids there are by now, and takes the missing ones
for closed. Tested without hardware only. Next: the rest of 5, then 8.

Each step ends with `verify.sh`, its `ATTRIBUTION.md` rows and a tracker entry. Crate tests are
tables and properties; compositor tests use the headless server (Rule #7).

| # | Step | Tests | Pitfalls |
|---|---|---|---|
| 1 | **Crate groundwork.** `Value::Window`/`Reserved`, `Memory::{windows, detached, claim}`, depth cap, `Placement.order`, `Change.focus`, `Info.overflow`, `Input.expecting`, `Registry::ask`, drop `added`/`removed`; `serde` feature for `Memory`. | round trips; depth 33 refused; `order` that is no permutation refused; existing tests unchanged | `Value::weight` recurses: check depth first, a file from disk is untrusted |
| 2 | **Host keeps memory.** `LayoutHost.memory`, passed and stored; `order` adopted inside the view's places of `window_order`; cap and clean-up; trying layouts writes nothing. | a test layout that counts calls in memory: per tag, per output, per layout; survives view switch; gone after its windows close | up to 12 `arrange` calls per relayout: store the memory of the answer that is used, once |
| 3 | **Tree, core** (`layouts/tree.rs`). Parse, R1-R5, place with least sizes, build from nothing. New window after the focused one for memory layouts; make-master swaps. **Ships: tree with keyboard focus, swap, close.** | table per rule R1-R5; 0-40 windows on tiny areas: no holes, no overlap, none empty; invariant order = leaves after every random operation (property test); same picture as `dwindle` from nothing; unreadable memory; e2e: open 3, close middle, tab switch keeps shape | the focused tile may be the new window itself (Hyprland has a "last fail-safe" for that); deep trees: refuse past a depth, `tile` takes over; `f32::clamp` panics when least > greatest |
| 4 | **Tree resize.** `resize` called from `grip_tile`/`pull_grip`/`resize_focused` before the host's own logic; starting memory kept with the grip; `even`; master-share keys. | drag there and back returns the exact start; edge at the screen border; limits 0.1/0.9; least size stops the border but not the stored share | Hyprland blocks an axis when the tile touches both screen edges; do the same by finding no split |
| 5 | **Tree commands.** Action "layout message" in the key table and for the bar; `flip`, `swap`, `rotate`, `root`, `share`, `next`; `moved`. Keys chosen in `plans/shortcuts.md`. | each command on 1, 2, 5 windows; unknown text gives words for the user; `next` is used once | an AI tool that sends messages is a new surface: leave it out until reviewed |
| 6 | **Tree drag and drop.** `drop_at`, outline, act on release. | every zone of a tile; own tile; one tile; onto tabs still works; e2e with simulated pointer | do not swap on entering in this layout; nothing must change if the drag ends by lock, reload or Privacy Blackout |
| 7 | **Reload.** `layout_memory` in the checkpoint, `expecting`, `claim` by slot, end of restore. | checkpoint round trip; windows return in any order and one never returns; old checkpoint without the field; two windows of one program | new ids after reload; a stale checkpoint must not pin leaves for ever |
| 8 | **Scenes.** `memory` of a workspace, start and save. | parse errors name the line; names twice; program that never opens | only names the scene file already allows; never read from a project folder |
| 9 | **Off-screen groundwork.** Items 1-7 of section 4's list, with a test layout that puts tiles outside. `OutputState.strip`. | frame callbacks slow outside the view; transaction does not wait for them; pixels: nothing drawn past the output; bar numbers | read the renderer first; second outputs |
| 10 | **Scroll, core.** Columns, new column, close, view by focus, widths, `consume`/`expel`, `moved`, resize. **Ships with keys and mouse.** | view table: in view, left of it, right of it, wider than the view, strip shorter than the view; closing left of the focus does not move it; R1-R5; no resize of others on open (property) | Hyprland guards its fit against a clamp with low > high when a column is wider than the view (comment in `fitStrip`): Rust's `clamp` panics the same way; a view left over on an emptied workspace (niri resets it for the first window) |
| 11 | **Scroll gestures.** libinput swipes in; `scrolled`; snapping; `Super`+wheel; press/release rule. | snap table with speeds; bounded at both ends; gesture during a resize is ignored (niri) | direction of "natural scrolling"; a gesture must end on lock and blackout |
| 12 | **Zones, layout and sets.** Files, built-in sets, assignment, overflow sharing, `drop_at`. | bad files; 0 zones; more windows than zones; set shrinks; R1-R5 | output swapped or rotated: percent, never pixels (KWin keys its sets by output and needed a fall-back id) |
| 13 | **Zones editor.** Pure model, then overlay. | model: split, delete, border limits, round trip to rectangles; pixel test of the overlay | never takes the focus unasked; leaves on lock |
| 14 | **Script memory.** As in section 2. | memory round trip through Rhai; size and depth caps; key of kept answers includes memory | a script can grow its memory each call: the cap keeps the old one, say so once |

Steps 1-3 are the smallest thing worth using. From wanting a tree to having one: one key
(next layout) or one click in the bar; nothing to set.

## 7. Decisions for the owner

1. **Tree: which tile does a new window split?** Recommended: the focused one, new window
   right or below, with `next <side>` for exceptions. (Hyprland's default: under the pointer.)
2. **Tree: dragging a tile acts on release, with edge zones**, instead of swapping on entering
   as the list layouts do. Recommended: yes, for layouts that answer `drop_at` only.
3. **Scrolling: a single column.** Recommended: follow the existing `master_fill` setting
   (fills the screen by default, as Hyprland's `fullscreen_on_one_column`); niri keeps it at
   half width on the left, which is truer to "opening never resizes".
4. **Gestures:** three fingers sideways scroll the strip in `scroll` and change tag elsewhere;
   up and down change tag. Recommended: yes (niri's split of the two axes).
5. **Zones: more windows than zones** share the focused window's zone, and empty zones stay
   empty. Recommended: yes. Alternative: fill zones strictly in window order.

## 8. Risks

- **Order and shape drift apart.** One missed `order` and R5 deals windows into wrong places.
  The property test of step 3 and adopting `order` in one place only are the defence.
- **Off-screen tiles.** The renderer, the transaction wait and second outputs were not read or
  are not ready; step 9 exists so that `scroll` does not discover them.
- **Reload.** Windows return late, in any order, some never; leaves in waiting must not leave
  holes or stay for ever.
- **Cost.** Twelve `arrange` calls per relayout, each parsing the memory: keep parsing linear
  and allocation small; measure with 40 windows before scripts get memory.
- **New input path.** Gestures are a new kind of input for the compositor; they must obey the
  lock and Privacy Blackout gates like every other.

## 9. Not checked

- Upstream bug trackers were not searched: the pitfalls above come from comments and guards
  in the source that was read, and from Trellis's own code.
- niri: rendering, IPC, tabbed columns, interactive resize, most of the gesture end.
  Hyprland: its gesture files, the scrolling fullscreen handler, most `layoutmsg` bodies.
  sway: `workspace.c`, `arrange.c`, `move.c` were fetched but only searched. KWin: the editor's
  resize handles and the drag trigger. COSMIC: everything past its types.
- Trellis: the renderer, `direction.rs`, the body of `pointer_drag.rs`, how a reload knows
  that restoring has ended, the motion and animation code, the bar.
- Whether keeping a tree per view of several tags (1+2) feels right in use; it follows from
  how state is keyed today.
- Key combinations: `plans/shortcuts.md`.
