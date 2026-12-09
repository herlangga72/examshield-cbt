//! Short-lived in-process snapshot cache for the student heartbeat.
//!
//! Heartbeats are the highest-volume authenticated request during an exam.
//! Reading Turso on every poll costs a remote round trip per student per beat.
//! This cache lets an unchanged active attempt answer from process memory while
//! preserving the deadline check.
//!
//! A periodic bulk refresh ([`crate::attempts::snapshot`]) reloads every attempt
//! this process recently served in a few `IN (...)` queries, so a thousand
//! heartbeats share one database read instead of one read each.
//!
//! Trade-off: a mutation served by another Cloud Run instance is visible here
//! only after [`ATTEMPT_CACHE_TTL`] or the next refresh. Writes on the same
//! instance invalidate the entry immediately.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::sync::RwLock;

use super::model::{Attempt, AttemptStatus};

/// Maximum age of a cached heartbeat snapshot.
///
/// Deliberately longer than [`SNAPSHOT_INTERVAL`] so a completed refresh always
/// lands before the previous one expires. Without the slack every refresh would
/// race the expiry and trigger a burst of per-request reads. If the refresher
/// stops, entries still expire and the request path falls back to a row read.
pub const ATTEMPT_CACHE_TTL: Duration = Duration::from_secs(15);

/// How long an attempt stays in the bulk refresh working set after the last
/// client request. Long enough that one refresh keeps serving a live exam,
/// short enough that finished students drop out of the map.
pub const HOT_WINDOW: Duration = Duration::from_secs(120);

/// How often the bulk refresh runs. Equal to the cache TTL, so a hot attempt
/// costs the same number of rows read as before, with vastly fewer queries.
pub const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(10);

/// Rows per bulk query. Keeps the statement well under SQLite's 999 parameter
/// limit and bounds a single response.
pub const SNAPSHOT_BATCH: usize = 500;

/// Hard cap so a pathological client cannot grow the map without bound.
const MAX_CACHED_ATTEMPTS: usize = 4_096;

/// Cap on one refresh cycle. Beyond this the oldest working-set entries wait
/// for the next cycle, and their misses fall back to a single-row read.
const MAX_HOT_ATTEMPTS: usize = 2_000;

struct CachedAttempt {
    attempt: Attempt,
    fetched_at: Instant,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<String, CachedAttempt>,
    /// Last client request per attempt. Only real requests update this, so the
    /// bulk refresh never keeps an idle attempt in the working set forever.
    seen: HashMap<String, Instant>,
}

/// Cheaply cloneable snapshot cache shared by the student and teacher attempt
/// repositories in one process.
#[derive(Clone, Default)]
pub struct AttemptCache {
    inner: Arc<RwLock<Inner>>,
}

impl AttemptCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a cached active attempt when the snapshot is fresh, belongs to
    /// the same device, and has not reached its deadline. A hit also marks the
    /// attempt as hot for the next bulk refresh.
    pub async fn heartbeat(&self, id: &str, client_id: &str, now: i64) -> Option<Attempt> {
        let mut inner = self.inner.write().await;
        let cached = inner.entries.get(id)?;
        if cached.fetched_at.elapsed() >= ATTEMPT_CACHE_TTL {
            return None;
        }
        if cached.attempt.client_id != client_id {
            return None;
        }
        if cached.attempt.status == AttemptStatus::Active && now >= cached.attempt.deadline {
            return None;
        }
        let attempt = cached.attempt.clone();
        inner.seen.insert(id.to_owned(), Instant::now());
        Some(attempt)
    }

    /// Marks an attempt as recently served without changing its snapshot.
    pub async fn touch(&self, id: &str) {
        let mut inner = self.inner.write().await;
        if inner.entries.contains_key(id) {
            inner.seen.insert(id.to_owned(), Instant::now());
        }
    }

    /// Stores a snapshot read or written by this process.
    pub async fn store(&self, attempt: &Attempt) {
        let mut inner = self.inner.write().await;
        let now = Instant::now();
        inner.entries.insert(
            attempt.id.clone(),
            CachedAttempt {
                attempt: attempt.clone(),
                fetched_at: now,
            },
        );
        inner.seen.insert(attempt.id.clone(), now);
        Self::prune(&mut inner);
    }

    /// Applies one bulk refresh, keeping any newer same-instance snapshot.
    ///
    /// `updated_at` only moves forward, so a row read before a local write
    /// cannot overwrite the write. Returns the number of entries replaced.
    pub async fn apply_snapshot(&self, attempts: &[Attempt]) -> usize {
        if attempts.is_empty() {
            return 0;
        }
        let mut inner = self.inner.write().await;
        let now = Instant::now();
        let mut applied = 0;
        for attempt in attempts {
            if let Some(existing) = inner.entries.get(&attempt.id) {
                if existing.attempt.updated_at > attempt.updated_at {
                    continue;
                }
            }
            inner.entries.insert(
                attempt.id.clone(),
                CachedAttempt {
                    attempt: attempt.clone(),
                    fetched_at: now,
                },
            );
            applied += 1;
        }
        Self::prune(&mut inner);
        applied
    }

    /// Attempts this process served within `window`, newest first.
    pub async fn hot_ids(&self, window: Duration) -> Vec<String> {
        let inner = self.inner.read().await;
        let mut hot: Vec<(Instant, &String)> = inner
            .seen
            .iter()
            .filter(|(_, seen)| seen.elapsed() < window)
            .map(|(id, seen)| (*seen, id))
            .collect();
        hot.sort_by(|left, right| right.0.cmp(&left.0));
        hot.truncate(MAX_HOT_ATTEMPTS);
        hot.into_iter().map(|(_, id)| id.clone()).collect()
    }

    /// Drops one snapshot after a write.
    pub async fn invalidate(&self, id: &str) {
        let mut inner = self.inner.write().await;
        inner.entries.remove(id);
        inner.seen.remove(id);
    }

    fn prune(inner: &mut Inner) {
        if inner.entries.len() >= MAX_CACHED_ATTEMPTS {
            inner
                .entries
                .retain(|_, entry| entry.fetched_at.elapsed() < ATTEMPT_CACHE_TTL);
            if inner.entries.len() >= MAX_CACHED_ATTEMPTS {
                inner.entries.clear();
            }
            let ids: Vec<String> = inner.entries.keys().cloned().collect();
            inner.seen.retain(|id, _| ids.contains(id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active_attempt() -> Attempt {
        Attempt {
            id: "attempt-1".to_owned(),
            exam_id: "exam-1".to_owned(),
            subject: "Matematika".to_owned(),
            student_name: "Siti".to_owned(),
            nisn: "0012345678".to_owned(),
            exam_room: "7".to_owned(),
            client_id: "device-12345".to_owned(),
            status: AttemptStatus::Active,
            started_at: 0,
            deadline: 10_000,
            created_at: 0,
            updated_at: 0,
            violations: 0,
            strikes: 0,
            unlock_count: 0,
            unlock_code: None,
            extension_count: 0,
            extended_ms: 0,
            last_extended_at: None,
            last_extension_reason: None,
            resume_after_extension: false,
            last_resume_at: None,
            last_violation_at: None,
            last_violation_reason: None,
            unlock_code_updated_at: None,
            last_unlock_at: None,
            ended_at: None,
            exit_reason: None,
            resume_count: 0,
        }
    }

    #[tokio::test]
    async fn fresh_snapshot_serves_only_the_same_device_before_the_deadline() {
        let cache = AttemptCache::new();
        let attempt = active_attempt();
        cache.store(&attempt).await;

        assert_eq!(
            cache.heartbeat("attempt-1", "device-12345", 9_999).await,
            Some(attempt.clone())
        );
        assert_eq!(
            cache.heartbeat("attempt-1", "other-device", 9_999).await,
            None
        );
        assert_eq!(
            cache.heartbeat("attempt-1", "device-12345", 10_000).await,
            None,
            "a reached deadline must fall back to the database"
        );
    }

    #[tokio::test]
    async fn invalidation_drops_the_snapshot() {
        let cache = AttemptCache::new();
        let attempt = active_attempt();
        cache.store(&attempt).await;
        cache.invalidate("attempt-1").await;
        assert_eq!(
            cache.heartbeat("attempt-1", "device-12345", 1_000).await,
            None
        );
        assert!(cache.hot_ids(HOT_WINDOW).await.is_empty());
    }

    #[tokio::test]
    async fn hot_ids_track_client_requests_not_refreshes() {
        let cache = AttemptCache::new();
        let attempt = active_attempt();
        cache.store(&attempt).await;
        assert_eq!(cache.hot_ids(HOT_WINDOW).await, vec!["attempt-1"]);

        // A refresh alone must not keep an idle attempt in the working set.
        let mut refreshed = active_attempt();
        refreshed.id = "attempt-2".to_owned();
        cache.apply_snapshot(std::slice::from_ref(&refreshed)).await;
        assert_eq!(
            cache.hot_ids(HOT_WINDOW).await,
            vec!["attempt-1"],
            "bulk refresh is not a client request"
        );

        cache.touch("attempt-2").await;
        assert_eq!(
            cache.hot_ids(Duration::ZERO).await,
            Vec::<String>::new(),
            "a zero window selects nothing"
        );
    }

    #[tokio::test]
    async fn bulk_refresh_never_overwrites_a_newer_local_write() {
        let cache = AttemptCache::new();
        let mut fresh = active_attempt();
        fresh.updated_at = 5_000;
        fresh.violations = 3;
        cache.store(&fresh).await;

        let mut stale = active_attempt();
        stale.updated_at = 4_000;
        stale.violations = 0;
        assert_eq!(cache.apply_snapshot(&[stale.clone()]).await, 0);
        assert_eq!(
            cache
                .heartbeat("attempt-1", "device-12345", 1_000)
                .await
                .expect("cached attempt")
                .violations,
            3
        );

        assert_eq!(cache.apply_snapshot(&[fresh.clone()]).await, 1);
    }

    #[test]
    fn a_snapshot_outlives_one_refresh_cycle() {
        assert!(
            ATTEMPT_CACHE_TTL > SNAPSHOT_INTERVAL,
            "a refresh must land before the entry it replaces expires"
        );
        assert!(HOT_WINDOW > SNAPSHOT_INTERVAL);
    }
}
