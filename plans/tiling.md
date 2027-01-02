# Tiling: who does what best, and what Trellis should take

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

Read 2026-12-30, from source. Nothing was run and no code was changed.

| Source | Commit | Licence | Use |
|---|---|---|---|
| Trellis (`step0` worktree) | `9a5db4c` | MIT | ours |
| Awesome | `ce8dc65` (2026-12-27) | GPL-2 | behaviour only, no code |
| Hyprland 0.57.0 | `5e21432` (2026-12-30) | BSD-3 | code may be reused with notice |
| sway | `199a213` (2026-12-28) | MIT | code may be reused with notice |
| niri | `916ab0a` (2026-12-29) | GPL-3 | behaviour only |
| KWin | `542171f` (2026-12-30) | GPL-2 | behaviour only |

Trellis paths below are under `crates/trellis-comp/src/` unless a crate is named.
Size: S = under a day, M = a few days, L = a week or more.

## 1. The ten gaps a user notices most

| # | Gap | Best model | Trellis today | Size |
|---|---|---|---|---|
| 1 | Three layouts only | Awesome: 16 in `lib/awful/layout/suit/`; Hyprland adds centred master, a split tree, a scrolling strip | `layout.rs:33` solves tile, monocle, floating | M |
| 2 | No "next layout" key, no picture of the layout | Awesome: `awful.layout.inc` on Mod+Space, `widget/layoutbox.lua` icon, `layoutlist.lua` chooser | three fixed keys (`actions.rs:339-347`), a text symbol in the bar | S |
| 3 | No focus by direction | Hyprland `src/desktop/state/WindowQuery.cpp:58-143` | only next/previous in list order (`workspace.rs:805`) | S |
| 4 | Tiles cannot be moved or swapped by key | Awesome `client.swap.byidx`, `swap.bydirection`, "move to master"; Hyprland `moveTargetInDirection` | mouse only (`workspace/drag_ops.rs:34`); the AI can set a position (`workspace/window_ops.rs:179`) | S |
| 5 | Only the master share can be resized; stack windows are always equal | Hyprland: any edge of any tile, by mouse or key (`MasterAlgorithm.cpp:318`, `DwindleAlgorithm.cpp:313`); Awesome per-slot factors (`client.lua` `setwfact`, `incwfact`) | `drag_ops.rs:55-96`, `layout.rs:123` splits equally | M |
| 6 | A window that does not fit its tile is cut off | niri: shares the height again until every minimum fits (`src/layout/scrolling.rs:4740-4860`); Awesome widens the column (`suit/tile.lua` `tile_group`) | least and greatest sizes are read only for floating resize (`wayland_headless/pointer_drag.rs:342`); the tile is clipped | M |
| 7 | No tabs or groups | sway tabbed and stacked containers; Hyprland groups (`src/desktop/view/Group.cpp`, `layout/target/WindowGroupTarget.cpp`) | none | L |
| 8 | A user cannot add a layout | Awesome: a table with `arrange(p)`; Hyprland: `hl.layout.register` (`src/config/lua/layout/`) | compiled in | M |
| 9 | No choice of where a new window goes | Hyprland master: `new_status`, `new_on_top`, `new_on_active` (`MasterAlgorithm.cpp:46-86`) | always last (`workspace.rs:417`) | S |
| 10 | Dragging a tile shows nothing until it swaps; cannot drop on another screen | sway: drop zones with a drawn indicator (`sway/input/seatop_move_tiling.c`); Awesome moves it to the screen under the pointer (`layout/init.lua` `move_handler`) | swaps when the pointer enters another tile (`wayland_headless/pointer_drag.rs:223`, `:424`), same output only (`drag_ops.rs:36`) | M |

## 2. By behaviour

| Behaviour | Best, and why | Trellis now | Change | Noticed | Size |
|---|---|---|---|---|---|
| List of layouts | Awesome for number and variety. Hyprland for centred master and the split tree. | 3 (`trellis-proto/src/state.rs:36`) | add the family of section 3 | high | M |
| Choice per workspace | Awesome: each tag holds its layout and its own list to cycle through (`layout.inc` reads `t.layouts`). Hyprland: a workspace rule names the layout (`supplementary/WorkspaceAlgoMatcher.cpp` `tiledAlgoForWorkspace`). | kept per output and tag mask (`workspace.rs:91`, `:95-120`); new tags always start as tile (`workspace.rs:112`) | default layout per tag in the settings file; a list to cycle | medium | S |
| Cycling | Awesome: forward and back, wraps (`layout.inc`). | none | two actions: next, previous | high | S |
| Layout parameters | Awesome per tag: master share, master count, column count, gap, gap for a single window, fill policy (`tag.lua:52-64`). Hyprland per window: `percMaster`, `percSize`. | share and count per tag (`workspace.rs:67`); gaps global (`trellis-proto/src/config.rs:650`) | add column count, fill policy, gap per tag | medium | S |
| New window: where | Hyprland gives the choice: master or stack, top or bottom, before or after the focused one, or as the focused one is (`inherit`). Awesome puts it first, so it becomes master (`objects/client.c:2309`, `common/array.h:114`), unless a rule calls `setslave`. Hyprland tree: splits the focused tile (or the one under the pointer); side by the tile's shape (`DwindleAlgorithm.cpp:68-260`). | end of the list (`workspace.rs:417`); swallowed terminals excepted | setting `new_window = end / master / after_focused`; keep `end` as default | medium | S |
| New window: focus | all focus it; Trellis also remembers it for a hidden tag (`workspace.rs:420-428`) | good | keep | - | - |
| Close: which window gets focus | Trellis and Awesome: the last used (`client/focus.lua` `history.get`). Hyprland default asks the layout: the tile nearest to the closed one (`algorithm/Algorithm.cpp:229-262`). | history (`workspace.rs:484`) | keep | - | - |
| Close: what happens to sizes | Hyprland: the size belongs to the window; the next one inherits the master share (`MasterAlgorithm.cpp:273-316`). Awesome keeps factors per slot, so another window jumps to the closed one's size. | all equal | weights per window (see resize) | low | - |
| Swap and move by key | Awesome: with next/previous, by direction, to master, to another screen (`client.lua` `swap.*`, `to_primary_section`). Hyprland: direction; over a screen edge it goes to the next monitor (`binds:window_direction_monitor_fallback`). | none | actions: swap next/previous, swap in direction, to master, to next output | high | S |
| Move by mouse | sway: after 9 px the tile is lifted; a rectangle shows where it lands: edge band (30 % of the short side) = beside that tile, middle = swap, 30 px at a container edge = beside the whole container. Hyprland master: dropped at the pointer's place in the list; on the master side it becomes master (`MasterAlgorithm.cpp:90-200`). | swap on entering (`pointer_drag.rs:424`) | keep the swap for list layouts; draw the target; allow other outputs; tree layout later uses sway's zones | medium | M |
| Resize tiles | Hyprland: drag any edge; the edge under the pointer decides which split moves (`smart_resizing`); limits 0.1 to 1.9 of an equal share; a stack tile keeps at least 20 % of an equal share (`MasterAlgorithm.cpp:402`). Awesome: one drag changes master share and the window's factor together, pointer jumps to the corner (`suit/tile.lua` `mouse_resize_handler`). | master share only: Super+right drag (`pointer_drag.rs:228`), Super+H/L (`actions.rs:335`) | weight per window; right drag moves the nearest edge; keys grow/shrink | high | M |
| Windows that do not fit | niri: equal shares; a tile whose minimum is larger gets its minimum and the rest is shared again, repeated; a fixed-size window gets exactly its size. Awesome: column as wide as its widest minimum; later windows share what is left. Hyprland: a window whose greatest size is smaller than its tile is made floating at once (`DwindleAlgorithm.cpp:112`, `MasterAlgorithm.cpp:249`). sway: tile never below 100 x 60, gaps shrink first (`sway/tree/arrange.c:70`), content clipped (`sway/tree/view.c:1028`). | clipped like sway; no least tile size | niri's sharing in every list layout; float a window that cannot grow to its tile; gaps shrink before tiles vanish | medium | M |
| Focus by direction | Hyprland: only windows that share part of the edge on that side; among them the last used (or the longest shared edge, by setting); tiles before floating. Awesome takes the nearest top-left corner, which often picks the wrong one (`gears/geometry.lua:95-168`). | none | Hyprland's rule; over the screen edge to the next output | high | S |
| Focus by history | Awesome: Mod+Tab = the one before (`focus.history.previous`); Mod+Escape = the tag before (`tag.history.restore`); Mod+U = the urgent one. | history exists (`workspace.rs:192`), used only on close | actions: last window, last tag, urgent window | medium | S |
| Groups and tabs | sway: any container can be tabbed or stacked; children have no gaps. Hyprland: a group is one tile; bar on top; windows dragged in; locked groups. niri: a column can be tabbed. | none | Hyprland's model (a group is one entry in the tiling order) fits a flat list best | medium | L |
| Floating | Trellis is close to the best: remembers the place, keeps 32 px on screen, cascades (`workspace/floating.rs:28-30`, `:188`). Awesome adds placement that avoids covering others (`placement.no_overlap`) and snapping to windows and edges at 8 px (`mouse/snap.lua:28`). Hyprland floats a tile around its old middle (`DefaultFloatingAlgorithm.cpp` `movedTarget`). | middle, cascade | first choice: free spot (`no_overlap`), then cascade; snap to other windows | low | S |
| Dialogs | sway and Trellis use the same test: has a parent, or only one size allowed (`sway/desktop/xdg_shell.c:229`; `wayland_headless/dialogs.rs:45-67`). Trellis also follows a dialog that changes size. | best | keep | - | - |
| State per tag | Awesome: everything per tag, tags are per screen, can be added, renamed, deleted. | per output and tag mask; 9 fixed tags | add the new parameters to `TagLayoutState` | low | S |
| State per monitor | Awesome and Hyprland: every screen has its own tags or workspaces and focus. Trellis has the same; returning windows go back to their output (`workspace.rs:262-300`). | good; no key to send a window to another output | add that action | medium | S |
| Rules | Awesome: match any property with patterns or a function; set any property; placement; callbacks; rules for one launch (`ruled/client.lua`). Hyprland: size and position as expressions, least/greatest size, group, workspace. | app id and title; tag, floating, sticky, scratchpad (`rules.rs:34-41`) | add: output, master or stack, size, position, centre, layout weight, group | low | M |
| Remembered over a restart | KWin saves its tiles in the settings (`src/tiles/tilemanager.cpp:248-360`). Awesome keeps window order, floating and tags (`awesome.c:126-133`, `client.lua:1957`), not the layout of a tag. Hyprland and niri: nothing to restart. | best: order, tags, floating and place, focus, layout per tag (`reload.rs:113-137`), but only for the primary output (`workspace.rs:971-1008`) | all outputs; weights, column count, layout memory | low | S |
| Adding a layout | Awesome: simplest shape, a function from windows and area to rectangles; an error is caught and nothing is applied (`layout/init.lua` `arrange`, `protected_call`); no time limit. Hyprland: same shape plus helpers (`split`, `column`, `row`, `grid_cell`), messages, 50 ms limit, falls back to a grid (`LuaLayoutProvider.cpp` `applyDefaultGrid`); but one Lua state for all workspaces, so a layout's memory is shared between them. | none | section 4 | medium | M |

## 3. The layouts, as rules

Written from behaviour, in our own words. No GPL code is needed to build them.

### Common
- **Windows**: the tiled windows shown on this output, in tiling order, `w[0] .. w[n-1]`. Floating, fullscreen, hidden and swallowed ones are not in it.
- **Area** `A = (x, y, W, H)`: the work area. Layouts tile it with no gaps. The host adds the gaps afterwards (Awesome's way, `layout/init.lua` `arrange`): first shrink the work area by `outer - inner/2` on each side, then shrink every rectangle by `inner/2` on each side (round down left and top, up right and bottom). Result: `outer` at the screen edge, `inner` between windows, and no layout has to know about gaps. Today's numbers can move by 1 px.
- **Parameters** per output and tag: master share `f` (0.1 to 0.9), master count `m` (0 to 16), column count `c` (1 to 8), fill (`expand` or `keep`), weight per window (default 1).
- **Sharing a length among k windows by weight**: window i gets `length * weight_i / sum`; go in order, round down, the last takes what is left.
- **Least sizes** (niri): give every window its share; if a share is under the window's least size, fix that window at its least size and share the rest again among the others; repeat until all fit or none is left. A group (column) is at least as wide as its widest least width, at most the room left.
- **One window**: fills `A` with `expand`; with `keep` it has its usual master size, centred. Awesome can drop the gap for a single window (`gap_single_client`).
- Rounding must never leave a hole: the last piece always takes the rest.

### tile, tile-left, tile-bottom, tile-top (Awesome `suit/tile.lua`; Hyprland master orientations)
`k = min(m, n)` masters, `r = n - k` others.
- **tile**: masters in a block on the left, others on the right. **tile-left**: masters right. **tile-bottom**: masters on top, others below. **tile-top**: masters at the bottom. The two last are the same with x and y exchanged.
- Master block width: `f * W` if `r > 0`. If `r = 0`: `W` with `expand`, `f * W` centred with `keep`. If `k = 0` there is no block.
- The masters share the block's height by weight.
- The others get the rest of the width in `min(c, r)` columns of equal width. Windows go to the columns in order; column j of the remaining `q` columns takes `floor(left / q)` windows, so the last columns get the extra ones. Inside a column they share the height by weight.
- Resize: dragging the border between the blocks changes `f`; dragging a border inside a column changes the two weights beside it.

### centre (Hyprland `MasterAlgorithm.cpp:1255-1340`, orientation `center`)
- With fewer than 2 others (a setting), it is `tile`.
- Else the master block has width `f * W` in the middle. The others alternate: first to the left column, second to the right, third left, and so on. Both columns have width `(W - f*W) / 2`; each shares its height by weight.

### fair and fair-horizontal (Awesome `suit/fair.lua`)
- `n = 1`: all of `A`. `n = 2`: side by side (fair) or one above the other (fair-horizontal).
- Else `rows = ceil(sqrt(n))`, `cols = ceil(n / rows)`.
- **fair**: fill column after column, top to bottom: window i is in column `i div rows`, row `i mod rows`. All columns have width `W / cols`. A full column has `rows` windows of equal height; the last column has `n - rows * (cols - 1)` windows, which share the whole height.
- **fair-horizontal**: the same with x and y exchanged: fill row after row; the windows of the last row share the whole width.

### dwindle and spiral (Awesome `suit/spiral.lua`)
Keep a rectangle `rest`, at first `A`. For `i = 0 .. n-1`:
- the last window takes all of `rest`;
- otherwise cut `rest` in two: for even `i` into left and right, for odd `i` into top and bottom. The window takes one part, `rest` becomes the other.
- **dwindle**: the window always takes the left or the top part. The windows shrink toward the bottom right corner.
- **spiral**: the part taken goes round: left, top, right, bottom, left, ... (`i mod 4`). The windows wind inward clockwise.
- Share: the first cut is at `f`; all later cuts at one half. (Awesome uses `(f + 0.5) / 2` for the first cut, which is one half at its default of 0.5; using `f` itself is simpler and matches `tile`.)

### corner-nw, -ne, -sw, -se (Awesome `suit/corner.lua`)
- The first window is the master: `f * W` wide and `f * H` high, in the named corner.
- The others alternate between two strips: the 2nd, 4th, ... go to the **column** beside the master, the 3rd, 5th, ... to the **row** above or below it.
- One strip is the long one and also covers the corner opposite the master. Default: the column is long (height `H`) and the row is as wide as the master. Option `long = row`: the row has width `W` and the column the master's height. (Awesome switches this by an even master count, which is hard to find; make it a named option.)
- Column windows share its height equally; row windows share its width equally. Count the windows that really are in each strip.
- `n = 2`: the master takes the full height (width `f * W`) and the other is the column. `n = 1`: as under Common.

### magnifier (Awesome `suit/magnifier.lua`)
- `n = 1`: all of `A`.
- Else the focused tile (the first one, if the focus is not on a tile) lies in the middle with width `W * sqrt(f)` and height `H * sqrt(f)`, so it covers the share `f` of the area, and is drawn on top.
- The others lie behind it as strips of full width and height `H / (n - 1)`, from the top, in tiling order starting after the focused one and wrapping round.
- Must be laid out again when the focus changes. Dragging changes `f` by the distance from the middle.

### max (monocle) and fullscreen (Awesome `suit/max.lua`)
- **max**: every window gets `A`; the focused one is on top. Today's monocle.
- **fullscreen**: every window gets the whole output, bar included, without gaps.

### columns, rows (Hyprland `example/layouts/columns.lua`)
- All windows side by side, or one above the other, shared by weight. (The same as tile with `m = 0` and `c = n`.)

### floating
- No rectangles; every window keeps its own place. As today.

### Later, each with its own memory per workspace
- **tree** (Hyprland dwindle, BSD; sway is the same idea with containers): a binary tree. A new window halves the focused tile: side by side if the tile is wider than high, else one above the other; the new one takes the half the pointer is in. Every split has its own share (0.1 to 1.9 of an equal half). On close the sibling takes the parent's place. Commands: turn a split, swap its halves, choose the side for the next window, move to the root.
- **scrolling** (niri; Hyprland `tiled/scrolling`): columns on an endless strip, each a fraction of the screen wide (default one half; presets 1/3, 1/2, 2/3, 1); a new column opens to the right of the focused one and no other window changes size; the view follows the focus.
- **zones** (KWin `src/tiles`): rectangles the user has drawn, as fractions of the screen, saved in the settings; window i goes to zone i, the rest share the last zone.

## 4. Proposed interface

One small crate, `trellis-layout` (Rule #11): pure functions, no Wayland, usable alone, with tests and pictures.

### Rust, for built-in layouts
```rust
/// One tiled window, as a layout sees it. A copy: a layout cannot reach the compositor.
pub struct Tile { pub id: u64, pub min: (u32, u32), pub max: (u32, u32), pub weight: f32 }

pub struct Params {
    pub master_share: f32,   // 0.1..=0.9
    pub master_count: u8,    // 0..=16
    pub column_count: u8,    // 1..=8
    pub fill: Fill,          // Expand | Keep
    pub options: BTreeMap<String, Value>,  // the layout's own, e.g. "long" = "row"
}

pub struct Input<'a> {
    pub area: Rect,              // to be tiled without gaps
    pub output: Rect,            // the whole screen
    pub tiles: &'a [Tile],       // tiling order
    pub focused: Option<usize>,
    pub params: &'a Params,
    pub memory: &'a Memory,      // this layout's own, for this output and tags
}

pub struct Placement {
    pub rects: Vec<Rect>,        // one per tile, same order
    pub top: Option<usize>,      // drawn above the others (max, magnifier)
    pub memory: Option<Memory>,  // new memory, if it changed
}

/// What a drag, key or message changes. The host applies it and calls `arrange` again.
pub struct Change {
    pub master_share: Option<f32>,
    pub weights: Vec<(u64, f32)>,
    pub order: Option<Vec<u64>>,
    pub memory: Option<Memory>,
}

pub trait Layout: Send + Sync {
    fn info(&self) -> Info;      // id, name, symbol, needs_focus, has_memory
    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError>;
    /// An edge of tile `at` was dragged by `by` pixels. `None`: the host's default.
    fn resize(&self, _: &Input<'_>, _at: usize, _edges: Edges, _by: (i32, i32)) -> Option<Change> { None }
    /// A window was added at tile `at`; `point` is the pointer. For layouts with memory.
    fn added(&self, _: &Input<'_>, _at: usize, _point: Option<(i32, i32)>) -> Option<Change> { None }
    fn removed(&self, _: &Input<'_>, _id: u64) -> Option<Change> { None }
    /// A command only this layout knows (Hyprland's `layoutmsg`).
    fn message(&self, _: &Input<'_>, _text: &str) -> Result<Option<Change>, LayoutError> { Ok(None) }
}

pub struct Registry { /* id -> Arc<dyn Layout>, in cycling order */ }
impl Registry {
    pub fn register(&mut self, layout: Arc<dyn Layout>) -> Result<(), LayoutError>; // refuses a second use of an id
    pub fn get(&self, id: &str) -> Option<&Arc<dyn Layout>>;
    pub fn ids(&self) -> impl Iterator<Item = &str>;
}
```
Rules for the host, whoever wrote the layout:
- **Never trust the result.** Wrong number of rectangles, a number that is not finite, a size of 0: the result is thrown away, `tile` is used, and the user is told once, quietly, in the bar. Rectangles are cut to the output.
- **The same input gives the same result.** No clock, no random numbers, so results can be cached and tested.
- **Default resize** when `resize` returns `None`: a sideways drag changes `master_share` by `dx / area.width`; an up-down drag moves weight between the tile and its neighbour.
- **Memory** is a small value (maps, lists, numbers, text; at most 16 KiB), kept per output, tag mask and layout id, saved with the reload checkpoint. This avoids Hyprland's one shared state for all workspaces.
- **The picture** for the bar and the chooser is made by the host: `arrange` for four sample windows on a 16:10 area, drawn small. No icon files to make.
- `LayoutKind` (`trellis-proto/src/state.rs:36`) becomes an id string plus a symbol in `WmState`; the protocol version goes up (Rule #6).

### Rhai, for layouts a user or the AI adds
One file per layout in the `layouts` folder of the settings directory; the file name is the id.
```rhai
fn info() { #{ name: "Columns", symbol: "|||" } }

fn arrange(ctx) {
    let n = ctx.tiles.len();
    let out = [];
    for i in 0..n { out.push(ctx.area.column(i, n)); }
    out                      // or #{ rects: out, top: 0, memory: #{ ... } }
}

// optional
fn resize(ctx, at, edges, dx, dy) { #{ master_share: ctx.master_share + dx / ctx.area.w } }
fn message(ctx, text) { if text == "flip" { #{ memory: #{ flipped: true } } } else { "expected: flip" } }
```
- `ctx`: `area`, `output` (`x y w h`), `tiles` (list of `id, min_w, min_h, max_w, max_h, weight, focused`), `focused` (index or nothing), `master_share`, `master_count`, `column_count`, `fill`, `options`, `memory`. All copies. No window titles or program names unless a later permission adds them: a layout needs none.
- Helpers on a rectangle, all pure: `split(side, share)`, `rest(side, share)`, `column(i, n)`, `row(i, n)`, `cell(i, cols, rows)`, `stack(axis, weights)`, `inset(px)`. Hyprland has the first five (`LuaLayoutContext.cpp`); `stack` saves the rounding mistakes.
- A text returned from `message` is shown as the error (Hyprland does the same).
- **Running** (`plans/loop.md`, parallel flow): the loop sends the input with a number; the script runs on its own thread in the sandbox of `trellis-rhai-host` (operation cap, no files, no network); the result comes back at the next tick. A result for an older number is dropped. Until it arrives, a new window is placed by `tile`.
- **Late or wrong**: counted per layout. Three times in a row: that workspace goes back to `tile` and the user is told. A hang ends the thread's script by the operation cap, never the loop.
- **Nothing changed, nothing runs**: the result is kept for the same input, so an idle desktop runs no script.
- **On load**: compile, then try 0 to 8 windows on three areas, one of them empty. Any error, and the old version stays (`loop.md`, reloading).
- **Dragging an edge** with a scripted layout is one tick behind; built-in layouts stay in the tick.

## 5. Steps, each can ship alone

1. **Crate and registry.** `trellis-layout` with the trait, the gap rule, and today's three layouts moved in. `LayoutKind` becomes an id. Settings: default layout per tag. Tests: today's rectangles, within 1 px. (M)
2. **Next and previous layout**, a picture in the bar, a chooser on click. Needs Tab or the arrow keys in the key table (`actions.rs:455-495` has neither). (S)
3. **The Awesome family**: tile on four sides, fair x2, dwindle, spiral, corner x4, magnifier, max, fullscreen, columns, rows, and Hyprland's centre. New parameters: column count, fill, master count 0. One test file per layout: 0 to 9 windows, tiny areas, no holes, no overlap where the rule has none. (M)
4. **Keys for windows**: focus in a direction (Hyprland's rule), last window, last tag, urgent window; swap with next and previous, swap in a direction, to master, to the next output. Setting for where a new window goes. (S)
5. **Weights** (done; since 2026-12-31 the keys move the border the way the arrow points, as Hyprland does, tried on hardware; keys `Super+Ctrl`+arrows and `Super+Ctrl+E`): a weight per window; right drag moves the nearest edge of any tile; keys to grow and shrink; saved per tag and in the checkpoint. (M)
6. **Sizes that do not fit** (done 2026-12-31, `dev` 2e7522a): shared by the CSS Flexbox rule (`geometry::shares_within`). A window with a greatest size stays tiled, the others get the rest, and it stands in the middle where nobody can use it (sway; not Hyprland's floating). Gaps are halved, then left out, and stay out while the windows do not fit (tried on hardware, r701). Resizing goes by places (`place_of`). (M)
7. **Dragging tiles** (done 2026-12-31, `dev` 0f60d40): tiles still swap at once; an outline marks the place, after 9 pixels as in sway. Dropping on the master makes it master, by the swap. Open: dropping on another output, which needs `monitors.md` first, because a second screen only shows a copy today. (M)
8. **Layouts as scripts** (built, in `dev` with dd8e9cd: crate `trellis-layout-script`, folder `~/.config/trellis/layouts`, trial run, fall-back). Different from section 4: the script runs in the tick, not on its own thread, with 50,000 steps and 5 ms at most for one call and the answer kept for the same windows. One arrangement can ask up to four times, so a bad script can hold the loop for about 20 ms, three times, and is then left alone. Decided 2026-12-31: it stays in the main loop. Open: `resize`, `message` and memory for scripts; the AI tool to write one with a preview (security review first). (M)
9. **Checkpoint for every output** (moved to `monitors.md`: with one output everything here is already kept), with weights, column counts and layout memory. (S)
10. **Groups** as one entry in the tiling order, with a tab strip. (L) Design of 2026-12-31, after reading Hyprland (`desktop/view/Group.cpp`, `layout/target/WindowGroupTarget.cpp`) and sway (`tree/arrange.c`, `input/seatop_default.c`):
    - **Model (Hyprland):** a group is one tile; only its current window is shown and takes input. The layouts see one entry, so every layout works. Core: a group keeps its member ids and the current one. The filters that skip `swallowed_by` windows also skip members that are not current.
    - **Joining:** `Super+G` turns the focused window into a group, or takes the group apart. A new window opened from a group joins it, after the current one (Hyprland, `insert_after_current`). A window is moved in or out with a key and an arrow. A member lives on the group's tag and floats if the group does.
    - **Leaving and closing:** the tab before it is shown next. The last one left is an ordinary window again (own choice; Hyprland keeps a group of one). Fullscreen passes on to the tab that is shown.
    - **Switching:** next and previous tab with keys, going round; a click on a tab; scrolling on the strip (sway).
    - **Sizes:** Hyprland takes the least and greatest size of the current tab, so switching could move the neighbours. Ours: the largest least size of all tabs, and no greatest size unless all have one.
    - **Tab strip:** drawn by the compositor inside the tile, above the window; one part per tab with its title, the current one marked with the focus colour. Not drawn for fullscreen. Titles are hidden from the AI as window titles are.
    - **Kept:** over a reload (checkpoint) and in scenes.
    - **Order:** (a) core and keys with tests, (b) strip and mouse, (c) reload and scenes, (d) dropping a tile on the strip, rules, README clip.
    - **Built 2026-12-31, commits 5557aa9 and 9d5a595 (on `dev`, packaged as r704):** (a) core, keys, setting `group_new_windows`, all tabs saved over a reload; (b) tab strip with click, middle button and wheel. Code: `workspace/groups.rs`, `look/tabs.rs`, `wayland_headless/tab_strip.rs`; tests: `workspace/groups/tests.rs`, `tests/groups_e2e.rs`, `tests/look_gles.rs`.
    - **Tried on hardware 2026-12-31 (r704):** grouping, taking out, closing and copying work. Every switch flashed, because the open and close animations played; fixed in 132b8a3.
    - **(c) groups in scenes** done in 0ee270a (`groups` of a workspace, `trellis-scene save` writes them). Hidden tabs in the state (`WmState::hidden_tabs`, protocol 0.2.2) in 0f7c699, with fixes for what looked only at seen windows: window sharing, closing browsers before a reload, quick notes at Privacy Blackout, sizes of X11 windows. Both packaged as r707; switching without a flash and groups in scenes confirmed on hardware 2026-12-31.
    - **(d) dragging** done in dde1a0b (`pointer_drag/tabs.rs`): a tab along its strip and off it, a tile onto the tabs. Confirmed on hardware 2026-12-31; on `main` since then.
    - Dropping a floating window on the tabs, merging two groups by dragging, and tabs of a floating group kept below the bar: confirmed on hardware 2026-12-31 (5e94f1a).
11. **Layouts with memory**: tree (Hyprland dwindle, reusable under BSD-3 with its notice), then scrolling and zones. (L)
12. **Rules**: output, master or stack, size, position, weight, group. Done in bb24b0e (`workspace/rule_place.rs`, `trellis_proto::window_place`; settings in docs/CONFIGURATION.md). Size, place and tabs confirmed on hardware 2026-12-31 (r709), on `main` since then; `output` needs real support for a second screen first. Next to it: "Always open here" and "Always float" in a window's right-click menu should write such a rule. (M)

Each step needs its row in `ATTRIBUTION.md` (Rule #0).

## 6. Not checked
- Nothing was run; the rules come from reading. Rounding in Awesome's layouts was read, not measured.
- Awesome's `corner` counts its strips in a way that seems to leave a hole when the row is the long one and the count is odd; build from the rule above, not from its numbers.
- Hyprland's groups, the scrolling layout and KWin's tile editor were only skimmed.
- Free key combinations were not chosen; that belongs in `plans/shortcuts.md`.
