# trellis-tray

A system tray for a bar you write yourself. It tracks the apps that publish a tray icon
(`StatusNotifierItem`), fetches their icons and menus (`dbusmenu`), and carries out clicks. It runs
on a thread of its own, brings its own watcher when no other program has one, and never waits on an
app that hangs. Drawing is yours: you get pixels, labels and a menu tree.

```sh
cargo run -p trellis-tray --example list_tray
```

Needs the D-Bus session bus. No SVG icons. Part of
[Trellis Desktop](https://github.com/JazzplayerL9/trellis), usable without it. MIT. Not API-stable:
pin the version.
