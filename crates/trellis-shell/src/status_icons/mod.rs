//! The status bar's icon family: vector shapes drawn in code, one per bar state.
//!
//! The bar's right side used to spell everything out ("Volume 80%", "Full 100% ·
//! Performance", "Awake: no sleep"). With `[bar] style = "icons"` (the default) those words
//! become the icons here, beside the values that are worth reading; the full words move to
//! [`describe`] (hover tooltips).
//!
//! # Modules
//! - [`state`]: pure tables from the desktop state to an [`Icon`] (or to a bar segment);
//! - [`shapes`]: each icon's geometry on a 16-unit-high grid;
//! - [`raster`]: antialiased coverage masks at the exact device size, cached;
//! - [`describe`]: the full words for the tooltips.
//!
//! # Research (Rule #5); no shape or code was copied, see `ATTRIBUTION.md`
//! - **waybar**'s stock config puts one glyph beside each number (`{volume}% {icon}`,
//!   `{capacity}% {icon}`), picks it from a per-level list, shows the power profile and the idle
//!   inhibitor (a cup) as an icon only, and explains them in `tooltip-format`. Trellis keeps
//!   that split but not the method: waybar needs an icon font (Font Awesome, Nerd Fonts)
//!   installed, without which every icon is an empty box.
//! - **GNOME** (`adwaita-icon-theme`) draws symbolic icons on a 16 px grid in one colour and
//!   lets the shell tint them. It has separate level, `charging` and `plugged-in` battery
//!   icons, a leaf for the power saver, and shows unused volume waves dimmed instead of
//!   dropping them, so the speaker never changes width.
//! - **KDE Plasma**'s battery and volume applets do the same per-level switch, and the battery
//!   turns to the warning colour when low.
//! - **macOS**'s menu bar knocks a charging bolt out of the battery with a clear outline, and
//!   dims parts of a symbol to show a variable value. The outline idea is used for marks over
//!   the cup and the spark; the bolt itself stands beside the battery here, because over a
//!   16 px body it hid the level.
//! - **Lucide** (ISC) is the model for the line style: open shapes, one stroke width, round
//!   caps and joins. Its 24-unit grid lands between pixels at this size, so the shapes here
//!   are drawn afresh on 16 units with a 1.5-unit stroke whose straight edges fall on half
//!   units: whole device pixels at scale 2.

pub mod describe;
pub mod raster;
pub mod shapes;
pub mod state;

use trellis_proto::PowerProfile;

use crate::night_light::NightMark;

/// Height of every icon's box, in icon units.
pub const GRID: f64 = 16.0;

/// How loud the speaker icon looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VolumeLevel {
    /// Muted: a cross instead of waves.
    Muted,
    /// Not muted but at 0%: every wave dimmed.
    Silent,
    /// One wave lit.
    Low,
    /// Two waves lit.
    Medium,
    /// All three waves lit.
    High,
}

/// The mark drawn beside the battery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerMark {
    /// Running on battery: no mark.
    None,
    /// Charging: a bolt.
    Charging,
    /// On external power without charging (full, or held at a charge limit): a plug.
    Plugged,
}

/// What keeps the machine awake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AwakeIcon {
    /// Nothing does: a cold, empty cup.
    Off,
    /// `trellis-awake on`: no idle lock, sleep still allowed. An empty cup that steams.
    Idle,
    /// `trellis-awake sleep`: no sleep either. A full cup that steams.
    NoSleep,
    /// `trellis-awake screen`: the screen stays on too. A full cup under a small sun.
    ScreenOn,
    /// An app (a video player) holds an idle inhibitor. An empty cup with a window badge.
    App,
    /// `trellis-awake sleep`, but logind refused to block sleep. A cup with an exclamation mark.
    Refused,
}

/// Which kind of AI would answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiIcon {
    /// A cloud provider is ready: a filled spark with a small one beside it.
    Ready,
    /// The local model is ready: a spark inside a chip.
    Local,
    /// No provider: a hollow spark.
    Offline,
    /// Cut off by Privacy Blackout: a spark struck through.
    Off,
}

/// The state of the notification bell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BellIcon {
    /// Nothing unread: a hollow bell.
    Quiet,
    /// Unread notifications: a filled bell.
    Unread,
    /// Do not disturb: a bell struck through.
    Off,
}

/// One status bar icon in one state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    /// The default output's volume.
    Speaker(VolumeLevel),
    /// A microphone is being recorded.
    Mic,
    /// Battery charge.
    Battery {
        /// Charge in percent; more than 100 draws as 100.
        pct: u8,
        /// Bolt, plug or nothing.
        mark: PowerMark,
    },
    /// The active power profile: a leaf, or a gauge at half or full.
    Profile(PowerProfile),
    /// Stay awake.
    Awake(AwakeIcon),
    /// The night light.
    Night(NightMark),
    /// AI provider.
    Ai(AiIcon),
    /// The tools drawer: four tiles.
    Tools,
    /// Notifications.
    Bell(BellIcon),
}

#[cfg(test)]
mod tests;
