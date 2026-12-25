//! Telling the user that a widget's timer has ended, until it is certain that they were told.
//!
//! An alert stays set in the widget's storage until the notification program has ended well. If
//! that fails it is tried again a few times, and then the drawer says it. What is remembered here
//! is lost with the process, so the next one starts over with whatever is still set.

use std::collections::HashMap;
use std::io;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use trellis_rhai_host::storage::Alert;

/// How long after each failure it is tried again. After the last one the drawer says it.
pub const RETRY: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];

/// Longest that the notification program may take.
const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stand {
    /// The program runs.
    UnderWay,
    /// It failed; the next time is then.
    Again(Instant),
    /// It failed every time.
    Missed,
    /// It was told, whatever the storage says.
    Told,
}

#[derive(Debug)]
struct Telling {
    alert: Alert,
    failures: usize,
    stand: Stand,
}

/// How far the telling of each widget's alert is.
#[derive(Debug, Default)]
pub struct Alerts(HashMap<i64, Telling>);

impl Alerts {
    /// Of `alert` itself, not of another one that this widget had before.
    fn stand(&self, id: i64, alert: &Alert) -> Option<Stand> {
        let telling = self.0.get(&id).filter(|t| t.alert == *alert)?;
        Some(telling.stand)
    }

    /// How long until the `alert` of the widget `id` is to be told; `None` if not by itself.
    #[must_use]
    pub fn left(
        &self,
        id: i64,
        alert: &Alert,
        wall: DateTime<Utc>,
        now: Instant,
    ) -> Option<Duration> {
        match self.stand(id, alert) {
            None => {
                let left = alert.at.saturating_mul(1000) - wall.timestamp_millis();
                Some(Duration::from_millis(u64::try_from(left).unwrap_or(0)))
            }
            Some(Stand::Again(at)) => Some(at.saturating_duration_since(now)),
            Some(Stand::UnderWay | Stand::Missed | Stand::Told) => None,
        }
    }

    /// The program for `alert` has been started.
    pub fn begin(&mut self, id: i64, alert: &Alert) {
        let failures = self
            .0
            .get(&id)
            .filter(|t| t.alert == *alert)
            .map_or(0, |t| t.failures);
        let telling = Telling {
            alert: alert.clone(),
            failures,
            stand: Stand::UnderWay,
        };
        self.0.insert(id, telling);
    }

    /// The program for `alert` has ended, and the user was `told` or not.
    pub fn end(&mut self, id: i64, alert: &Alert, told: bool, now: Instant) {
        let Some(telling) = self.0.get_mut(&id).filter(|t| t.alert == *alert) else {
            return;
        };
        telling.stand = if told {
            Stand::Told
        } else {
            let again = RETRY.get(telling.failures);
            telling.failures += 1;
            again.map_or(Stand::Missed, |after| Stand::Again(now + *after))
        };
    }

    /// Whether nothing but the drawer can still tell `alert`.
    #[must_use]
    pub fn is_missed(&self, id: i64, alert: &Alert) -> bool {
        self.stand(id, alert) == Some(Stand::Missed)
    }

    /// Forgets the widgets for which `is_set` is false: they have no alert any more.
    pub fn retain(&mut self, is_set: impl Fn(i64) -> bool) {
        self.0.retain(|id, _| is_set(*id));
    }
}

/// Runs `program` with `args` on a thread of its own, and calls `ended` with whether it ended
/// well in time.
///
/// # Errors
/// There is no thread for it, and `ended` is not called.
pub fn tell(
    program: String,
    args: Vec<String>,
    ended: impl FnOnce(bool) + Send + 'static,
) -> io::Result<()> {
    let run = move || {
        let told = run(&program, &args);
        if let Err(why) = &told {
            tracing::warn!(%program, error = %why, "could not say that a timer has ended");
        }
        ended(told.is_ok());
    };
    std::thread::Builder::new()
        .name("trellis-tell".to_owned())
        .spawn(run)
        .map(drop)
}

fn run(program: &str, args: &[String]) -> io::Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let until = Instant::now() + PATIENCE;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(io::Error::other(status.to_string())),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            late_or_lost => {
                let _ = child.kill();
                let _ = child.wait();
                late_or_lost?;
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn alert(at: i64) -> Alert {
        Alert {
            at,
            text: "Tea".to_owned(),
        }
    }

    #[test]
    fn it_is_tried_again_and_then_left_to_the_drawer() {
        let (wall, now) = (DateTime::UNIX_EPOCH, Instant::now());
        let (tea, mut alerts) = (alert(60), Alerts::default());
        let minute = Duration::from_secs(60);
        assert_eq!(alerts.left(1, &tea, wall, now), Some(minute));
        let late = wall + chrono::TimeDelta::seconds(61);
        assert_eq!(alerts.left(1, &tea, late, now), Some(Duration::ZERO));
        for after in RETRY {
            alerts.begin(1, &tea);
            assert_eq!(alerts.left(1, &tea, late, now), None, "it is under way");
            alerts.end(1, &tea, false, now);
            assert_eq!(alerts.left(1, &tea, late, now), Some(after));
            assert!(!alerts.is_missed(1, &tea));
        }
        alerts.begin(1, &tea);
        alerts.end(1, &tea, false, now);
        assert!(alerts.is_missed(1, &tea));
        assert_eq!(alerts.left(1, &tea, late, now), None, "nobody wakes for it");
        // Another one starts afresh.
        assert_eq!(alerts.left(1, &alert(120), wall, now), Some(minute * 2));
        assert!(!alerts.is_missed(1, &alert(120)));
        alerts.retain(|_| false);
        assert!(!alerts.is_missed(1, &tea));
    }

    #[test]
    fn once_told_it_is_not_told_again() {
        let (wall, now) = (DateTime::UNIX_EPOCH, Instant::now());
        let (tea, mut alerts) = (alert(-1), Alerts::default());
        alerts.begin(1, &tea);
        // The end of an earlier one says nothing about this one.
        alerts.end(1, &alert(-5), true, now);
        alerts.end(1, &tea, true, now);
        assert_eq!(alerts.left(1, &tea, wall, now), None);
        assert!(!alerts.is_missed(1, &tea));
    }

    #[test]
    fn only_a_program_that_ends_well_has_told_it() -> Result<(), Box<dyn std::error::Error>> {
        for (program, told) in [
            ("true", true),
            ("false", false),
            ("/no/such/program", false),
        ] {
            let (sender, ended) = mpsc::channel();
            tell(program.to_owned(), Vec::new(), move |ok| {
                let _ = sender.send(ok);
            })?;
            let result = ended.recv_timeout(Duration::from_secs(20))?;
            assert_eq!(result, told, "{program}");
        }
        Ok(())
    }
}
