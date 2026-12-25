//! # `trellis-lock`: a screen locker for `ext-session-lock-v1`
//!
//! Covers every output, takes the password and listens for a fingerprint at the same time, and
//! unlocks with whichever comes first. The program `trellis-lock` is the whole of it for most
//! uses; `trellis-shell --lock` and `trellis-safe-shell --lock` run the same code.
//!
//! ## What it owns
//! - [`lock_screen`]: the Wayland client, the lock card and the password buffer.
//! - [`pam`]: checking the password with PAM, and watching `fprintd-verify`.
//! - [`theme`] and [`wayland_connect`]: the colors of `trellis.toml`, and finding the
//!   compositor. `trellis-shell` uses these two as well.
//!
//! ## What it does not own
//! When to lock (`swayidle` or a key binding can start the program), other ways to log in, and
//! what is behind the lock. **The compositor keeps the session locked, not this program:** if the
//! locker is killed or crashes, the protocol says the session stays locked, and a new locker has
//! to be started. How well that holds is up to the compositor.
//!
//! ## What it needs
//! - a compositor with `ext-session-lock-v1`. Only Trellis's own is tested;
//! - at build time `libpam` and `libxkbcommon`;
//! - a PAM service, looked for as [`pam`] describes. A service that asks for the fingerprint
//!   itself delays the password (`systemd/trellis-lock.pam` in the repository does not);
//! - for fingerprints, `fprintd-verify`. Without it only the password works.
//!
//! It reads `~/.config/trellis/trellis.toml` for colors, font and finger, and uses defaults
//! without one. The rest of Trellis does not have to run. The password is overwritten in memory
//! after each check and when the locker ends; it is not kept from being swapped out.
//!
//! The crate is not API-stable: pin the version.

pub mod lock_screen;
pub mod pam;
pub mod theme;
pub mod wayland_connect;

pub use lock_screen::{
    AuthVisualState, LockScreenError, SessionLockOptions, run_default_screen_locker,
    run_session_locker,
};
pub use theme::{LiveTheme, ResolvedTheme};
