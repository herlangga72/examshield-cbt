//! Per-instance fixed-window rate limiter.
//!
//! This is the legacy-compatible baseline used by `/api/login` (20 attempts per
//! IP and 5 per IP+username in 10 minutes). Cloud Run can run multiple
//! instances, so this is **not** a production-grade shared limiter. Task C1's
//! release gate requires either a shared limiter across instances or a
//! documented, independently reviewed protective alternative before promotion.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Login attempts allowed per client address in [`LOGIN_WINDOW`].
pub const LOGIN_IP_LIMIT: u32 = 20;
/// Login attempts allowed per address and normalized username in [`LOGIN_WINDOW`].
pub const LOGIN_USER_LIMIT: u32 = 5;
/// Documented login rate-limit window.
pub const LOGIN_WINDOW: Duration = Duration::from_secs(10 * 60);

const DEFAULT_MAX_BUCKETS: usize = 5_000;

/// Outcome of one rate-limit attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimitDecision {
    pub allowed: bool,
    pub remaining: u32,
    /// At least one second, matching the documented `Retry-After` header.
    pub retry_after_seconds: u64,
}

#[derive(Clone, Copy, Debug)]
struct Bucket {
    count: u32,
    reset_at: Instant,
}

/// In-memory fixed-window counters, safe for concurrent handler use.
#[derive(Debug)]
pub struct RateLimiter {
    buckets: Mutex<HashMap<String, Bucket>>,
    max_buckets: usize,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl RateLimiter {
    pub fn new() -> Self {
        Self::with_max_buckets(DEFAULT_MAX_BUCKETS)
    }

    pub fn with_max_buckets(max_buckets: usize) -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
            max_buckets: max_buckets.max(1),
        }
    }

    /// Consumes one attempt from `key`.
    pub fn consume(&self, key: &str, limit: u32, window: Duration) -> RateLimitDecision {
        let now = Instant::now();
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if buckets.len() > self.max_buckets {
            buckets.retain(|_, bucket| bucket.reset_at > now);
            if buckets.len() > self.max_buckets {
                let excess = buckets.len() - self.max_buckets;
                for stale in buckets.keys().take(excess).cloned().collect::<Vec<_>>() {
                    buckets.remove(&stale);
                }
            }
        }

        let bucket = buckets.entry(key.to_owned()).or_insert(Bucket {
            count: 0,
            reset_at: now + window,
        });

        if bucket.reset_at <= now {
            bucket.count = 0;
            bucket.reset_at = now + window;
        }
        bucket.count = bucket.count.saturating_add(1);

        let allowed = bucket.count <= limit;
        let remaining = limit.saturating_sub(bucket.count);
        let retry_after_ms = bucket.reset_at.saturating_duration_since(now).as_millis();
        let retry_after_seconds = retry_after_ms.div_ceil(1_000).max(1) as u64;

        RateLimitDecision {
            allowed,
            remaining,
            retry_after_seconds,
        }
    }

    /// Clears one bucket, e.g. after a successful login.
    pub fn reset(&self, key: &str) {
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        buckets.remove(key);
    }

    /// Clears every bucket. Intended for tests and shutdown, not requests.
    pub fn clear(&self) {
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        buckets.clear();
    }
}

/// Builds a bucket key from a client address and scope.
pub fn rate_key(address: &str, scope: &str) -> String {
    format!(
        "{scope}:{}",
        if address.is_empty() {
            "unknown"
        } else {
            address
        }
    )
}

/// Login bucket for a client address: `login:<address>`.
pub fn login_ip_key(address: &str) -> String {
    rate_key(address, "login")
}

/// Login bucket for an address and username: `login-user:<username>:<address>`.
pub fn login_user_key(address: &str, username: &str) -> String {
    rate_key(address, &format!("login-user:{}", username.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_follow_the_legacy_shapes() {
        assert_eq!(login_ip_key("10.0.0.1"), "login:10.0.0.1");
        assert_eq!(
            login_user_key("10.0.0.1", "Contract-Guru"),
            "login-user:contract-guru:10.0.0.1"
        );
        assert_eq!(login_user_key("", "guru"), "login-user:guru:unknown");
    }

    #[test]
    fn zero_limit_blocks_every_attempt() {
        let limiter = RateLimiter::new();
        let decision = limiter.consume("k", 0, Duration::from_secs(10));
        assert!(!decision.allowed);
        assert_eq!(decision.remaining, 0);
    }

    #[test]
    fn bucket_map_is_bounded() {
        let limiter = RateLimiter::with_max_buckets(2);
        limiter.consume("a", 1, Duration::from_millis(1));
        limiter.consume("b", 1, Duration::from_millis(1));
        limiter.consume("c", 1, Duration::from_millis(1));
        assert!(limiter.buckets.lock().expect("lock").len() <= 3);
    }
}
