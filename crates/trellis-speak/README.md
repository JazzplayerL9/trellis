# trellis-speak

A resident voice for Linux desktops: keeps a speech model loaded, takes sentences as JSON lines on
stdin and plays each as soon as it is made (`trellis-speak --say "Build done."` for one text). It
says quantities as an engineer does, `0.4mm` as "0.4 millimeters".

```sh
cargo run -p trellis-speak --no-default-features --example spell_out -- "Drill a 0.4mm hole."
```

With `default-features = false` only the text and sample handling remains, with no dependencies.
The voice needs `pw-cat` (PipeWire) and the model files of `cadenzia`. It never records and has no
code for the network. Part of [Trellis Desktop](https://github.com/JazzplayerL9/trellis), usable
without it. MIT. Not API-stable: pin the version.
