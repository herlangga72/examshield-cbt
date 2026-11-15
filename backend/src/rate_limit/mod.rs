//! Shared fixed-window rate-limit storage for multiple service instances.
//!
//! The legacy limiter in [`crate::auth::rate_limit`] is an in-process map. This
//! module is the Task C1 release-gate alternative: counters live in Turso so
//! every Cloud Run instance observes the same bucket. Wiring into auth and
//! student handlers is intentionally a separate change.
//!
//! # Semantics
//!
//! * Each `(scope, canonical address, optional resource)` pair maps to one
//!   HMAC-SHA256 digest. No address, username, exam id, attempt id, or PIN is
//!   stored or interpolated into SQL.
//! * Windows are absolute: `window_start = floor(now_ms / window_ms) *
//!   window_ms`. A window therefore resets at the same instant on every
//!   instance, and `Retry-After` is `ceil((reset_at - now) / 1000)` seconds,
//!   never less than one.
//! * Every attempt increments the counter, including denied attempts, matching
//!   the legacy behavior. `remaining` is zero once the limit is reached.
//! * A successful action calls [`SharedRateLimiter::reset`] with the same scope
//!   and identity, deleting the bucket. The next attempt starts a fresh count
//!   inside the current fixed window.
//! * The counter update is one `INSERT ... ON CONFLICT DO UPDATE ... RETURNING`
//!   statement. SQLite applies that statement as a single implicit transaction,
//!   so independent connections and service instances cannot lose an
//!   increment. An explicit multi-statement transaction is deliberately avoided:
//!   one libsql `Connection` cannot run overlapping explicit transactions, so a
//!   shared connection would otherwise fail closed under normal concurrent
//!   request load.
//! * Expired rows are deleted in bounded batches (`DEFAULT_CLEANUP_BATCH`)
//!   immediately after the counter update. A cleanup storage failure also
//!   returns `Unavailable`, even though the atomic counter update may already
//!   have committed.
//!   [`SharedRateLimiter::cleanup_expired`] also exposes a bounded manual sweep.
//! * Any storage failure returns [`RateLimitOutcome::Unavailable`], which is
//!   not allowed. Callers must translate it to a denial (for example 429 or
//!   503) rather than proceeding.
//!
//! # Latency and cost tradeoff
//!
//! A check costs one atomic upsert with a returning row plus one indexed
//! cleanup delete. On local SQLite it is sub-millisecond. On hosted Turso it is
//! at least two client/server statements per rate-limited request. Heartbeats
//! are the highest-volume scope (120 per minute per attempt), so wiring should
//! measure this path; a future option is to move cleanup to a sampled or
//! background sweep if measured cost is unacceptable. Correctness and
//! cross-instance enforcement were prioritized over round-trip minimization.
//!
//! # Privacy limitations
//!
//! * Digests are deterministic for a given key. Someone who obtains both the
//!   database and the key can test guessed addresses or usernames. Rotating the
//!   key makes old buckets unreachable (they expire naturally).
//! * Row counts, timestamps, and hit counts are metadata. They reveal that
//!   activity happened at a time, and can correlate buckets across windows,
//!   though not the identity behind a digest.
//! * The address must already be the trusted client address. If a caller feeds
//!   an untrusted `X-Forwarded-For`, the digest only obfuscates an attacker
//!   supplied value and the limit can be bypassed.
//! * Key bytes are held in memory without zeroization because no zeroizing
//!   dependency is added; `Debug` redacts them.
//! * Fixed windows allow a burst of up to `2 * limit` across a boundary, a
//!   standard tradeoff versus a sliding window.

mod identity;
mod policy;

use std::time::{SystemTime, UNIX_EPOCH};

use crate::storage::{SqlValue, StorageError, Store};

pub use identity::{RateLimitHasher, RateLimitIdentity, RateLimitKeyError, MIN_KEY_BYTES};
pub use policy::{
    RateLimitPolicy, RateLimitScope, ATTEMPT_UNLOCK_LIMIT, EXAM_UNLOCK_LIMIT, EXIT_LIMIT,
    HEARTBEAT_LIMIT, LOGIN_IP_LIMIT, LOGIN_USER_LIMIT, RESUME_LIMIT, VIOLATIONS_LIMIT,
};

/// Migration version that creates [`SCHEMA_SQL`].
pub const SCHEMA_VERSION: &str = "0002_rate_limits";
/// Exact reviewed migration text. The migration runner registry is wired in a
/// separate change; tests and the eventual registry share this constant.
pub const SCHEMA_SQL: &str = include_str!("../../migrations/0002_rate_limits.sql");

/// Expired rows removed per check by default.
pub const DEFAULT_CLEANUP_BATCH: usize = 64;
/// Hard upper bound for a cleanup call. Prevents an unbounded transaction.
pub const MAX_CLEANUP_BATCH: usize = 1024;
/// Retry-After advertised when storage is unavailable and the request is denied.
pub const FAIL_CLOSED_RETRY_AFTER_SECONDS: u64 = 1;

const UPSERT_BUCKET_SQL: &str = "\
INSERT INTO rate_limit_buckets \
    (bucket_hash, window_start_ms, window_end_ms, hits, updated_at_ms) \
VALUES (?1, ?2, ?3, 1, ?4) \
ON CONFLICT(bucket_hash) DO UPDATE SET \
    hits = CASE \
        WHEN rate_limit_buckets.window_start_ms = excluded.window_start_ms \
        THEN rate_limit_buckets.hits + 1 \
        ELSE 1 \
    END, \
    window_start_ms = excluded.window_start_ms, \
    window_end_ms = excluded.window_end_ms, \
    updated_at_ms = excluded.updated_at_ms \
RETURNING window_start_ms, window_end_ms, hits";

const DELETE_EXPIRED_SQL: &str = "\
DELETE FROM rate_limit_buckets \
WHERE bucket_hash IN ( \
    SELECT bucket_hash FROM rate_limit_buckets \
    WHERE window_end_ms <= ?1 \
    ORDER BY window_end_ms ASC \
    LIMIT ?2 \
)";

const DELETE_BUCKET_SQL: &str = "DELETE FROM rate_limit_buckets WHERE bucket_hash = ?1";

/// The observable result of one fixed-window check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimitDecision {
    /// Whether this attempt is within the policy limit.
    pub allowed: bool,
    /// Configured attempts per window.
    pub limit: u32,
    /// Attempts left after this one, saturating at zero.
    pub remaining: u32,
    /// Absolute Unix milliseconds at which the bucket was created.
    pub window_start_ms: i64,
    /// Absolute Unix milliseconds at which the window resets.
    pub reset_at_ms: i64,
    /// `ceil((reset_at_ms - now_ms) / 1000)`, at least one second.
    pub retry_after_seconds: u64,
}

/// A fail-closed outcome. `Unavailable` must be treated as a denial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateLimitOutcome {
    /// The attempt is within the limit.
    Allowed(RateLimitDecision),
    /// The attempt exceeded the limit.
    Limited(RateLimitDecision),
    /// Storage or clock input failed. The request must be denied.
    Unavailable,
}

impl RateLimitOutcome {
    /// True only for [`RateLimitOutcome::Allowed`].
    pub fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed(_))
    }

    /// The decision for allowed/limited outcomes, or `None` when unavailable.
    pub fn decision(self) -> Option<RateLimitDecision> {
        match self {
            Self::Allowed(decision) | Self::Limited(decision) => Some(decision),
            Self::Unavailable => None,
        }
    }

    /// `Retry-After` seconds. Unavailable returns a conservative one second so
    /// callers never emit zero or omit the header while failing closed.
    pub fn retry_after_seconds(self) -> u64 {
        match self {
            Self::Allowed(decision) | Self::Limited(decision) => decision.retry_after_seconds,
            Self::Unavailable => FAIL_CLOSED_RETRY_AFTER_SECONDS,
        }
    }
}

/// A Turso-backed fixed-window limiter.
///
/// Cheap to clone: it shares the [`Store`] connection handle and a cloned HMAC
/// key. `Store` transactions are explicit; callers should use one limiter per
/// service process and a shared key across instances.
#[derive(Clone)]
pub struct SharedRateLimiter {
    store: Store,
    hasher: RateLimitHasher,
    cleanup_batch: usize,
}

impl SharedRateLimiter {
    /// Builds a limiter. `key` should be an independent deployment secret of at
    /// least [`MIN_KEY_BYTES`]; the session secret is acceptable only with the
    /// domain separation this module already applies.
    pub fn new(store: Store, key: &[u8]) -> Result<Self, RateLimitKeyError> {
        Ok(Self {
            store,
            hasher: RateLimitHasher::new(key)?,
            cleanup_batch: DEFAULT_CLEANUP_BATCH,
        })
    }

    /// Adjusts the per-check cleanup batch. Values are clamped to
    /// `1..=MAX_CLEANUP_BATCH`.
    pub fn with_cleanup_batch(mut self, batch: usize) -> Self {
        self.cleanup_batch = batch.clamp(1, MAX_CLEANUP_BATCH);
        self
    }

    /// Checks using the process clock. Prefer [`Self::check_at`] in tests and
    /// wherever the caller already has a server-authoritative timestamp.
    pub async fn check(
        &self,
        scope: RateLimitScope,
        identity: RateLimitIdentity<'_>,
    ) -> RateLimitOutcome {
        match unix_now_ms() {
            Some(now_ms) => self.check_at(scope, identity, now_ms).await,
            None => RateLimitOutcome::Unavailable,
        }
    }

    /// Checks at an explicit Unix-millisecond instant.
    pub async fn check_at(
        &self,
        scope: RateLimitScope,
        identity: RateLimitIdentity<'_>,
        now_ms: i64,
    ) -> RateLimitOutcome {
        let policy = scope.policy();
        let window_ms = policy.window_ms();
        let Some((window_start_ms, window_end_ms)) = window_bounds(now_ms, window_ms) else {
            return RateLimitOutcome::Unavailable;
        };

        let bucket_hash = self.hasher.bucket_hash(scope, identity);
        let cleanup_batch = self.cleanup_batch as i64;

        // One statement is one implicit SQLite transaction. `RETURNING`
        // reports the post-update count, so no read-then-write gap exists even
        // when independent connections race.
        let row = match self
            .store
            .query_one(
                UPSERT_BUCKET_SQL,
                &[
                    SqlValue::Text(bucket_hash),
                    SqlValue::Integer(window_start_ms),
                    SqlValue::Integer(window_end_ms),
                    SqlValue::Integer(now_ms),
                ],
            )
            .await
        {
            Ok(Some(row)) => row,
            Ok(None) => {
                tracing::warn!(
                    scope = scope.as_str(),
                    "shared rate limiter upsert returned no row; denying request"
                );
                return RateLimitOutcome::Unavailable;
            }
            Err(error) => {
                // Sanitized StorageError only. Never log identity, digest, or
                // database text.
                tracing::warn!(
                    ?error,
                    scope = scope.as_str(),
                    "shared rate limiter storage failure; denying request"
                );
                return RateLimitOutcome::Unavailable;
            }
        };

        if row.integer("window_start_ms") != Some(window_start_ms)
            || row.integer("window_end_ms") != Some(window_end_ms)
        {
            tracing::warn!(
                scope = scope.as_str(),
                "shared rate limiter returned an inconsistent window; denying request"
            );
            return RateLimitOutcome::Unavailable;
        }
        let hits = match row.integer("hits") {
            Some(hits) => hits,
            None => return RateLimitOutcome::Unavailable,
        };

        // Fail closed on any storage failure, including cleanup. The counter
        // update may already have committed, but denying is the safe choice.
        if let Err(error) = self
            .store
            .execute(
                DELETE_EXPIRED_SQL,
                &[SqlValue::Integer(now_ms), SqlValue::Integer(cleanup_batch)],
            )
            .await
        {
            tracing::warn!(
                ?error,
                scope = scope.as_str(),
                "shared rate limiter cleanup failure; denying request"
            );
            return RateLimitOutcome::Unavailable;
        }

        let observed = u32::try_from(hits).unwrap_or(u32::MAX);
        let remaining = policy.limit.saturating_sub(observed);
        let allowed = hits <= i64::from(policy.limit);
        let decision = RateLimitDecision {
            allowed,
            limit: policy.limit,
            remaining,
            window_start_ms,
            reset_at_ms: window_end_ms,
            retry_after_seconds: retry_after_seconds(now_ms, window_end_ms),
        };

        if allowed {
            RateLimitOutcome::Allowed(decision)
        } else {
            RateLimitOutcome::Limited(decision)
        }
    }

    /// Clears the bucket for a successful login or PIN check.
    ///
    /// Returns `true` when a row existed. Calling this on a missing bucket is
    /// an idempotent success. Storage errors are returned sanitized and should
    /// be treated as a failed reset, not as permission to continue.
    pub async fn reset(
        &self,
        scope: RateLimitScope,
        identity: RateLimitIdentity<'_>,
    ) -> Result<bool, StorageError> {
        let bucket_hash = self.hasher.bucket_hash(scope, identity);
        let removed = self
            .store
            .execute(DELETE_BUCKET_SQL, &[SqlValue::Text(bucket_hash)])
            .await?;
        Ok(removed > 0)
    }

    /// Deletes at most `limit` expired buckets, oldest window first.
    ///
    /// `limit` is clamped to `1..=MAX_CLEANUP_BATCH`. Returns the number of
    /// rows removed. An invalid clock fails closed with a sanitized error.
    pub async fn cleanup_expired(&self, now_ms: i64, limit: usize) -> Result<usize, StorageError> {
        if now_ms < 0 {
            return Err(StorageError::Internal);
        }
        let batch = limit.clamp(1, MAX_CLEANUP_BATCH) as i64;
        let removed = self
            .store
            .execute(
                DELETE_EXPIRED_SQL,
                &[SqlValue::Integer(now_ms), SqlValue::Integer(batch)],
            )
            .await?;
        Ok(usize::try_from(removed).unwrap_or(usize::MAX))
    }
}

/// Absolute fixed-window bounds, or `None` when inputs cannot be represented.
fn window_bounds(now_ms: i64, window_ms: i64) -> Option<(i64, i64)> {
    if now_ms < 0 || window_ms <= 0 {
        return None;
    }
    let start = now_ms.div_euclid(window_ms).checked_mul(window_ms)?;
    let end = start.checked_add(window_ms)?;
    Some((start, end))
}

fn retry_after_seconds(now_ms: i64, reset_at_ms: i64) -> u64 {
    let remaining_ms = reset_at_ms.saturating_sub(now_ms).max(1);
    (remaining_ms as u64).div_ceil(1_000).max(1)
}

fn unix_now_ms() -> Option<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_align_to_epoch_boundaries() {
        assert_eq!(window_bounds(0, 60_000), Some((0, 60_000)));
        assert_eq!(window_bounds(59_999, 60_000), Some((0, 60_000)));
        assert_eq!(window_bounds(60_000, 60_000), Some((60_000, 120_000)));
        assert_eq!(
            window_bounds(1_700_000_123_456, 600_000),
            Some((1_699_999_800_000, 1_700_000_400_000))
        );
    }

    #[test]
    fn invalid_windows_fail_closed() {
        assert_eq!(window_bounds(-1, 60_000), None);
        assert_eq!(window_bounds(10, 0), None);
        assert_eq!(window_bounds(10, -60_000), None);
        assert_eq!(window_bounds(i64::MAX, 300_000), None);
    }

    #[test]
    fn retry_after_rounds_up_and_never_returns_zero() {
        assert_eq!(retry_after_seconds(0, 1), 1);
        assert_eq!(retry_after_seconds(0, 1_000), 1);
        assert_eq!(retry_after_seconds(0, 1_001), 2);
        assert_eq!(retry_after_seconds(999, 1_000), 1);
        assert_eq!(retry_after_seconds(1_000, 1_000), 1);
        assert_eq!(retry_after_seconds(0, 600_000), 600);
    }

    #[test]
    fn unavailable_outcome_denies_with_a_retry_after() {
        let outcome = RateLimitOutcome::Unavailable;
        assert!(!outcome.is_allowed());
        assert_eq!(outcome.decision(), None);
        assert_eq!(
            outcome.retry_after_seconds(),
            FAIL_CLOSED_RETRY_AFTER_SECONDS
        );
    }
}
