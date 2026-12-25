# trellis-notify

The part of a notification daemon that nobody sees: it serves `org.freedesktop.Notifications`,
cleans and bounds what apps send, limits floods, runs the timers, and keeps a history,
do-not-disturb and a hold while the screen is locked. What to draw is a list of cards with plain
text and decoded icons; drawing them is yours.

```sh
cargo run -p trellis-notify --example print_notifications    # in a session without a daemon
```

Needs the D-Bus session bus. No sounds, no SVG icons, no inline replies. Part of
[Trellis Desktop](https://github.com/JazzplayerL9/trellis), usable without it. MIT. Not API-stable:
pin the version.
