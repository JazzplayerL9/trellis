//! Session autostart: XDG autostart, `[[autostart]]` entries and the polkit agent, started
//! once per login and kept alive across `trellis-reload`.
//!
//! # What runs, and who owns it
//! `trellis-comp --session` (the wrapper in `session_wrapper`) owns autostart because it is
//! the only Trellis process that lives for the whole login: `trellis-reload` restarts the
//! `--drm` compositor, `trellis-supervisor` and `trellis-shell`, but never the wrapper. Once
//! the first compositor reports ready (see `session_wrapper`'s ready marker), the wrapper
//! starts, in this order:
//! 1. the **polkit authentication agent** (`[session] polkit_agent`, falling back to the known
//!    agents in [`trellis_proto::session_config::POLKIT_AGENT_FALLBACKS`]; never subject to
//!    `OnlyShowIn`, because the only agent most machines have is KDE's, marked
//!    `OnlyShowIn=KDE`),
//! 2. **XDG autostart** entries ([`desktop`]), unless `[session] xdg_autostart = false`,
//! 3. `[[autostart]]` entries from `trellis.toml`.
//!
//! Each app runs in its own transient `systemd --user` scope ([`mod@unit`]), started through
//! `systemd-run --user --scope --slice=app.slice --collect` with the session environment,
//! with its output sent to the journal (`journalctl --user -u 'app-trellis-*'`).
//!
//! # Reload rule ([`manager`])
//! - At login every planned app is started once.
//! - An app that exits while the compositor is running (the user quit it, or it crashed) is
//!   **not** restarted, ever. An app whose first process forked and exited is followed by its
//!   scope. The exception is the polkit agent, without which nothing can ask for a password:
//!   it is always restarted, after a pause that grows from 1 to 60 seconds while it keeps
//!   crashing ([`manager::agent_backoff`]).
//! - On `trellis-reload`, apps still alive (Qt6 apps reconnect to the kept socket) are left
//!   alone. Apps that were running when the old compositor exited but are gone once the new
//!   one is ready (they lost their Wayland connection) are started again, once.
//! - An app whose process keeps dying within a minute of being started is given up on after
//!   [`manager::CRASH_LOOP_LIMIT`] such exits in a row, with a warning in the session log.
//! - When the session ends (logout, compositor crash, `SIGTERM`), and only then, the scopes
//!   Trellis started are stopped ([`manager::AutostartManager::on_session_end`]). A scope that
//!   hosts the `shpool` daemon is left alone, so `[session] keep_terminals_on_logout` holds.
//! - X11-only apps need `DISPLAY`. While the compositor reports that `XWayland` is still
//!   starting, the wrapper holds autostart back for up to
//!   `session_wrapper::X11_GRACE`.
//! - Windows of autostarted apps, terminals included, are left out of the compositor's reload checkpoint
//!   ([`unit::cgroup_is_trellis_app_scope`]), so they are never started twice.
//!
//! # Research (Rule #5)
//! - **Desktop Application Autostart Specification** (freedesktop.org, draft 0.5,
//!   <https://specifications.freedesktop.org/autostart-spec/latest/>): autostart directories
//!   are `$XDG_CONFIG_HOME/autostart` then each `$XDG_CONFIG_DIRS/autostart`; for the same
//!   file name "only the file under the most important directory should be used", so a user
//!   file overrides (and with `Hidden=true` disables) a system one; `OnlyShowIn`/`NotShowIn`
//!   are matched against the desktop; a non-empty `TryExec` that is not installed means the
//!   entry "MUST NOT be autostarted". `X-GNOME-Autostart-enabled=false` is a GNOME extension
//!   (not in the spec) that GNOME, KDE and `systemd-xdg-autostart-generator` all honor.
//! - **Desktop Entry Specification** (recognized keys, Exec key): `$XDG_CURRENT_DESKTOP` is a
//!   colon-separated list checked in order against `OnlyShowIn`/`NotShowIn`; the login
//!   manager sets it from the session file's `DesktopNames`. `Exec=` is expanded by the shared
//!   [`trellis_proto::desktop_exec`] expander (no shell).
//! - **systemd "Desktop Environment Integration"** (<https://systemd.io/DESKTOP_ENVIRONMENTS/>):
//!   apps go in `app.slice` as `app-<AppID>-<RANDOM>.scope` (`RANDOM` mandatory for scopes), the
//!   `AppID` being the desktop-file id with `-` escaped as in `systemd.unit(5)`. The
//!   `app-<launcher>-<AppID>-<RANDOM>.scope` form is documented as kept for compatibility and
//!   accepted by parsers; Trellis uses it (`app-trellis-…`) on purpose so its own apps can be
//!   listed and logged with one glob. The page prefers services, but a scope keeps the app a
//!   child of the session (it inherits the session environment directly, and the wrapper can
//!   reap it), which is what GNOME Shell and KDE's KIO launcher do for launched apps too.
//! - **`systemd-xdg-autostart-generator`** (systemd): turns autostart files into
//!   `xdg-desktop-autostart.target` services. Considered and not used: those services only
//!   know about the login, not about a compositor reload, and their `OnlyShowIn` check cannot
//!   be overridden for the polkit agent.
//! - **GNOME Session / KDE `ksmserver`**: both start the polkit agent as a session component
//!   rather than an ordinary autostart app; Plasma 6 runs `polkit-kde-authentication-agent-1`
//!   as a `systemd --user` service outside the login session's scope (polkit then falls back
//!   to the user's display session). Trellis does the same from a scope; that this
//!   registers on Trellis still needs checking on hardware.
//! - **Desktop identity**: niri sets `XDG_CURRENT_DESKTOP=niri` itself and imports it with
//!   `WAYLAND_DISPLAY`/`DISPLAY`/`XDG_SESSION_TYPE` into `systemctl --user` and
//!   `dbus-update-activation-environment`; Hyprland sets `XDG_CURRENT_DESKTOP=Hyprland` only
//!   when unset and pushes the same set; sway sets none and leaves it to the user's config.
//!   `trellis-session` sets `Trellis` (and `XDG_SESSION_DESKTOP`, `DESKTOP_SESSION`) and
//!   imports them; [`manager::session_env`] fills them in Hyprland-style when missing.
//! - **niri / Hyprland / sway**: niri's `niri-session` imports the environment and niri runs
//!   `spawn-at-startup` once (no restart on reload; niri has no in-place reload); Hyprland's
//!   `exec-once` likewise runs only at first start; sway's `exec` runs once and
//!   `exec_always` on every config reload (no crash-loop guard). Restarting only what a
//!   compositor restart killed is Trellis's own rule, because its reload replaces the
//!   compositor process.
//!
//! All Trellis code here is an independent MIT implementation from the documents above.

pub mod desktop;
pub mod live;
pub mod manager;
pub mod unit;

pub use desktop::{
    AppSource, AutostartPlan, PlanInputs, PlannedApp, SkipReason, SkippedEntry,
    autostart_dirs_from, format_plan, plan_autostart,
};
pub use manager::{
    AppRunner, AutostartManager, EntryStatus, ReloadDecision, SystemdScopeRunner, reload_decision,
    session_env,
};
pub use unit::{cgroup_is_trellis_app_scope, escape_unit_component, scope_unit_name};

/// The desktop name Trellis puts in `XDG_CURRENT_DESKTOP` / `XDG_SESSION_DESKTOP`.
pub const DESKTOP_NAME: &str = "Trellis";

/// The value of `DESKTOP_SESSION` (the session file's base name, by convention).
pub const DESKTOP_SESSION: &str = "trellis";
