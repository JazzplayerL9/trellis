//! Rate limits for `Notify`, so a runaway or hostile program cannot flood the screen or keep
//! the shell busy: a token bucket per sender and one for everybody.

use std::collections::VecDeque;
use std::time::Duration;

/// Notifications one sender may post at once.
pub const SENDER_BURST: u32 = 20;
/// Notifications per second one sender may keep up (enough for a progress popup).
pub const SENDER_PER_SEC: u32 = 10;
/// Notifications everybody together may post at once.
pub const TOTAL_BURST: u32 = 60;
/// Notifications per second everybody together may keep up. Covers a program that opens a new
/// bus connection for each one.
pub const TOTAL_PER_SEC: u32 = 20;
/// Senders remembered; the least recently seen is forgotten first.
const MAX_SENDERS: usize = 64;

/// A token bucket counting in thousandths of a token.
#[derive(Debug, Clone, Copy)]
struct Bucket {
    millis: u64,
    burst: u64,
    per_sec: u64,
    at: Duration,
}

impl Bucket {
    fn full(burst: u32, per_sec: u32, now: Duration) -> Self {
        let burst = u64::from(burst).saturating_mul(1000);
        Self {
            millis: burst,
            burst,
            per_sec: u64::from(per_sec),
            at: now,
        }
    }

    /// Adds what accrued until `now`; whether a whole token is there.
    fn refill(&mut self, now: Duration) -> bool {
        let passed = u64::try_from(now.saturating_sub(self.at).as_millis()).unwrap_or(u64::MAX);
        self.at = self.at.max(now);
        // One token per second is one thousandth per millisecond.
        self.millis = self
            .millis
            .saturating_add(passed.saturating_mul(self.per_sec))
            .min(self.burst);
        self.millis >= 1000
    }

    const fn take(&mut self) {
        self.millis = self.millis.saturating_sub(1000);
    }
}

/// Decides whether a sender may post another notification.
#[derive(Debug)]
pub struct RateLimiter {
    total: Bucket,
    /// Least recently seen first.
    senders: VecDeque<(String, Bucket)>,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self {
            total: Bucket::full(TOTAL_BURST, TOTAL_PER_SEC, Duration::ZERO),
            senders: VecDeque::new(),
        }
    }
}

impl RateLimiter {
    /// Counts one notification from `sender` at `now`; `false` if it is over a limit.
    pub fn allow(&mut self, sender: &str, now: Duration) -> bool {
        let known = self.senders.iter().position(|(name, _)| name == sender);
        let (name, mut bucket) = known
            .and_then(|i| self.senders.remove(i))
            .unwrap_or_else(|| {
                let bucket = Bucket::full(SENDER_BURST, SENDER_PER_SEC, now);
                (sender.to_owned(), bucket)
            });
        let sender_ok = bucket.refill(now);
        let allowed = self.total.refill(now) && sender_ok;
        if allowed {
            bucket.take();
            self.total.take();
        }
        if self.senders.len() >= MAX_SENDERS {
            let _ = self.senders.pop_front();
        }
        self.senders.push_back((name, bucket));
        allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepted(limiter: &mut RateLimiter, sender: &str, now: Duration, tries: u32) -> u32 {
        (0..tries).fold(0, |n, _| n + u32::from(limiter.allow(sender, now)))
    }

    #[test]
    fn one_sender_is_limited_without_starving_others() {
        let mut l = RateLimiter::default();
        let t = Duration::from_secs(5);
        assert_eq!(accepted(&mut l, ":1.1", t, 500), SENDER_BURST);
        assert_eq!(accepted(&mut l, ":1.2", t, 1), 1);
        let later = t + Duration::from_secs(1);
        assert_eq!(accepted(&mut l, ":1.1", later, 500), SENDER_PER_SEC);
        let much_later = t + Duration::from_secs(3600);
        assert_eq!(accepted(&mut l, ":1.1", much_later, 500), SENDER_BURST);
    }

    #[test]
    fn many_senders_share_a_limit_and_memory_stays_bounded() {
        let mut l = RateLimiter::default();
        let t = Duration::from_secs(1);
        let ok = (0..1000).filter(|i| l.allow(&format!(":1.{i}"), t)).count();
        assert_eq!(u32::try_from(ok), Ok(TOTAL_BURST));
        assert_eq!(l.senders.len(), MAX_SENDERS);
    }
}
