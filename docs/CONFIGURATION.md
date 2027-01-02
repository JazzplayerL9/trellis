# Configuration

Trellis reads one TOML file: `$XDG_CONFIG_HOME/trellis/trellis.toml`, normally
`~/.config/trellis/trellis.toml`. If it does not exist, `config.toml` in the same folder is
used. The supervisor writes a `config.toml` with the defaults when it finds neither file.
Create `trellis.toml` before you log in, or run `trellis-reload --shell` after creating it, so
that every part of the desktop reads the same file.

- **Every key is optional.** The values shown here are the defaults, except in lines that are
  commented out; those are examples, and the key is unset by default.
- **Most changes apply when you save.** Exceptions are named below.
- **A file with a mistake is refused as a whole.** A notification says where the mistake is. The last valid settings stay, and the AI may
  not act on the desktop until the file is valid again. At startup there is no last valid file,
  so the defaults are used. `trellis-safe-shell --check` tests the file.
- **A list replaces the default list.** If you write your own `[bar] modules` or `[[rules]]`,
  the default entries are gone unless you repeat them.
- **Most key bindings are not configurable.** They are listed in the [README](../README.md#key-bindings).
  You can add shortcuts for [layouts](#shortcuts-for-layouts) and [scenes](#scenes).

The definitions, with every limit, are in
[`crates/trellis-proto/src/config.rs`](../crates/trellis-proto/src/config.rs).

Contents: [look](#look) · [day and night](#day-and-night) · [night light](#night-light) ·
[display](#display) ·
[bar](#bar) · [tiling](#tiling) · [input](#input) · [window rules](#window-rules) ·
[launcher](#launcher) · [notifications](#notifications) · [system tray](#system-tray) ·
[lock, screen and stay-awake](#lock-screen-and-stay-awake) · [private windows](#private-windows) ·
[low battery](#low-battery) · [clipboard](#clipboard) · [startup programs](#startup-programs) ·
[scenes](#scenes) · [after a crash](#after-a-crash) ·
[AI](#ai) · [web lookups](#web-lookups) · [AI memory](#ai-memory) · [widgets](#widgets) ·
[how the AI answers](#how-the-ai-answers) · [spoken replies](#spoken-replies) · [Workshop](#workshop) ·
[MCP servers](#mcp-servers) · [3D printers](#3d-printers) · [dark or light programs](#dark-or-light-programs) ·
[diagnostics](#diagnostics)

## Look

```toml
[theme]
background = "#1c201d"          # bar, panels, and the start of the backdrop gradient
foreground = "#e6ebe4"
muted = "#8f9b8e"
accent = "#7ea87b"
border_focused = "#7ea87b"
border_unfocused = "#363d37"
urgent = "#d97757"
privacy_indicator = "#c45c5c"   # screen border and badge during Privacy Blackout
border_px = 2                   # 0 to 32
corner_radius_px = 10           # 0 to 48; 0 is square
border_gradient = true          # false: one colour
# border_focused_end = "#c0d8bd"        # end of the gradient; default: a lighter tint
shadow = true                   # floating windows and menus
shadow_size_px = 28             # 0 to 96
shadow_color = "#00000080"
# wallpaper = "~/Pictures/day.png"      # PNG or JPEG, scaled to cover; default: a gradient
animations = true
animation_ms = 160              # 0 to 500
font_family = "sans-serif"      # any fontconfig name
font_size_pt = 13.0             # 8 to 36
```

Colours are `#RRGGBB` or `#RRGGBBAA`. Fullscreen windows have no rounded corners, border or
shadow.

## Day and night

```toml
[theme]
# wallpaper_night = "~/Pictures/night.png"   # from sunset to sunrise
# accent_night = "#f0b067"
# border_focused_night = "#f5a855"

# [theme.daylight]
# latitude = 51.48              # your own place, north and east positive; both or neither ...
# longitude = 0.0
# day_starts = "07:30"          # ... or fixed local times, not both
# night_starts = "18:00"
```

Sunrise and sunset are computed on this computer, without network or location service. The
place is the city of your time zone, which can be an hour off in a large zone; set `latitude`
and `longitude` if that matters. If the time zone has no city (`UTC`), the day is 07:00 to 19:00.

The two pictures fade into each other in the minute after sunrise or sunset, and the colours
switch halfway through. After a resume, or on a dark or locked screen, the change is immediate.
Two crops of the same scene with the same width or height are lined up with each other.

## Night light

```toml
[night_light]
enabled = false                 # true: a warmer screen from sunset to sunrise
temperature = 4500              # kelvin at night, 1700 to 6500; lower is warmer, 6500 changes nothing
transition_minutes = 30         # 1 to 180
```

Day and night are those of `[theme.daylight]` above: the same sunset turns the wallpaper and
starts the night light. From sunset the screen gets warmer for `transition_minutes`, from
sunrise it gets cooler again for as long. Red is never reduced, so no value makes the screen
dark; at 1700 K there is no blue left and half of the green.

A changed `temperature` shows as soon as the file is saved, faded at about 1000 K a second
and never switched. The same goes for everything else that moves the colour at once: the
commands below, a laptop opened after sunset.

| Command | Key | Effect |
| :-- | :-- | :-- |
| `trellis-night on` | `Super+Shift+N` | Follow the clock from now on, also if `enabled` is `false`. |
| `trellis-night off` | the same key again | Neutral colours until the morning; the next night is warm again. By day it only ends `warm`. |
| `trellis-night pause` | | Neutral colours until the next morning, also if it is day now: skips the coming night. |
| `trellis-night warm` | | The night's temperature now, until the next sunrise: for choosing one by day. |
| `trellis-night status` | | What it is doing and what the screen is set to. |

To have it off for good, set `enabled = false`.

The moon in the bar, left of the cup, shows what it does, and a click switches it: full while the
screen is warm, hollow by day while it waits for the evening, struck through and coloured while it is
off until the morning, struck through and grey when it is not in use. By day a click shows the
night's colour until the morning; the next click ends that.

A command lasts for the session, also across `trellis-reload`; a new login starts from
`enabled`, and so does a change of `enabled` in the file.

With `trellis-comp --drm` the colour is set in the display's gamma table: screenshots and
screen capture stay neutral, the lock screen is warm too, and an idle screen costs nothing. A
display without a gamma table is drawn warm instead (`trellis-night status` says which), which
costs a little on every frame. Logging out sets the screen back to neutral. After a crash of
the compositor the screen stays warm until Trellis has started again. In a window on
another desktop (`--nested`) the night light does nothing.

## Display

```toml
[display]
# scale = 2                     # whole numbers 1 to 4; default: chosen from the screen's size
```

Fractional scaling is not supported.

## Bar

```toml
[bar]
enabled = true                  # false: no bar
edge = "top"                    # or "bottom"
height_px = 28                  # 16 to 128
font_family = "sans-serif"
font_size_pt = 11.0             # 6 to 36
style = "icons"                 # "text" or "icons_and_text"
modules = ["tags", "window_title", "ai_status", "tray", "clock"]
clock_format = "%a %b %d  %H:%M"   # chrono/strftime syntax; widgets show 12 or 24 hours as this does
```

`modules` turns modules on and off; it does not change their order. The tools and the
stay-awake cup are always there, and so is the night light's moon; the battery and the volume are shown when there is one.

`enabled = false` takes the bar away and gives its space to the windows. Notifications, the volume
display and all shortcuts stay; `Super+S` lists them. This, `edge` and `height_px` count at once.

## Tiling

```toml
[tiling]
mfact = 0.55                    # width of the master area, 0.1 to 0.9
nmaster = 1                     # windows in the master area, 0 to 16
default_layout = "tile"         # the layout a workspace starts in; the names are in the table below
column_count = 1                # columns beside the master area, 1 to 8 (rows in tile_bottom and tile_top)
master_fill = "expand"          # masters without others: "expand" takes all the room, "keep" keeps their width in the middle
layout_cycle = []               # what Super+] and Super+[ walk through, e.g. ["tile", "fair", "monocle"]; empty: all layouts
inner_gap_px = 8                # 0 to 128
outer_gap_px = 10               # 0 to 128
enable_window_swallowing = true # an app started in a terminal takes the terminal's place
group_new_windows = true         # a new window opened from a group becomes a tab of it
new_window = "end"              # where a new tiled window goes: "end", "master" or "after_focused"
warp_pointer = false            # true: the pointer moves to a window you choose with a key

[tiling.tag_layouts]            # other layouts for single tags, 1 to 9
3 = "monocle"
9 = "floating"
```

In the `tree` layout a new window goes behind the focused one also with `"end"`, since that is the
tile it halves. The tree of a workspace is kept while another layout is in use there,
and over a reload.

`new_window` is the place of a new window in the order of the tiles: `"end"` puts it last,
`"master"` first (it becomes the master and the others move down), `"after_focused"` right after
the window that has the focus, if that one is tiled, on the same screen and shares a tag with the
new one; otherwise last. Windows that do not open as tiles are not concerned: dialogs and other
floating windows, scratchpads, and an app that takes its terminal's place. Windows that come
back after a reload keep the order they had. Any other word is an error in the file.

The keys that move the focus and the windows by direction (`Super` + arrow keys and the others
in the [key table](../README.md#key-bindings)) need no settings. An arrow goes to the tile that
shares part of the edge on that side; of several, to the one used last. Floating windows are
reached when no tile is on that side, by where their middles lie. With one window at a time,
left and up go to the previous window and right and down to the next. At the edge of a screen
the arrow goes on to the screen beside it. The gaps may be as wide as `inner_gap_px` allows.

`Super+Ctrl` + arrow moves a border of the tile by 5 % of the screen, the way the arrow points: the
border to its right or below it, or the one on the other side if the tile is the last there. A
floating window gets larger with right and down, smaller with left and up. A tile keeps at least a
tenth of what it shares with its neighbour. `Super+Ctrl+E` gives all tiles the same size again, and pressed once
more the master area the size of `mfact`. The sizes are kept over a reload and saved in a scene.

Several windows can share one tile, like the tabs of a browser. `Super+G` makes the focused window a
group; windows opened from it become tabs, unless `group_new_windows` is `false`. `Super+Page Down` and
`Super+Page Up` show the next and the previous tab. `Super+Ctrl+Shift` + arrow takes the window out of
its group on that side, or puts a single window into the tile there. `Super+G` once more takes the
group apart. A group moves, floats and is fullscreen as one window, its tile is as large as the most
demanding tab needs, and it comes back after a reload. Closing a tab shows the one before it; the last
window left is no group any more. The tabs are in a strip
above the window: a click shows one, the middle button closes its window, the wheel goes through them.

A window that says it needs more room than its tile gets it, if the screen has enough. The others make
room together: each keeps about 300 × 160 pixels while that is possible, or its size if it was smaller.

A window that says it cannot get larger than some size gets no more than that, and the others get what is
left. If no other can use it, the window stands in the middle of its place. Where the gaps are what makes a
window too small, they are halved or left out on that workspace until there is room again.

A layout chosen with a key (`Super+T`, `Super+M`, `Super+F`, or `Super+]` and `Super+[` for the
next and previous one) or in the bar stays on that workspace until you
log out, also over a reload. Changing `tag_layouts` in the
file counts at once for the workspaces it names, and `default_layout` for those where no layout
was chosen. A name that is no layout is reported
in the compositor's log and `tile` is used. `outer_gap_px` is what stays free at the edge of
the screen and `inner_gap_px` what stays free between two windows; the master area's share is
counted from the middle of the gap beside it.
A click on the small picture of the layout in the bar opens a list of all layouts, also of those
that are not in `layout_cycle`, with their shortcuts; the active one is marked. Click one, or use
the arrow keys and `Enter`; `Escape` or a click elsewhere closes the list. The wheel on the
picture does what `Super+]` and `Super+[` do.

The two keys pass over layouts that would leave every window where it is: with two or three
windows several of them look exactly like `tile`.

The layouts (`cargo run -p trellis-layout --example arrange -- fair 5` draws one as text):

| Name | Bar | What it does |
| :--- | :--- | :--- |
| `tile` | `[]=` | Master windows on the left, the others in a column on the right. |
| `tile_left`, `tile_bottom`, `tile_top` | `=[]` `TTT` `LLL` | The same with the others on the left, at the bottom or at the top. |
| `center` | `\|M\|` | The master in the middle, the others alternating left and right. With fewer than two others it is `tile`. |
| `fair`, `fair_horizontal` | `###` `===` | A grid in which every window has about the same room, filled column after column or row after row. |
| `dwindle`, `spiral` | `[\]` `[@]` | Every window takes half of what the one before left, toward the bottom right corner or winding inward. |
| `tree` | `[Y]` | A new window takes half of the one in use: the right half of a wide tile, the lower half of a tall one. Nothing else moves, and every border can be dragged on its own. |
| `zones` | `[Z]` | Three fixed places, the middle one wide. A window takes the first free place, and one that closes leaves it free. See [Zones](#zones). |
| `corner_nw`, `corner_ne`, `corner_sw`, `corner_se` | ``[`]`` `[']` `[,]` `[.]` | The master in that corner, the others in a column beside it and a row under or over it. |
| `magnifier` | `[+]` | The focused window large in the middle, the others in strips behind it. |
| `monocle` | `[M]` | One window at a time, as large as the work area. |
| `fullscreen` | `[F]` | One window at a time, without gaps. The bar stays visible. |
| `columns`, `rows` | `\|\|\|` `=-=` | All windows side by side, or one above the other. |
| `floating` | `><>` | No tiling: every window keeps its place. |

Names are forgiving: `Tile-Left`, `centre` and `max` (for `monocle`) are understood.
`nmaster` is what each workspace starts with; there is no key for it, but the AI can change it.
`nmaster = 0` leaves out the master area: with `column_count = 3` that gives three equal columns.

A window is fullscreen when its program asks for it (a video, `F11`, a game) or with
`Super+Shift+F`; there is nothing to configure. It covers the bar. Notifications, the volume
display, the launcher and the power menu still appear above it. A new tiled window, or moving the
focus to one, ends fullscreen; a floating window that opens stays above it.

### Your own layouts

A layout is a small script. Save it in `~/.config/trellis/layouts/`; the name of the file is the
name of the layout, so `shelf.rhai` is `shelf`:

```rhai
// The first window on top, the others side by side below it.
fn info() {
    #{ name: "Shelf: one above, a row below", symbol: "[_]", master: "top" }
}

fn arrange(ctx) {
    if ctx.count == 1 {
        return [ctx.area];
    }
    let below = ctx.area.without_top(ctx.master_share);
    [ctx.area.top(ctx.master_share)] + below.columns(ctx.tiles.extract(1))
}
```

It is in the list in the bar at once, with its picture, and `Super+]` reaches it. It works
wherever a layout has a name: `default_layout`, `tag_layouts`, `layout_cycle`, `[keys.layouts]`
and scenes. When you save a change, the windows move within a second.

`arrange` returns one rectangle for each window; gaps are added afterwards. `info` is optional.
Everything a script can use is in the
[description of the crate](../crates/trellis-layout-script/src/lib.rs), and there are
[examples](../crates/trellis-layout-script/examples/layouts) to copy.

A layout can also remember something for each workspace, take the keys of the tree layout and let
its borders be dragged: see `memory` in that description, and `hinge.rhai` among the examples.

- A file with a mistake is not used, and a notification says what is wrong. Workspaces that had the
  layout get their usual one until it is right again.
- A script sees numbers only: no titles, programs, files or network. It has 5 ms for an answer;
  after being too slow three times it is left alone until you change the file.
- After two crashes in a row (safe mode) no scripts are read.

### Zones

Places that are always there, for a wide screen or for programs that belong somewhere. `zones` has
three. `Super+Shift+Z`, or "Edit zones…" at the end of the bar's list of layouts, opens an editor for
a set of your own:

- Click a place and split it with `V` (side by side) or `H` (one below the other); `Delete` gives its
  room to the places beside it. `1`, `2` and `3` begin with a ready-made set.
- Drag a border; what touches it comes along. By keys: arrows choose a place, `Shift` + arrow moves
  its border.
- `Ctrl+Z` takes a change back, `Enter` saves and uses the set, `Escape` leaves everything as it was.
  Any other shortcut closes the editor too, without saving.
- It edits the set the workspace has, if that is a file of yours, else `my_zones.toml`. The file from
  before is kept with `.before` at the end of its name; comments in it are only kept there.

A set is a file in the same folder; `wide.toml` is the layout `wide`:

```toml
name = "Wide: a large place and two small ones"   # may be left out

[[zone]]          # in percent of the screen without the bar
x = 0
y = 0
w = 70
h = 100

[[zone]]
x = 70
y = 0
w = 30
h = 50

[[zone]]
x = 70
y = 50
w = 30
h = 50
```

- A new window takes the first free place, in the order of the file. When all are taken, it shares
  the place of the window you are in.
- A window that closes leaves its place free; the others stay where they are.
- Drag a window to another place: an outline shows where it lands. On the middle of a window the two
  trade places, near its edge they share one. `Super+Shift` + arrow takes the window to a free place
  on that side, or trades it with the window there.
- Places may leave holes or lie over each other; the window you are in is then on top. There may be
  up to 32.
- A place keeps its size. A window that needs more room sticks out.

### Shortcuts for layouts

```toml
[keys.layouts]
fair = "Super+Alt+F"
center = "Super+Alt+C"
tile = "Super+Alt+T"            # instead of Super+T
```

One shortcut for each layout, by the names in the table above. Layouts without one are reached
with `Super+]` and `Super+[` or from the list in the bar, which shows these shortcuts too; `tile`, `monocle` and `floating` keep `Super+T`, `Super+M` and
`Super+F` unless they get another here. A shortcut is `Super`, if wanted `Ctrl`, `Alt` and
`Shift`, and one key: a letter, a digit, `F1` to `F12`, `Space`, `Enter`, `Escape`, `Tab`, `Left`,
`Right`, `Up`, `Down`, `PageUp`, `PageDown`, `[` or `]`. Trellis itself uses none with `Super+Alt`, so all of those are
free. (In a session inside another desktop, where `Alt` stands for `Super`, they do not work.)

A change counts at once, and the list of shortcuts (`Super+S`) shows it. A shortcut that
something else has goes to the layout, and the other one is without; the log says so. Tags,
arrow keys, lock, Privacy Blackout, log out, reload, safe mode and the AI keys cannot be taken.
The same shortcut for two layouts, or a text that is no shortcut, is an error in the file.

### Shortcuts for programs

```toml
[keys.apps]
brave-browser = "Super+Alt+B"
"org.kde.dolphin" = { keys = "Super+Alt+E", new = true }   # a new window every time
```

The name is that of the program's desktop file without `.desktop`, as in `/usr/share/applications`.
A name with a dot in it stands in quotes.

- **No window yet:** the program starts. Pressing again while it starts does nothing.
- **It has a window elsewhere:** you go there, to the one you used last, on its workspace.
- **You are in its window already:** you go to its next one, and with each press on to all of them.
- **Terminals**, and programs that run in one, open a new window every time. So does any program
  with `new = true`. The terminal that `Super+Enter` opens comes back after a reload here as well.

The shortcuts follow the rules of those [for layouts](#shortcuts-for-layouts), and `Super+S` lists
them by the program's name. If a program is not installed, a notification says so when you press.

## Input

```toml
[input]
xkb_layout = ""                 # "us", "us(dvorak)", "us, de"; empty: the system's
xkb_options = ""                # "ctrl:nocaps", "grp:alt_shift_toggle"; empty: the system's
repeat_rate = 25                # keys per second, 1 to 200
repeat_delay_ms = 400           # 100 to 2000
touchpad_tap_to_click = true
touchpad_natural_scroll = true
touchpad_click_method = "default"   # "button_areas" or "clickfinger"
three_finger_tag_swipe = true   # three fingers sideways change the workspace
focus_follows_mouse = true
power_button_menu = true        # false: the power button shuts down at once, as without Trellis
drag_snap_px = 10               # how near a moved window sticks to an edge, 0 (never) to 100
```

### Keyboard layouts

`xkb_layout` names up to four layouts, each with its variant in brackets. Without one Trellis takes what
the system was set to (`localectl`, or `/etc/default/keyboard` on Debian and Ubuntu). A change counts at
once. `localectl list-x11-keymap-layouts` and `localectl list-x11-keymap-variants us` show what there is.

With several layouts, name a way to switch in `xkb_options`, such as `grp:alt_shift_toggle` or
`grp:caps_toggle`. `grp:win_space_toggle` does nothing: `Super+Space` is a shortcut of Trellis already.

Shortcuts follow the letters of the layout in use: `Super+F` is the key that types F. Digits keep their
place in the top row. Letters that are not Latin count as those of the next layout in the list that has
Latin ones, or else as the US letter in the same place.

### Touchpad gestures

Move **three fingers sideways** to go to the workspace before or after this one. That
workspace comes along with your fingers (not with `animations = false`), and it changes when you
lift them, if they went far enough or left quickly; go back with them first and nothing happens. With
`touchpad_natural_scroll` three fingers to the left go on to the next one, without it to the right. It
stops at workspaces 1 and 9. `three_finger_tag_swipe = false` turns it off.

All other gestures are the program's under the pointer: pinch with two fingers to zoom in a browser or
an image viewer.

### Moving and resizing with the mouse

Hold `Super` and drag anywhere in a window.

| | Left button | Right button |
| :-- | :-- | :-- |
| Floating window | Moves it. It sticks to the edges of the screen and the bar. Let go with the pointer on the tabs of a group, it becomes one of them. | Resizes it at the nearest corner; near the middle of a side, only that side. |
| Tiled window | Swaps it with the tile you drag it onto. With a group, once you let go; on the tabs of the group it becomes one of them, with all its own if it is a group. | Moves the borders at the nearest corner or side: that of the master area, like `Super+H` and `Super+L`, and those between the other tiles. |

In the `tree` layout `Super+Ctrl+T` turns the window in use and what is beside it by a quarter: side by side becomes
one above the other, and after four times all is as before. `Super+Alt` with an arrow chooses on which side of the
window in use the next one opens; an outline shows the place, and the same arrow again takes it back. It counts for
one window, also when new windows would otherwise open as tabs or as the master.

In the `tree` layout a dragged window moves only when you let go of it. Near an edge of another
window it takes that half of it, in the middle the two trade places, at the edge of the screen it
takes that half of everything, and on its own place it stays. Faint outlines show where the other
windows go.

A tiled window stays tiled. While you drag it, an outline shows the place it gets when you let
go. A tab dragged off its strip, without `Super`, takes its window out of the group in the same
way. In the one-window layout, and for a fullscreen window, dragging does
nothing. Programs that draw their own title bar can be moved by it while they float.

`Super+Shift+Space` floats the focused window, or puts it back into the tiling. In the floating
layout (`Super+F`) every window floats: they stay where they are until you move them, and
`Super+T` tiles them again. A window comes back to the place it floated at last, also after a
reload. A click brings a floating window to the top.

On a touchpad, tap and then drag for the left button. For the right one tap with two fingers and
then drag with one, or press the lower right corner and move with another finger.

### Windows that want attention

A program can ask for the focus, for example a browser when you click a link in the terminal. It
gets it only if you pressed or clicked something for it just before and nothing since. Otherwise its
frame and its tag in the bar change to the `urgent` colour, and you stay where you are.

### Games that hold the mouse

A game or 3D program can keep the pointer in its window or in place. Press `Super` to get it back;
click in the window to return it. The lock screen, a menu, the chat panel and switching windows free
it too.

### Keyboard shortcuts

`Super+S` or `Super+F1` lists all shortcuts, grouped, in a window over the screen. Type to search
by what they do or by key; `Escape`, the same shortcut or a click outside closes it. Another
shortcut closes it too, and runs; one that chooses or moves a window has to be pressed again.
What does not fit scrolls with the wheel, the arrow keys, `Page Up` and `Page Down`.

The list comes from the running compositor, so it shows what is in effect: the terminal that
opens, the launcher set in `[launcher] command`, and `Alt` in place of `Super` in a nested
session, and your own shortcuts for layouts, scenes and programs.

### Power button

A press opens the power menu; `Super+Escape` opens it too, whatever `power_button_menu` says. On
the lock screen the button turns the screen off, and any press wakes a dark screen. Pressing it
again while the menu is open does nothing. Holding it for several seconds still cuts the power:
the firmware does that.

| Choice | What ends |
| :-- | :-- |
| Lock, Sleep | Nothing. Sleep locks first, and is whatever `SleepOperation=` in `logind.conf` picks: suspend-then-hibernate where the machine supports it. |
| Restart, Shut down | Everything, including programs in terminals that survive a reload or a logout. |
| Log out | Programs with a window. Programs in terminals stay for the next login with `[session] keep_terminals_on_logout` and `loginctl enable-linger`. |

![The power menu, and its question before a restart](./screenshots/trellis-power-menu.png)

If anything would be closed, the menu names it and asks. It cannot see programs that run without a
window or a terminal. A program that blocks sleep or shutdown (`systemd-inhibit --list`) is
respected, and the menu says which one it is.

With `power_button_menu = false`, and on another virtual terminal, `systemd-logind` decides
(`HandlePowerKey=` in `logind.conf`). It also does in the moment after a crash of Trellis.

## After a crash

If the compositor crashes, `trellis-session` starts another one. Terminals come back with what runs in
them. Programs that can connect again (many Qt 6 programs) stay; others end, as with every Wayland
desktop. A screen that was locked is locked again, and so is one that was about to lock; Privacy Blackout
stays on. A notification says what happened, and the session log has the
details (see Diagnostics).

The second crash within ten minutes brings the default settings, in case yours are the cause. Only
`[privacy]`, `[clipboard]` and `[ai]` stay as you set them. Your file
is not changed: `Super+Ctrl+R` loads it again, and so does saving it. The third ends the session.

## Window rules

```toml
[[rules]]
name = "chat on tag 9"
app_id_regex = "^discord$"      # app_id, or the class of an X11 window
# title_regex = "..."           # one of the two is required
tag = 9                         # 1 to 9
# floating = true
# sticky = true                 # on every tag
# scratchpad = "terminal"       # Super+Shift+Enter shows and hides the slot named "terminal"
# size = [400, "60%"]           # width, height: pixels, or 1% to 100% of the screen
# place = "bottom-right"        # or center, top, left, top-left, …, or [x, y] in pixels
# slot = "master"               # the large tile; "side" for a place beside it
# share = 2.0                   # twice the space of its neighbours in a row or column, 0.01 to 10
# tabs = true                   # a tab of the other windows of this rule; false: never a tab
# output = "HDMI-A-1"           # the screen, by its connector
```

`name` is required. A rule with both expressions holds only where both match.

A rule holds when a window opens. After that you move and resize the window as you like. If
several rules match, the later one wins, setting by setting.

- `size` and `place` are for floating windows (`floating = true`). A tiled window gets them when
  you make it float. The dialogs of a program are not affected.
- `slot = "master"`: windows that open later go behind it. `slot = "side"`: alone on a workspace
  the window has all of it, and makes room for the next one.
- `tabs = true`: the second window of the rule on a workspace makes a group with the first.
- `output`: without that screen the window opens on the one in use, and moves over when the
  screen is connected.

The calculator always at the lower right, and terminals always as tabs:

```toml
[[rules]]
name = "calculator"
app_id_regex = "calculator|kcalc"
floating = true
size = [400, 560]
place = "bottom-right"

[[rules]]
name = "terminals"
app_id_regex = "^foot$"
tabs = true
```

The default rules float picture-in-picture windows, the terminal launcher, the note popup, the
safe shell and the password dialogs of the known polkit agents. Repeat the ones you want to keep:

```toml
[[rules]]
name = "picture-in-picture"
title_regex = "(?i-u)picture[- ]in[- ]picture"
floating = true
sticky = true

[[rules]]
name = "trellis-note"
app_id_regex = "^trellis-note$"
floating = true

[[rules]]
name = "trellis-safe-shell"
app_id_regex = "^trellis-safe-shell$"
floating = true

[[rules]]
name = "trellis-launcher"
app_id_regex = "^trellis-launcher$"
floating = true

[[rules]]
name = "polkit-agent"
app_id_regex = '^(org\.kde\.polkit-kde-authentication-agent-1|polkit-gnome-authentication-agent-1|lxqt-policykit-agent|polkit-mate-authentication-agent-1)$'
floating = true
```

## Launcher

```toml
[launcher]
lines = 12                      # 1 to 50
position = "center"             # "top" or "bottom"
# command = ["fuzzel"]          # run another launcher instead; a list, no shell
```

`Super+R` opens `bemenu` with your installed applications from `j4-dmenu-desktop`, most used
first, in the bar's font and the theme's colours. If either program is missing, it opens a
simple launcher in a terminal instead: `$TERMINAL` if that is set, otherwise the first installed of
`foot`, `kitty`, `alacritty`, `konsole` and `wezterm`.

## Notifications

```toml
[notifications]
enabled = true                  # false leaves the job to mako, dunst, ...
timeout_secs = 6                # 1 to 600, for notifications that name no time
position = "top_right"          # "top_left", "bottom_right", "bottom_left"
max_visible = 5                 # 1 to 10
```

Click a card for its default action, and dismiss it with the X or a right click. The timers
stop while the pointer rests on the cards, and a card that comes while you touch nothing keeps its
whole time until the next key or movement, so you do not miss it when you are away. Critical notifications stay until dismissed. On the
bell: left click shows the last 50 (kept in memory only), middle click dismisses all, right
click turns do-not-disturb on or off (the bell is struck through while it is on; it stays on over a
reload, and is off after a login). While the session is locked nothing is shown; what arrives
appears after you unlock. Text is shown plain, links are not opened, and icons must be PNG or
raw pixels.

## System tray

The `tray` module shows apps that use `StatusNotifierItem` (AppIndicator). Left click activates,
middle click is the app's second action, right click opens its menu. NetworkManager's applet
needs `nm-applet --indicator`. An icon that exists only as SVG is shown as the app's initial.
Without `tray` in `modules`, the job is left to another bar.

## Lock, screen and stay-awake

```toml
[privacy]
blackout_on_screen_lock = true  # Privacy Blackout while the session is locked
indicator_border_px = 3         # 1 to 16
idle_lock_timeout_secs = 300    # 0: never lock by itself; this and the next three: at most 86400
screen_off_locked_secs = 30     # on the lock screen; 0: never
screen_off_idle_secs = 0        # unlocked; going dark this way also locks
screen_off_awake_secs = 600     # while stay-awake is on, 0: never; wakes unlocked
awake_battery_warn_pct = 15     # stay-awake warns at this charge; 0: never
awake_battery_release_pct = 10  # stay-awake lets a discharging laptop sleep again; at most the one above, 0: never
stay_awake_default = "off"      # "idle", "sleep" or "screen"; read at login only
mask_clipboard_after_blackout = true
private_windows = []            # more programs that are black in every screenshot, by app_id
# fingerprint_finger = "right-index-finger"   # for readers that check only one finger; left- or right-,
                                # then thumb, index-finger, middle-finger, ring-finger or little-finger
```

`mask_clipboard_after_blackout` is a rule for AI clients that read the clipboard. No such client
exists, so it changes nothing you can see.

Stay-awake has three levels. The cup on the bar, right of the tools, shows what is on, and rests
cold while nothing is. Click it for the next level: no idle lock, then no sleep either,
then the screen stays on too, then off.
Right-click it for a time (30 minutes, 1 hour, 2 hours, or until you turn it off), "Screen off
now" and "Lock now". Rest the pointer on it to read what is on, how much time is left, which app
keeps the computer awake, and what a click does. The wheel does nothing.

The same on the keyboard and with `trellis-awake`:

| Command | Key | Effect |
| :-- | :-- | :-- |
| `trellis-awake on` | `Super+Shift+A` | No idle lock. The screen may still go dark, and wakes unlocked. |
| `trellis-awake sleep` | `Super+Ctrl+A` | Also blocks suspend and sleep on lid close. |
| `trellis-awake screen` | | As `sleep`, and the screen stays on (`screen_off_awake_secs` does not count). |
| `trellis-awake on --for 1h` | | As `on`, `sleep` or `screen`, but turns itself off: `45m`, `1h30m`, at most `168h`. |
| `trellis-awake off` | the same key again | Normal behaviour. |
| `trellis-awake blank` | `Super+Shift+B` | Screen off now. |
| `trellis-awake lock` | `Super+Shift+L` | Lock now. |
| `trellis-awake status` | | What keeps the computer awake. |

A time counts on while the computer sleeps and survives `trellis-reload`. After a crash or a new
login stay-awake starts from `stay_awake_default`. Clicking the cup or picking another level in its
menu keeps a time that is running; the keys and `trellis-awake on`, `sleep` or `screen` without `--for` end
it. If the system refuses to block sleep, the cup shows an exclamation mark and says so.

### Private windows

Windows of password managers (KeePassXC, Bitwarden, 1Password, KWallet and others) and the small
windows that ask for a passphrase are black in every picture of the screen: what the AI sees, a shared
screen, and your own screenshots. The AI does not get their titles either. No setting turns this off;
`private_windows` adds programs by their `app_id`.

A password manager that is an extension of your browser is part of the browser's window, so it is not
covered. The bar may show the title of the window you are using, in pictures too. A copy that a password
manager marks as secret cannot be pasted into the chat panel.

A message that looks as if it had a password, a key or a card number in it is not sent at once: the
chat panel says so, and `Enter` right after that sends it all the same. Said with the panel closed, it
waits in the box. It is never used for a web search. A window title that looks like that is left out of
what the AI is told. This is a guess by the look of the words, not a guarantee: a password in an
ordinary sentence or inside a command can pass. Messages are not looked at where only the `local`
provider may answer and its model runs on this computer.

## Low battery

```toml
[power]
battery_low_pct = 15                    # a warning at or below this; 0: none
battery_critical_pct = 5                # at or below this, a minute to plug in; at most battery_low_pct, 0: never
battery_critical_action = "hibernate"   # "sleep", "shut_down" or "nothing" (only a warning)
```

The warning comes once, stays until you close it, and goes by itself when you plug in. It comes
back only after the charge has been more than 3 % above `battery_low_pct`.

At `battery_critical_pct` a message counts down one minute, with "Hibernate now" and "Cancel" on
it. Plugging in ends it too. Then the screen locks and the computer hibernates, so that everything
open is still there when you turn it on again. Where hibernating is not set up it sleeps instead.
Stay-awake does not prevent this; it is turned off. Another program that blocks sleep does, and
you are told which. "shut_down" loses what is not saved.

## Clipboard

```toml
[clipboard]
enabled = true             # false: nothing is read or kept, and Super+V only says so
entries = 100              # how many copies the list holds, 1 to 500
clear_on_lock = false      # true: locking the screen drops the list and the kept copy
```

All three apply at once when the file is saved.

What you copied stays when its program closes, and the copies before it are in a list on `Super+V`.
`trellis-clip`, which the session starts by itself, reads each copy and offers it again once its
program is gone.

**The list.** `Super+V` opens it at the pointer, newest on top, on the entry *before* the current one.

- Quick: keep `Super` down and tap `V` until you are on the entry you want; letting go of `Super` makes
  it the clipboard. `Super+Shift+V` goes the other way.
- At leisure: tap `Super+V` once and let go. Arrow keys, `Page Up`, `Page Down`, `Home`, `End` and the
  wheel move, `Enter` or a click takes an entry, and typing shows only the entries that contain every
  word typed.
- `Delete` drops one entry; dropping the current one empties the clipboard. `Shift+Delete` or the
  button "Clear all" drops everything, the clipboard too.
- `Escape`, a click outside or any other shortcut closes it, and nothing is taken.
- Taking an entry pastes nothing; paste as usual.

`·` stands for spaces at the start and end of a line and for more than one in a row, `↵` for the end
of a line, and `�` for characters that cannot be seen or only look like a space. Files are shown by
name, unless the copy also has a text that is not just their paths: then that text is shown, as a
terminal would get it. The same thing copied again moves to the top.

**What is kept, and who sees it.**

- Trellis keeps it in memory only: it writes nothing of it to a file or a log, and the AI does not see
  it. It is gone when you log out. The list is left out of screenshots, screen capture and what the AI
  sees of the screen.
- **Hibernation writes all memory to disk**, the copies included, and so does suspend-then-hibernate
  after its time. Only an encrypted swap protects them there. `clear_on_lock = true` drops them
  before, if the screen is locked before the computer sleeps.
- Without hibernation, large copies may be swapped out if the system limits locked memory
  (`ulimit -l`), and so may the lines shown in the open list.
- A copy that a password manager marks as secret (`x-kde-passwordManagerHint`, set by KeePassXC and
  others) is never read or listed. This cannot be switched off. A password copied from a program that
  sets no such mark cannot be told from other text, and is in the list.
- While the screen is locked nobody can copy or paste, the lock screen and X11 programs included, and
  the list does not open. After unlocking, the clipboard and the list are what they were.
- During Privacy Blackout nothing is read and the list does not open.
- Of one copy it keeps the text, HTML, links to files and one picture format, up to 16 MB together,
  and waits at most 5 seconds for a program to deliver them. All entries together take up to 64 MB;
  the oldest go first.
- Small pictures are shown for PNG, which is what programs offer for a copied picture.
- Files that were *cut* come back as *copied*: pasting a kept copy never moves files.
- After a `trellis-reload` the list is still there.
- `wl-copy --clear`, or a program that clears the clipboard by itself, as password managers do after
  some seconds, empties the clipboard and drops that copy from the list; earlier ones stay. Not for
  X11 programs: what they clear comes back.
- It relies on `kernel.yama.ptrace_scope` being 1 or more (the default on Arch). At 0, any of your
  programs can look into the others, and so read the clipboard too.
- Programs of yours that run outside a sandbox are trusted. Neither the capture rules nor Privacy
  Blackout protect what windows show from them, the open list included.

## Startup programs

```toml
[session]
xdg_autostart = true            # false: only the polkit agent and [[autostart]]
autostart_skip = ["pam_kwallet_init"]   # desktop-file ids that are never started
polkit_agent = "/usr/lib/polkit-kde-authentication-agent-1"   # "" for none
keep_terminals_on_logout = false

# [[autostart]]
# name = "notes"
# command = "foot"
# args = ["-e", "nvim"]
```

At login Trellis starts the polkit agent (password dialogs; if the KDE one is missing it tries
those of GNOME, LXQt and MATE), then XDG autostart entries from `~/.config/autostart/` and
`/etc/xdg/autostart/`, then your `[[autostart]]` entries. Each runs in its own `systemd --user`
scope.

After a `trellis-reload`, programs that are still running are left alone. Programs that ended
with the old compositor are started again, once. A program you quit stays closed until the next
login, except the polkit agent. A program that exits within a minute three times in a row is
given up on.

`keep_terminals_on_logout = true` keeps terminals running after you log out and opens them again
at the next login. It needs `shpool` and `loginctl enable-linger`.

With `shpool` installed, terminals survive a `trellis-reload`. They keep their titles until the
program inside sets another. Trellis tells each new one about the
session (its message bus, Wayland, the desktop's name), so programs started there behave as if
started from the launcher, and passes on the terminal's `COLORTERM`, without which `ls` prints no
color in foot. Your `~/.config/shpool/config.toml` still counts and is not changed: a
list in `forward_env` gets these variables added, `true` or `false` is left as it is. With `false`,
a Chromium browser started from a terminal signs you out everywhere, because it cannot reach its
password store.

```sh
trellis-session autostart --dry-run          # what would start, and why the rest is skipped
journalctl --user -u 'app-trellis-*'         # output of the started programs
systemctl --user list-units 'app-trellis-*'  # what is running
```

## Scenes

A scene sets the desktop up for one kind of work: programs and terminals, each on its workspace.
Each scene is a file of its own, `~/.config/trellis/scenes/NAME.toml`. `3d-printing.toml`:

```toml
name = "3D printing"
show = 1                                   # look at this workspace afterwards; may be left out

[[workspace]]
number = 1
apps = ["com.orcaslicer.OrcaSlicer", "org.gnome.Calculator"]
master = "com.orcaslicer.OrcaSlicer"       # has the master area; default: the first program
layout = "tile"                            # may be left out
master_size = 60                           # percent of the screen, 10 to 90; may be left out
masters = 1                                # windows that share the master area; may be left out
order = ["com.orcaslicer.OrcaSlicer", "org.gnome.Calculator"]   # of the tiles, whichever opens first; may be left out
sizes = { "org.gnome.Calculator" = 50 }    # its part of its row or column, 100 is an equal one; may be left out

[[workspace]]
number = 4
terminals = ["~", "~/Projects"]            # one terminal in each folder
groups = [{ tabs = ["~", "~/Projects"], shown = "~/Projects" }]   # share one tile, as tabs; may be left out
```

It can also change settings for as long as it is on. This goes above the first `[[workspace]]`:

```toml
while_on = { stay_awake = "screen", do_not_disturb = true }   # each may be left out
```

`stay_awake` is `on` (does not lock by itself), `sleep` (stays awake) or `screen` (the screen stays on too).
A scene is on until `trellis-scene end`, "End scene" in the launcher, the start of another scene, or the end
of the session. Then each setting is as it was before, unless you changed it meanwhile: your choice stays. The
cup and the bell in the bar show both. A scene that the AI starts changes no settings.

A scene can also belong to a project and open its files, folders and web pages. `lamp.toml`:

```toml
name = "Lamp"
project = "~/Projects/lamp"                # paths below that begin with neither / nor ~ are in it

[[workspace]]
number = 1
open = [
    { path = "lamp.3mf", with = "com.orcaslicer.OrcaSlicer" },   # a file, and what opens it
    { path = "todo.md" },                                        # a plain document: your default program
]

[[workspace]]
number = 2
terminals = ["."]                          # in the project's folder
open = [
    { path = "." },                        # the folder, in your file manager
    { page = "https://example.org/lamps" },
]
```

- `with` is a desktop-file id, like those in `apps`. Without it, text, PDF, pictures and office files
  open in your default program, folders in your file manager and pages in your browser. Any other
  file needs `with`, because opening it may run something.
- `memory`, in a saved scene, is what the layout remembers, such as the cuts of the tree layout. Its
  windows are numbers in `order`. Take `memory` out if you change `layout`.
- `master`, `order`, `sizes` and the `tabs` of `groups` name a file or page by its `path` or `page`, as written there.
- A program can be on two workspaces, with a window on each. The second opens when the first is there.
  Two windows of it on one workspace are not told apart.
- A file that is missing is named, and the rest starts. A file that is open already is not opened
  again if the scene opened it, or if its program was started with it. If you opened it from the
  program's own menu, Trellis cannot know; it is handed to the program once more.
- What you had not saved, and where you were in a file, is up to each program.
- After you started it, `/workshop` alone in the chat panel (`Super+Space`) begins the
  [workshop chat](../README.md#security-and-privacy) about its project, and `Super+N` offers that project first
  when the window does not tell one. A scene that the AI started does not change this.
- The scene stays with your settings and is never read from the project's folder, so a project from
  somebody else cannot start anything.
- "Save this as my 3D printing workspace": the AI can ask for a scene of what is open. A card shows everything
  that would be in it, each time, and only your click writes it. A scene with that file is kept beside the new one.
- When the AI starts a scene, it opens the files you would not be asked about one by one: plain documents
  and pictures in `~/Projects` and `~/TrellisWorkspace`, folders in the file manager, and `https` pages. Models
  (3MF, STL, STEP) too, if the scene says with which program. The card shows each with its program. If a file
  that has a program in the scene changed, you are asked again. Everything else is left for you; the card says so.

| Command | What it does |
| :-- | :-- |
| `trellis-scene` | Lists the scenes, and says which file has a mistake. |
| `trellis-scene start 3d-printing` | Starts one. |
| `trellis-scene save --ask` | Asks for the name in the launcher's menu (`bemenu`), and says in a notification what was saved. |
| `trellis-scene undo` | Takes the last start back: windows that were open, layouts, the workspace shown, the settings and the current project are as before, except what you changed since. What it opened stays open. Once, and not over a reload; also in the launcher. |
| `trellis-scene end` | Puts back the settings of the scene that is on. Its windows stay open. |
| `trellis-scene save 3D printing` | Makes one of what is open now: the programs on each workspace, the folders of the terminals, the layouts, the masters, the groups, the order and sizes of the tiles and the shape of a tree. Not what runs in a terminal. |
| `trellis-scene save --replace 3D printing` | The same, over the scene of that name. The old file is kept as `3d-printing.toml.old`, earlier ones as `3d-printing.toml.old.1` and so on. |
| `trellis-scene save --project ~/Projects/lamp Lamp` | A scene for that project: also the files and folders in it that programs were started with, for instance from your file manager. What a scene opened is saved in every case. |
| `trellis-scene add lamp notes.txt https://example.org` | The scene also opens these files, folders and pages, on the workspace it shows. `--workspace 2` is another one, `--with org.kde.kate` another program than usual. The rest of the file, comments included, stays as it is. |

A file that you opened from a program's own menu cannot be seen from outside. Add it with
`trellis-scene add`. Files outside the project are left
out, and no command line is ever saved.

The launcher (`Super+R`) lists them too, as "Scene: 3D printing". "Save as a scene" there asks for a name
and saves what is open; if there is a scene with that name, it asks before it replaces it. A scene can have a shortcut, by the
name of its file, in `trellis.toml`:

```toml
[keys.scenes]
3d-printing = "Super+Alt+P"
```

The rules are those of the [shortcuts for layouts](#shortcuts-for-layouts), and `Super+S` lists it.
Something is shown only if a part did not work.

You can also ask the AI: "start my 3D printing scene". It needs `"launch"` in `[ai.actions]`;
without `"move"` it leaves open windows where they are, without `"tags"` it does not switch to
`show`, and without `"arrange"` it leaves the layouts alone. It can save what is open as a scene, with a
card each time (below), and it cannot start one after reading from the web.

The first time, a card asks you: it lists the programs on each workspace. If you allow it, the AI may
start that scene without asking until the scene or one of its programs changes. If you say no or do
not answer, the next card is for a single start. A scene that is too long for the card, or has
accents or symbols in its names, only you can start.

- Programs are named by their desktop-file id, the file's name in `/usr/share/applications` without
  `.desktop`. Commands are not accepted.
- What is open already is moved to its workspace, not opened again. Nothing is closed.
- The windows do not take the focus. Look elsewhere while they load; they still go where they belong.
- The master stays the master when other windows open, until you put another one in its place.
  With `terminals` only, the first terminal is the master; `master = "terminal"` says so where there
  are programs too.
- A window is recognized for two minutes after its program was started, ten if it is the first. One
  that you open from a window of the same program appears where you are.
- A terminal in a folder is an ordinary shell there, with whatever your shell does in that folder.
  Do not name a folder on a network drive that may be away: the desktop waits for it.

## AI

```toml
[ai]
providers = ["claude", "local"]  # tried in this order; "gemini" only if you add it
idle_minutes = 30               # then the next question starts a new conversation; 0 = never

[ai.claude]
# model = "opus"                # default: Claude Code's own default
accept_tools = []               # tools added by a Claude Code update that you accept

[ai.gemini]
# model = "..."                 # see `agy models`

[ai.local]
endpoint = "http://127.0.0.1:8080"   # an OpenAI-compatible server, plain HTTP
# model = "..."
max_tool_rounds = 8             # 1 to 32

[ai.actions]
allow = ["focus", "move", "tags", "arrange", "launch", "open", "volume", "brightness", "conjure", "system"]
```

- **Providers.** `claude` runs the Claude Code program (`claude`), `gemini` the Antigravity
  program (`agy`), and `local` talks to a server you start yourself, such as llama.cpp's
  `llama-server`. The next one is tried only if one is not installed, not running, signed out or
  out of quota before it has said anything. Nobody else is asked: a question for Claude goes to
  Google only if you put `gemini` in the list yourself. If you want nothing sent to a cloud service, use
  `providers = ["local"]` with an endpoint on this computer.
- **A new conversation after a break.** After `idle_minutes` (at most 1440) without a question or
  an answer, the next question starts a new conversation. The time counts sleep, and goes on
  across closing the panel, a reload and a new login.
  - **In the chat panel** a bar above the message box says so before you send. `Ctrl+O` or its
    button goes on with the old conversation instead; what you were writing stays. At any other
    time `Ctrl+O` goes back to the conversation before this one, and again to change your mind.
    A reply under way and a card that waits belong to their conversation however long they take.
    The panel reads the setting again while it is open.
  - **In a terminal** `trellis-ai ask` does the same and says so. `--continue` goes on with the
    last conversation, `--previous` goes back to the one before, `--fresh` starts a new one, and
    `--new` (like `trellis-ai new` and `Ctrl+N`) also forgets the others. It is refused while another
    question is still being answered.
  - **A workshop chat** belongs to its project folder and does not end by itself; `Ctrl+N` starts
    it afresh.
  - **What is kept.** One conversation besides the current one, on this computer, for 24 hours
    after it ended. Then Trellis deletes it, the next time the panel or `trellis-ai` looks
    (the panel does every hour, once it has been opened). Nothing of it goes to a provider unless
    you go on with it. Claude Code and `agy` keep transcripts of their own by their own rules, and
    deleting Trellis's files does not delete those.
- **Actions** in the list run without asking you, except some of `open` and all of `system` and
  `terminal`, which show you a card. `allow = []` makes the AI read-only. `close`
  (asking a window to close) is off by default because an app may drop unsaved work. `gemini`
  cannot see or control the desktop.
- **How busy the computer is.** `system` lets the AI ask why the computer is slow. Trellis reads
  the figures (processor, memory, disk, how long programs wait), the list of the busiest and
  hanging programs, or the last times at which programs were held up and which were busy then
  (kept in memory only, and not in Privacy Blackout), and a card shows you the exact text. The AI gets it only if you agree: to
  programs each time, to the figures once or for the rest of the chat. What a cloud provider's AI
  is told leaves your computer. The list has the programs' names and no command lines, folders or
  window titles. It leaves out password managers, and programs in `[privacy] private_windows`
  whose process is named like the last part of the `app_id`.
- **What the computer is made of.** `system` also lets the AI ask for the model, the system, the
  disks, sound and USB devices by model, how many screens and at which sockets, whether there is a
  camera, the battery, and whether the internet can be reached and the network, Wi-Fi,
  Bluetooth and a VPN are on. You read it on a card each time. Names of networks, addresses, serial
  numbers and your Bluetooth devices are not read.
- **Ending a program that hangs.** With `system` the AI may also ask to end one process, if it was
  in the last list of programs you let it have in this conversation. A card shows its name,
  number, file, age and memory, every time, and only a click or a key answers it. Trellis asks the
  program to end; if it is still there after five seconds, a second card asks about force. Never
  ended are programs of other users, password managers, parts of Trellis, what the session needs
  (systemd's `session.slice`, sound, the display), what holds your terminals, the AI itself, and
  programs that let nobody look into them, such as the sandboxed tabs of a browser.
- **Widgets that show running programs** are left out of every screenshot and recording, yours
  too, and have no picture in the drawer. The AI is not told whether such a widget works.
- **Documents and folders.** `open` lets the AI open a document of yours in its default
  application, and a folder in a terminal, file manager or picture viewer. It asks with a card in
  the chat panel:
  - **once, before the first document of all** in `~/Projects` or `~/TrellisWorkspace` (made the
    first time it is needed). If you agree, plain text, Markdown, CSV, PDF and pictures in those
    two folders open without asking from then on, also after a restart. If you cancel, or let
    the card expire, nothing opens, and until you log in again (or Trellis's supervisor restarts)
    each card is for its one document only;
  - **every time, before an office file** (`.docx`, `.xlsx`, `.pptx`, `.odt`, `.ods`, `.odp`,
    `.doc`, `.xls`, `.ppt`), before a table with formulas, and before a text that may load
    pictures from the internet when shown: a picture's address can carry information out;
  - **every time, before anything in a synced folder**, such as Google Drive or Dropbox;
  - **before everything else in your home folder**, and before a folder or an application the AI
    picked. The card shows the exact application, its options and the path. Here you can also click
    **For this chat**.

  **For this chat** lets the AI open the same again without asking: other plain documents directly
  in that one folder (not in folders inside it), with the same application, or that same folder in
  that same application. A new folder under the old name is asked about again. It ends when you press New or a new conversation starts
  (also after `idle_minutes`), when you go back to the one before, when you go
  to a workshop chat, when the screen locks, with Privacy Blackout, when you take `"open"` off the list, and when Trellis reloads or
  you log in again. It takes a click; Ctrl+Enter only ever means this one time.

  For folders the AI can use `foot`, `kitty`, Dolphin and Gwenview, and choose only full screen, a
  maximized window or a slideshow. It cannot start anything else with options, and it cannot have a
  terminal run something: that is what `terminal` below is for. A terminal opened in a folder does
  run your shell's own set-up there.

  Office files made for macros (`.docm`, `.xlsm`, `.pptm`, `.xlsb` and so on), and others in which
  Trellis finds macros, are never opened by the AI. Nor are programs, scripts, source code, web
  pages, hidden files and folders, text files with HTML that could run
  (even if a log only quotes it), text files over 1 MiB, anything over 50 MiB, and anything outside
  your home folder. Nothing is opened while you are typing in a window of the application it would open
  in. The chat panel says what was opened.
  - **To take your yes back**, delete `~/.local/state/trellis/consent/open-documents.json`. It
    counts at once: the next document asks again.
  - **To switch it off**, write the `allow` list above without `"open"`. Without any list of your
    own, the AI may ask.
  - **The AI can read what it opens.** It can look at the window, and what it sees goes to its
    provider (Anthropic, for `claude`).
  - **Secrets are recognized by name only.** Outside the two folders nothing is opened whose path
    has a word like "password", "secret", "token" or "recovery code" in it. Inside them only names
    starting with a dot are kept from it, so a file called `passwords.txt` there can be opened like
    any other. A secret under a harmless name still gets a card, so read the path.
  - **Synced folders are recognized** by the names of common services (Google Drive, My Drive,
    Dropbox, OneDrive, Nextcloud, Syncthing and others), by the files Insync and others leave in a
    folder, and by the kind of file system (rclone, NFS and the like). One that shows none of these
    is treated as an ordinary folder.
- **Commands.** `terminal`, also off by default, lets the AI propose a command in the chat panel.
  Each one runs only if you click Run or press Ctrl+Enter (Enter alone never runs it;
  if a note about memory was waiting for Ctrl+Enter just then, only the click runs it), in a new
  terminal, **with all your rights and no sandbox**. Read it first: the warnings on the card, and
  the refusal of commands that name Trellis's own AI programs or folders, only look at the text and
  protect against nothing deliberate, and a card without a warning is not a safe one. An approved
  command can change your settings and what the AI remembers (what it adds with `trellis-ai memory`
  waits for your review, but it could edit the file itself). The AI is not told what the command
  printed, but it can look at the new window like at any other. A change of this setting counts
  from your next question on, also in an open panel. Turning it off, or a mistake in the file,
  takes a command that is waiting away at once.

What the AI can see and do is described under
[Security and privacy](../README.md#security-and-privacy) in the README.

## Web lookups

The AI can look something up on the web to answer a question you type in the chat panel. This is
off until you name a search:

```toml
[ai.web]
search = "claude"       # "off" (default) or "claude"; anything else is an error that lists these
```

It counts from your next question on, also in an open panel, and does not depend on which AI
answers: Gemini or a local model can use it as well.

- **What is looked up is what you typed**, never words of the AI's choosing: your message and up to two
  before it, 600 characters at most, and only messages typed key by key in the panel. Nothing you
  pasted, said or recalled goes in, nor a message with a number or code in it that the panel showed you
  first, in a reply, a proposal or a notice. (Numbers in other windows and in documents the AI opened are not known to it.) The AI can only say *that* something should be looked up. It has seen your screen and your
  notes, so it gets no say in the words.
- **The panel shows it all**: whose search it is, where the words go, the words, and the pages found.
- **`claude`** is the search built into Claude Code, and runs at Anthropic. A separate Claude run, which
  knows nothing but those messages and the date, chooses the search words, so Trellis can show
  them only once they are sent, and Anthropic's side may word them a little differently again. You need Claude
  Code installed and signed in. The search is not saved among your Claude conversations. Anthropic says that web searches count toward your usage
  limits; how much one search counts is not documented.
- **A page whose address you type** is opened instead of searching for it. Trellis fetches it itself: only `https`, only addresses
  on the public internet and not in your own network, without cookies or anything about you, at most 5 MB and 15 seconds. It can
  read plain pages; one that needs a login or builds itself with scripts comes out empty. The site sees your internet address, as with
  a browser. This needs `curl`.
- **Limits:** two lookups for each question, three searches in one, 100 seconds. Stop, a new question, closing
  the panel, the lock screen, Privacy Blackout and `search = "off"` end one that is running.
- **Afterwards the AI is on a shorter leash**, because a page can hold instructions meant for it. For as
  long as that conversation goes on, also when you come back to it after a break: every document it wants to open asks you first, whatever you allowed before;
  it cannot close windows; it starts only applications installed for the whole system, not ones from
  your home folder; and it does at most six things on the desktop for each question. Commands ask you every time anyway.
- **Not in workshop chats**, and not in `trellis-ai ask` in a terminal.

**How to add a provider** (for developers). The rules above are kept outside the provider, so a new
one is small:

1. Add its name to `SearchChoice` in `crates/trellis-proto/src/ai_web_config.rs`.
2. Implement `SearchProvider` (`crates/trellis-supervisor/src/web/search.rs`): `about()` says whose it is, where the
   words go, and whether Trellis knows them *before* they are sent (it sends them itself, as with Brave,
   Mojeek or SearXNG) or only *afterwards* (as with Claude); `search()` returns text and pages, or a reason.
   Register it in `WebDesk::installed`.
3. Add it to `KINDS` in `crates/trellis-ai/tests/web_lookup_e2e.rs`: it has to pass the same tests.
4. Say here where the words go and what it costs.

No provider needs a key yet. One that does must not take it from `trellis.toml`, which the AI can see on the
screen: it belongs in a file of its own, `~/.config/trellis/keys/NAME`, readable only by you, read by
Trellis's supervisor alone, and never shown in logs, answers or errors.

## AI memory

What the AI knows about you across conversations is one file of short notes that belongs to
Trellis, so every provider is given the same ones. Only you can write it: no model can add,
change or remove a note.

```toml
[ai.memory]
enabled = true          # false: nothing is read, saved or given to a provider
cloud = true            # false: no note is given to a provider off this computer
max_entries = 200       # 1 to 1000; saving another is refused until one is forgotten
max_entry_chars = 300   # 20 to 1000; the longest note
prompt_chars = 2000     # 200 to 8000; the most memory added to one message
```

- **What goes to a cloud provider.** With `cloud = true`, the notes that fit in `prompt_chars`
  (the most relevant first) are sent to whichever provider answers, Claude and Gemini included,
  and have then left this computer: forgetting a note later does not call it back. A note marked
  **local only** is given only to the local model, and only if `[ai.local] endpoint` is this
  computer (an address in `127.0.0.0/8`, `::1` or `localhost`); a local model on another machine counts as a cloud
  provider. `cloud = false` treats every note as local only, and "remember ..." is then answered
  by Trellis itself and not passed on. Notes that look like a password or key are refused.
- **Remembering.** In the chat panel, type `remember that I prefer dark wallpapers` (also
  `keep in mind ...`, `note that ...`, `don't forget ...`). It is saved word for word and the
  panel shows "Remembered: ..."; `Ctrl+Z` undoes the last change for a day. A privacy word
  anywhere in the message (`privately`, `private`, `locally`, `local only`, `offline`,
  `this machine`) makes the note local only. If that was not meant, `Ctrl+Enter` pressed twice
  right after shares it with cloud providers: the first press only changes the note to say
  where the text will go, and any other key, or ten seconds, calls it off.
- **The waiting list.** Only a message you typed key by key in the panel is used at once. A
  "remember ..." that was pasted or recalled, or came from `trellis-ai ask` in a terminal or
  script, and anything from `trellis-ai memory add`, waits: it is kept but given to no model
  and never read aloud. The panel shows a pasted one as untrusted text, and `Ctrl+Enter`
  accepts it (plain Enter never does). Text over 300 characters, or with characters that cannot
  be shown as they are, is shown cut and can only be accepted in a terminal. An accepted note
  stays marked as not typed (`trellis-ai memory` shows `[accepted in the panel, not typed]`).
  In a terminal, `trellis-ai memory` lists what waits and `trellis-ai memory approve N` asks
  about one that came from `trellis-ai memory add`.
- **When `Ctrl+Enter` works.** Only for the note the last answer showed, a moment after it
  appeared and for two minutes (time asleep counts), while that note is on screen and the message
  box is empty; not after the panel was closed or the
  screen locked, and not after the AI proposed a terminal command, which `Ctrl+Enter` is for
  then (the note stays on the review list). It never sends a message. If `TRELLIS_AI_CMD` points the panel at a wrapper
  script, `Ctrl+Enter` (and "typed in the panel") is refused, because `trellis-ai` checks that
  the panel itself started it. That check shows that the panel's program started the command,
  not that a key was pressed.
- **`trellis-ai memory`** lists every note; `show N`, `add TEXT`, `edit N --text TEXT`,
  `edit N --local-only` or `--shared`, `approve N`, `forget N`, `undo` and `path` do what they
  say, and `edit` alone opens the file in your editor. They work with `enabled = false` too,
  but not during Privacy Blackout or while the screen is locked.
- **Forgetting.** Type `forget that I prefer dark wallpapers`, `forget entry 3` or `forget
  that` (the note just saved) in the panel, or run `trellis-ai memory forget 3`.
  `trellis-ai memory forget --all` erases everything and cannot be undone. A pasted "forget"
  removes nothing.

A `trellis-ai` older than the one that records acceptance does not know the `accepted` field: it
refuses a `memory.toml` that has one and works without memory until it is updated. Nothing is lost.

The file is `~/.local/state/trellis/memory/memory.toml`, readable only by you. Any program
running as you can read or change it, so the waiting list is a hurdle and a visible trace, not
a wall.

## Widgets

```toml
[conjure]
enabled = true                  # false hides every widget
temporary_hours = 24            # 1 to 720: how long one you did not keep stays after its last change
step_aside = true               # false leaves floating widgets above a window that covers the whole screen
```

The AI may make widgets while `"conjure"` is in `[ai.actions] allow`, at most 8 temporary ones at a
time. It cannot keep one or float it above windows; you do that from the widget's right-click menu,
in the drawer (`Super+Shift+D`) or with `trellis-conjure keep NAME`. Kept widgets are `.rhai` files in `~/.config/trellis/sprouts/`:
edit one and it changes when you save, add one and it appears, delete one and it is listed under
"Recently closed" in the drawer. At most 32 widgets are on the screen at once; the folder can hold 256.

`Super+Shift+W` (or `trellis-shell --toggle-widgets`) hides the widgets that are on the screen; the
next press shows them again. It only hides: what is in your tools and what is on the screen stay as
they are, hidden widgets run nothing, and one that is conjured or shown meanwhile appears. They stay
hidden across `trellis-reload`, and are back after you log in again.

`Super+Ctrl+D` shows the desktop. Pressed and let go of, it takes every window of the screen out
of view, so that the widgets can be seen and used, and the next press brings the windows back,
each where it was and with the focus where it was. While `Super+Ctrl` stay down, each further tap
of `D` goes one step on instead: from the widgets to the bare wallpaper, then back to the windows,
and round again. Letting go changes nothing, and the next press after that always goes back to the
windows. Widgets hidden with `Super+Shift+W` are shown for the step with the widgets and hidden
again after it. The bar stays. Nothing is minimised and no window changes: opening a window,
going to a window or a tag, or a program that brings its window forward for you (a click on a
link, a notification's button) ends it. Windows out of view get no input and draw at most once a
second; a video in one keeps the screen on.

With `step_aside`, floating widgets leave the screen once a window has covered all of it for a fifth
of a second, and return 0.7 seconds after it no longer does. A window counts if it is fullscreen, or
floating and as large as the screen. Only the screen that the widgets are on matters.
Notifications, the volume overlay, approval cards and the power menu stay.

A widget that is off the screen runs only while you look at it in the drawer. A timer still ends: its
script leaves the time and the text with `alert_at`, and the widget process shows the notification
without running the script, at most a minute late after the computer slept. During Privacy Blackout
and behind the lock screen it waits, and then says when it was due. A widget that shows its own
"done" but does not call `alert_at` says nothing while it is out of sight. A temporary widget stays until its
timer has been told; closing it drops the timer. If the notification cannot be shown (`notify-send`
is missing or fails), it is tried again after 5 seconds, 30 seconds and 2 minutes; then the widget's
card in the drawer says that the timer ended, until you press "OK, I have seen it".

## How the AI answers

`Super+Ctrl+Space` talks to the AI without opening its window: hold it, speak, let go, and the
answer is read aloud. The keyboard stays with your window and nothing moves. The bar says in one
word what goes on, in the place of the AI's name, and a click on it opens the chat:

| Bar | Meaning |
| :-- | :-- |
| "Listening" (a coloured mark of its own) | the microphone is open |
| "Thinking", "Speaking" | it works on the answer, or reads it aloud |
| "Answer" | there is an answer you have not looked at |
| "Needs you" | something waits in the chat: an approval, or words that were not sent |

What was understood stands in the bar for a few seconds. If that is wrong, tap the same keys: a tap
stops the answer and the voice. (Escape does so only in the open panel; otherwise it belongs to your
window.) The whole conversation is in the panel (`Super+Space`), also halfway through an answer.

```toml
[ai.workflow]
profile = "quiet"     # or "standard" or "silent"

[ai.workflow.chord]   # Super+Ctrl+Space with the panel closed; each line overrides the profile
window = false        # open the panel; it then behaves as in [ai.workflow.panel]
speak = true          # read the answer aloud
approval = "say"      # when something needs your yes: "say" so, only "mark" the bar, or "open" the panel

[ai.workflow.panel]   # typed or spoken in the open panel
speak = true
```

| Profile | Opens a window | Reads answers aloud | Needs your approval | Panel reads aloud |
| :-- | :-- | :-- | :-- | :-- |
| `quiet` | no | yes | says so | yes |
| `standard` | yes | yes | opens the panel | yes |
| `silent` | no | no | marks the bar | no |

Nothing is read aloud while `[ai.voice] enabled` is off; the marks in the bar are always there. A
change counts from the next time you talk or ask.

Some things are not settings: an open microphone is always shown, an approval is always given by
hand on the card in the panel, never by voice, and the lock and Privacy Blackout end all of this. A
proposal waits five minutes; the chat says so if it has expired.

## Spoken replies

```toml
[ai.voice]
enabled = false
command = []                    # empty: the built-in voice; or e.g. ["espeak-ng", "--stdin"]
```

The built-in voice (`trellis-speak`) runs the Kokoro model on this computer, through the `cadenzia`
library.

**Choose a voice:** open "Trellis Settings" (`trellis-settings`) and click one. It is chosen, saved
and heard. If the voice's files are missing, the page has a button that downloads them (120 MB, once,
from github.com) and checks them; `trellis-voice-setup --speak` does the same in a terminal. Type a
sentence of your own in the box and press Enter to hear it; Enter again, "Stop" or Esc ends it.
"Advanced" has every value. Each change is saved at once and heard, "Undo" takes back one after the
other, and "Reset" sets a value back to how it came.

The same in a terminal, without the rest of Trellis:

```sh
trellis-speak list                       # the voices; a star marks the one that speaks
trellis-speak sample cheerleader         # hear one; part of the name is enough
trellis-speak sample radio "Good night." # with a sentence of your own
trellis-speak use cheerleader            # speak with it from now on
trellis-speak show                       # its values, what they do and their limits
trellis-speak set speed 1.1              # change one; "reset speed" or "reset" takes it back
trellis-speak save "Evening"             # keep it under a name of your own; also rename, delete
trellis-speak undo
```

A running voice follows from its next sentence on. All of this is kept in
`~/.config/trellis/voices.toml`, which can be edited too. It holds only what differs from the voices
that come with Trellis, and a file with a mistake in it changes nothing:

```toml
active = "Evening"

[voices.PeppyCheerleader]                # one that comes with Trellis, changed
speed = 1.1

[voices.Evening]                         # one of your own
based_on = "LateNightRadio"
mix = [{ voice = "am_michael", amount = 0.3 }]
```

| Value | From, to | What it does |
| :-- | :-- | :-- |
| `voice` | | Who speaks, one of the model's 54 voices, such as `af_bella` |
| `mix` | up to 3, each 0 to 1 | Other voices blended in |
| `speed` | 0.5 to 2 | 1 is natural |
| `pauses` | 0 to 3 | Length of the pauses; 1 is usual |
| `loudness` | -30 to -12 | Volume in dB; -14 is louder than -20 |
| `accent` | `own`, `american`, `british` | How words are pronounced |
| `flatness`, `metal`, `chorus` | 0 to 1 | The robot effect: no melody, a metal box, several voices. All 0 is off, and leaves the sound untouched |

**Way of talking.** Most voices also have a short note about tone, such as "Low-key and smooth, like a
late-night radio host". It is only shown until you switch on "The AI talks this way, too"; then it is
added to the AI's instructions, for Claude, Gemini and a local model, from your next message on. The
page shows the exact words, and you can write your own (300 characters, one line). The AI is told that
the note is about tone only, and that facts, numbers, warnings, errors, approvals and safety are said
plainly. An AI may not always keep to that; approval cards and permissions do not depend on it.
Workshop chats and Conjure never get the note. No command sets the note or the switch; only `undo` can bring back what you had before. In the file
they are `style` in a voice and `ai_talks_this_way` at the top.

If you have a `~/.config/cadenzia/say.conf` (arguments of cadenzia's `speak`, one per line), its voice
goes on speaking until you choose another, and is in the list as "My voice". Trellis never writes to
that file. Its `--model`, `--voices` and `--threads` count whichever voice is chosen. Pronunciations
are in `lexicon.tsv` beside it. Units after a number are spelled out by themselves: `0.4mm` as "0.4
millimeters", `0.005 in` as "5 thou".

With a `command`, that program is run for each finished reply instead. An argument that is
exactly `{text}` is replaced by the text; without one the text goes to its standard input.

### Talking to the AI

Hold `Super+Ctrl+Space`, or `Ctrl+Space` or the "Hold to talk" button in the chat panel, speak, and
let go. The first works everywhere and opens no window ([How the AI answers](#how-the-ai-answers)).
The microphone is open only while you hold; the panel and the bar show "Listening" for that
long, and without `trellis-supervisor`, which tells the bar, it is not opened. The sound is never
written to a file and never leaves the computer: `whisper-cli` turns it into text on the processor.

Only letting go sends the text. The lock, Privacy Blackout and switching to another terminal end
the recording and drop what was said. The power menu, another window taking the keyboard and the
limit of one minute end it too, and leave the text in the message box until you press Enter. If
there is text in the box already, typed or left from such an end, what you say in the panel is added
to it and Enter sends it all; what you say without the panel is a question of its own.

No spoken word approves a command the AI proposes. While one waits, what you say is put in the box
and not sent, and approving takes a click or Ctrl+Enter after you have let go of all keys.

A panel you start yourself with `trellis-shell --chat` closes the microphone on the lock and Privacy
Blackout too, but cannot be sure when they are over. Press Esc and open it again to go on. It does
not react to `Super+Ctrl+Space`.

Only the text goes to the AI. Install the engine, whisper.cpp, and a model once. The engine is the
program `whisper-cli`; if your distribution has no package for it, build it from
[its source](https://github.com/ggml-org/whisper.cpp).

```sh
sudo pacman -S whisper-cpp    # Arch Linux
trellis-voice-setup           # downloads the model (60 MB) and checks it
trellis-voice-setup --check   # optional: read five sentences aloud and compare; each recording is
                              # in a private file in memory until it was recognised
```

```toml
[ai.voice]
listen = true                   # false: no talking at all
engine_command = ["whisper-cli"]
model = "~/.local/share/trellis/whisper/ggml-base.en-q5_1.bin"
threads = 3                     # 1 to 8
language = "en"                 # or "auto", with a model that is not ".en"
words = ["Trellis", "btop", "conjure"]   # names to expect, spelled as they should appear; at most 50
review = false                  # true: look at the text, then press Enter
```

A change here counts from the next time you talk or ask something, also in an open panel. While
the file cannot be read or has a mistake, the panel neither listens nor speaks.

Another engine works if it reads a WAV file on its standard input and prints the text. If one of
its arguments contains `{model}`, `{threads}`, `{language}` or `{words}`, the command is run as
written; otherwise `whisper-cli`'s arguments are added.

A spoken "remember ..." is kept for review and not used, like a pasted one: it may be misheard, or
somebody else in the room. Type it to have it remembered. Starting to talk calls off a
share that waits for its second Ctrl+Enter, and spoken words block Ctrl+Enter like typed ones.

## Workshop

`Super+N` opens a line for a note about the window you are in.

| Key | What happens to it |
| :-- | :-- |
| `Enter` | It is kept in `TRELLIS-NOTES.md` in the project's folder, with the date. Nothing acts on it. |
| `Ctrl+Enter` | The background worker gets it as something to do. |
| `Esc` | Nothing is kept. |

The project is found by the window's process: its program, its folder and the files it has open. If
that tells nothing, the note window asks which project you mean, the one of the scene you started
first, and remembers the answer for that program. In a terminal the folder of its shell and of what runs in it counts, also
in one that survives a reload; there the answer is not remembered, since the next terminal may be about something else. "None of these" keeps the note unsorted; `trellis-workshop status` lists those, and
`trellis-workshop assign PROJECT ID` files one.

`TRELLIS-NOTES.md` is an ordinary text file, readable by you alone. In a git repository it is left out
of commits (a line in `.git/info/exclude`); take that line out if you want to share your notes.

The window hands the text to the program named here:

```toml
[workshop]
note_command = "trellis-workshop"   # one program name or path
```

The worker has a file of its own, `~/.config/trellis/workshop.toml`:

```toml
[worker]
command = "claude"
# model = "opus"
allowed_tools = ["Read", "Edit", "Write", "Glob", "Grep", "Bash"]
disallowed_tools = [
    "Bash(git push:*)",
    "Bash(git remote:*)",
    "Bash(git reset --hard:*)",
    "Bash(git rebase:*)",
    "Bash(git worktree:*)",
    "Bash(git checkout:*)",
    "Bash(git switch:*)",
    "Bash(git branch -D:*)",
    "Bash(sudo:*)",
    "Bash(rm -rf /:*)",
    "Bash(rm -rf ~:*)",
]
timeout_minutes = 45            # for one batch of notes, 1 or more
notify = true
picture_projects = []           # projects whose notes are sent with a picture of the window
read_paths = []                 # read-only folders in your home that a build needs
accept_tools = []               # tools added by a Claude Code update that you accept
```

## MCP servers

`~/.config/trellis/mcp.toml` lists MCP servers for the `trellis-mcp` command. Each runs in the
`trellis-sandbox` with only what you grant it. The AI uses only one of them, and only
in a workshop chat (`/workshop FOLDER` in the chat panel): SolidCraft, if its entry says
`workshop = "solidcraft"`. Copy it from [`mcp.example.toml`](./mcp.example.toml). Trellis sets its
arguments, sandbox and limits itself; a workshop chat works without it too, with files only.
SolidCraft does not start without a systemd user session and a process namespace. Ubuntu 24.04 blocks
such namespaces (`kernel.apparmor_restrict_unprivileged_userns`); Arch Linux allows them.
The format is described in
[`crates/trellis-mcp/src/config.rs`](../crates/trellis-mcp/src/config.rs).

## 3D printers

`~/.config/trellis/printers.toml` lists the 3D printers a workshop chat may use: those that run
Klipper with Moonraker. Copy it from [`printers.example.toml`](./printers.example.toml) and put in the
IP address of each. A printer's name there is what you and the AI call it. The file is read when a
question is asked.

| Key | Default | |
| :-- | :-- | :-- |
| `address` | | An IP address in your own network (a private range). Names are refused. |
| `port` | `7125` | Moonraker's port. |
| `api_key` | none | If Moonraker wants one. Then the file must be readable by you only (`chmod 600`). |
| `limits.nozzle_max` | `250` | Degrees Celsius, 320 at most. |
| `limits.bed_max` | `100` | Degrees Celsius, 130 at most. |
| `limits.move_max` | `10` | Millimetres for one move, on each axis; 100 at most. |
| `limits.nozzle_above_bed` | `5` | Millimetres the nozzle stays above the bed after a move. |

The limits hold for what the AI does and for the files it copies or prints, also when you say yes. Your
own prints are not affected.

A file the AI copies or prints may hold only the commands slicers write for Klipper, with ordinary
values, and the macros your printer has, 6 different ones at most, as the card shows a call of each. If
a file of yours is refused, the answer names the command.
You can still print it yourself.

## Dark or light programs

Trellis has no switch of its own; programs follow the desktop settings they know.

- **GTK programs and browsers** ask the portal, which reads
  `gsettings set org.gnome.desktop.interface color-scheme prefer-dark` (or `prefer-light`).
- **Qt programs** follow the look chosen in KDE's settings if its theme plugin (package
  `plasma-integration`) is installed: `trellis-session` then sets `QT_QPA_PLATFORMTHEME=kde`. A value
  that is already set stays, for example `qt6ct`.

## Diagnostics

Set `TRELLIS_PERF_LOG=1` in the environment of `trellis-comp --drm` to log every ten seconds how often it
woke, how many frames it drew, how many pixels it painted and how much it copied and uploaded. In a
running session, `touch $XDG_RUNTIME_DIR/trellis-perf-log` turns the same lines on, and deleting that file
turns them off.

These lines, and everything else the compositor has to say, are in the log that the login manager keeps of
the session: `~/.local/share/plasmalogin/wayland-session.log` with Plasma Login Manager,
`~/.local/share/sddm/wayland-session.log` with SDDM, the journal with GDM. A new login starts a new file.

Only the places of the screen that changed are painted. Should the picture ever be wrong, for example
leftovers of a window that is gone, set `TRELLIS_WHOLE_FRAMES=1` there to paint the whole screen in every
frame, and tell us whether that helped.

Set `TRELLIS_NIGHT_LIGHT_SHADER=1` there to have the [night light](#night-light) drawn instead of
set in the display's gamma table, to try that way on a display that has one.
