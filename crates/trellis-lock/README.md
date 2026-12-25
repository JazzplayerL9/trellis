# trellis-lock

A screen locker for Wayland compositors with `ext-session-lock-v1`. The password and the
fingerprint work at the same time; neither waits for the other.

```sh
cargo install --git https://github.com/JazzplayerL9/trellis trellis-lock
trellis-lock
```

It needs PAM (service `trellis-lock`, else `vlock`, else `login`) and, for fingerprints, `fprintd`.
Colors and font come from `~/.config/trellis/trellis.toml` if there is one. If the locker dies, the
compositor keeps the session locked: start it again from another console.

`cargo run -p trellis-lock --example lock_card -- card.png` draws the card without locking anything.
Part of [Trellis Desktop](https://github.com/JazzplayerL9/trellis), usable without it. MIT. Not
API-stable: pin the version.
