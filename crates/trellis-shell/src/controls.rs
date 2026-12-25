//! Desktop controls the bar's pills run: programs started without waiting for them, and the
//! power profile.

use std::process::{Command, Stdio};

use trellis_proto::PowerProfile;

/// Returns the next `powerprofilesctl` profile name in the cycle
/// (`balanced` -> `performance` -> `power-saver` -> `balanced`).
#[must_use]
pub const fn next_power_profile_name(current: PowerProfile) -> &'static str {
    match current {
        PowerProfile::Balanced => "performance",
        PowerProfile::Performance => "power-saver",
        PowerProfile::PowerSaver => "balanced",
    }
}

/// Spawns a detached control command (`wpctl`, `busctl`, `trellis-shell`) without blocking the
/// UI thread.
pub fn spawn_detached(program: &str, args: &[&str]) {
    let _ = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Requests a system power-profile change via `busctl` (`org.freedesktop.UPower.PowerProfiles`
/// with fallback to `net.hadess.PowerProfiles` and `powerprofilesctl`) in a detached shell.
pub fn set_power_profile_detached(profile: &'static str) {
    let cmd = format!(
        "busctl set-property org.freedesktop.UPower.PowerProfiles \
         /org/freedesktop/UPower/PowerProfiles org.freedesktop.UPower.PowerProfiles \
         ActiveProfile s {profile} 2>/dev/null \
         || busctl set-property net.hadess.PowerProfiles \
         /net/hadess/PowerProfiles net.hadess.PowerProfiles \
         ActiveProfile s {profile} 2>/dev/null \
         || powerprofilesctl set {profile} 2>/dev/null || true"
    );
    spawn_detached("sh", &["-c", &cmd]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_profile_cycle_wraps_through_all_profiles() {
        assert_eq!(
            next_power_profile_name(PowerProfile::Balanced),
            "performance"
        );
        assert_eq!(
            next_power_profile_name(PowerProfile::Performance),
            "power-saver"
        );
        assert_eq!(
            next_power_profile_name(PowerProfile::PowerSaver),
            "balanced"
        );
    }
}
