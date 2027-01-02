# Plan: moving pictures in the README

What of this is still open: [PUNCHLIST.md](../PUNCHLIST.md).

State: ten clips made (2026-12-31): scenes, layouts, tiles, sizes, switch, show desktop, shortcuts, clipboard, night light, power menu
with Privacy Blackout. `./scripts/record-demo.sh [NAME]` in the code records them, `storyboard.rs` says what happens, the branch
`media` has the files (animated WebP). A new one is a function in the storyboard and its name in the script. To do: 6 and 7 (an AI
stand-in that says so), the lock screen of 10, 11; look at them in the phone app.

## How
- **Recorded by a script, never by hand and never on a real desktop**: a headless Trellis with made-up windows, files and names plays
  a short list of steps (keys, pointer) and every frame is written out. So nothing private can get in, and all clips can be made
  again after the looks change: `scripts/record-demos.sh [NAME]`. The headless tests drive keys and read frames already.
- The keys pressed are shown in a corner, since most behaviours are keys.
- 3 to 8 seconds each, looping, about 960 pixels wide, 15 to 20 frames a second, below about 3 MB. GitHub shows GIF and animated WebP in
  a README; WebP is far smaller, so try it first and check it in browsers and in the phone app.
- Three or four at the top, the rest folded by topic (`<details>`), so that the page stays quick. The files live in a branch or
  release of their own, not in the history of the code.
- Each has a text for people who cannot see it. A list says which commit each was made with; made again for every release.

## Clips
1. Layouts: cycling with four windows, and choosing from the bar's list
2. Tiles by keyboard and mouse: focus, swap, drag, divider
3. Super+Tab, tapped and held
4. Show desktop, tapped and held
5. List of shortcuts, with a search
6. Widgets: ask for one, it appears; move it, put it in the drawer
7. AI panel: a question about the desktop, a card that asks for permission
8. Night light from neutral to warm (drawn, since a screenshot stays neutral)
9. Clipboard list
10. Privacy Blackout, lock screen, power menu
11. Reload without losing terminals
12. Scenes, when they exist: the best one of all

The AI clips need a scripted answer in place of a real one, and must say so.
