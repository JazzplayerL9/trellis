# trellis-draw

Text, rounded shapes and icons drawn by the processor into a `wl_shm` buffer (or any byte slice).
Fonts come from fontconfig, are shaped with `harfrust` and drawn anti-aliased; if no font loads, a
built-in one is used. Icons come from PNG files, tray pixmaps and the freedesktop icon themes.

```sh
cargo run -p trellis-draw --example card -- card.png
```

One line of left-to-right text at a time, no colour emoji, no SVG. With `default-features = false`
only shapes, icons and the built-in font remain. Part of
[Trellis Desktop](https://github.com/JazzplayerL9/trellis), usable without it. MIT. Not API-stable:
pin the version.

`tests/fonts` holds a font for tests under its own license, the SIL Open Font License.
