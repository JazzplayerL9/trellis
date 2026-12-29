# The best of the other desktops

Started 2026-12-29. Rule #0: before building any behaviour, read how the popular desktops do it (source, not memory), choose the best,
model Trellis on it and credit it in `ATTRIBUTION.md`. Trellis is MIT: Hyprland (BSD-3) and sway (MIT) may be reused with their notice;
KWin, Plasma, Awesome, GNOME and niri are GPL: model the behaviour, copy no code.

## Where to look first (wanted, not compared yet)
| # | Behaviour | Model | Trellis today (87c6987) | Wanted |
|---|---|---|---|---|
| 1 | Many tiling layouts | Awesome `lib/awful/layout/suit` | three: tile, monocle, floating | the whole family: tile on each side, fair, spiral, dwindle, magnifier, corner, max, fullscreen; choose per workspace, with a small picture in the bar |
| 2 | Layouts others can add | Awesome (a table with `arrange`), Hyprland (layout plugins) | compiled in | a layout is a small script (Rhai, as the widgets): gets windows and room, returns rectangles; no access to anything else, a time limit, falls back to tile. The AI can write one with a preview |
| 3 | Start menu | Awesome `awful.menu`, `menubar` and menu plugins; Plasma Kickoff | launcher on a key only | a button in the bar, at any corner: programs by category, search, favourites, power; own entries |
| 4 | System settings with everything in it | KDE System Settings | one small window: voice and look | one program, pages, search, defaults and undo; `plans/settings-map.md` |
| 5 | The AI inside the settings | new | knows settings only through its tools | ask where something is: it tells you, takes you to the page and marks the control, or changes it (one card, undo) and shows it there |
| 6 | Hotkeys that are easy to set and change | KDE Shortcuts | fixed | `plans/shortcuts.md`: press the keys to record, conflicts named, own commands |
| 7 | Show Desktop | KWin Show Desktop | none; widgets can be hidden (`Super+Shift+W`) | one key that cycles: windows and widgets, widgets only, empty desktop, back; every window returns to its place; a new or chosen window ends it |
| 8 | Power management and its settings | PowerDevil | parts | `plans/safe-sleep.md`, low battery warning, separately for mains and battery |
| 9 | Night light over the whole screen | KWin Night Light, redshift | only colours and wallpaper of Trellis change | warmer picture from sunset on, slowly; strength, times, a pause button; off for pictures and films on request; same clock as the night wallpaper. Not in screenshots |
| 10 | Wallpaper editor | Plasma wallpaper page | a path in the settings file | choose from pictures with previews, day and night picture, fit, position, colour, slideshow, per screen |
| 11 | Bluetooth | Plasma Bluetooth (BlueZ) | none | pair, connect, forget, battery of devices, in the bar and the settings |
| 12 | Scaling | KWin, also for X11 programs | whole numbers only | 125 %, 150 %; X11 programs sharp where they can scale themselves, else choose per program |

"Mostly batteries included": what a normal day needs works after installing, without looking for programs. Each part can be left out.

## Order
1. Compare tiling (rows 1, 2; also least sizes, placement of new windows, moving, groups, focus) and write down who does what best.
2. Quick and felt every day: night light (9), Show Desktop (7).
3. Layouts (1), then scripts (2).
4. The settings program with its AI (4, 5), filled page by page: shortcuts (6), power (8), wallpaper (10), Bluetooth (11), scaling (12).
5. Start menu (3).
