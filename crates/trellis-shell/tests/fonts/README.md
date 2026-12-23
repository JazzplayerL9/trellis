# Test fonts

`NotoSans-TestSubset.ttf` is a subset of **Noto Sans Regular** (version 2.015, from the
Noto Project, <https://github.com/notofonts/latin-greek-cyrillic>), licensed under the
**SIL Open Font License 1.1** (see [`OFL.txt`](./OFL.txt)). Noto Sans declares no Reserved
Font Name.

It exists only so the `trellis-shell` text tests do not depend on which fonts the machine
running them has installed. It is never shipped in a package or loaded at runtime.

Regenerated with fontTools (`pyftsubset`), keeping Basic Latin, Latin-1, common typographic
punctuation, all OpenType layout features (kerning) and the TrueType hinting:

```sh
pyftsubset /usr/share/fonts/noto/NotoSans-Regular.ttf \
  --unicodes="U+0020-007E,U+00A0-00FF,U+2013,U+2014,U+2018,U+2019,U+201C,U+201D,U+2022,U+2026,U+00B7" \
  --layout-features='*' --output-file=NotoSans-TestSubset.ttf
```
