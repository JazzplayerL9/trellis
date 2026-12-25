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

/// Stack of the thread that waits for one command ([`spawn_detached`]); it only waits.
const REAPER_STACK_BYTES: usize = 64 * 1024;

/// Spawns a detached control command (`wpctl`, `busctl`, `trellis-shell`) without blocking the
/// UI thread.
///
/// A small thread waits for the command to end. Without that, every finished one would stay in
/// the process table as a zombie for as long as the bar runs. Failures are logged.
pub fn spawn_detached(program: &str, args: &[&str]) {
    let spawned = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) => {
            tracing::warn!(%program, error = %err, "could not start a command");
            return;
        }
    };
    let waiter = std::thread::Builder::new()
        .name("trellis-reap".to_owned())
        .stack_size(REAPER_STACK_BYTES)
        .spawn(move || {
            let _ = child.wait();
        });
    if let Err(err) = waiter {
        tracing::warn!(%program, error = %err, "nothing waits for this command to end");
    }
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

    /// State of process `pid` (`Z`: ended, but nobody has waited for it), `None` once it is gone.
    fn process_state(pid: &str) -> Option<char> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit_once(") ")?.1.chars().next()
    }

    #[test]
    fn a_finished_command_does_not_stay_as_a_zombie() -> Result<(), Box<dyn std::error::Error>> {
        let file = std::env::temp_dir().join(format!("trellis-reap-{}", std::process::id()));
        let script = format!("echo $$ > '{}'", file.display());
        spawn_detached("sh", &["-c", &script]);
        spawn_detached("/nonexistent/trellis-test-program", &[]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut last = None;
        while std::time::Instant::now() < deadline {
            let pid = std::fs::read_to_string(&file).unwrap_or_default();
            // The line is complete once it ends.
            if let Some(pid) = pid.strip_suffix('\n') {
                last = process_state(pid);
                if last.is_none() {
                    std::fs::remove_file(&file)?;
                    return Ok(());
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = std::fs::remove_file(&file);
        Err(format!("still there, state {last:?}").into())
    }
}
