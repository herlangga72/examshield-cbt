//! Short-lived in-process snapshot cache for the student heartbeat.
//!
//! Heartbeats are the highest-volume authenticated request during an exam.
//! Reading Turso on every eight-second poll costs a remote round trip per
//! student per beat. This cache lets an unchanged active attempt answer from
//! process memory while preserving the deadline check.
//!
//! Trade-off: a mutation served by another Cloud Run instance is visible here
//! only after [`ATTEMPT_CACHE_TTL`] or the next miss. Writes on the same
//! instance invalidate the entry immediately.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::sync::RwLock;

use super::model::{Attempt, AttemptStatus};

/// Maximum age of a cached heartbeat snapshot.
pub const ATTEMPT_CACHE_TTL: Duration = Duration::from_secs(10);
/// Hard cap so a pathological client cannot grow the map without bound.
const MAX_CACHED_ATTEMPTS: usize = 4_096;

struct CachedAttempt {
    attempt: Attempt,
    fetched_at: Instant,
}

/// Cheaply cloneable snapshot cache shared by the student and teacher attempt
/// repositories in one process.
#[derive(Clone, Default)]
pub struct AttemptCache {
    inner: Arc<RwLock<HashMap<String, CachedAttempt>>>,
}

impl AttemptCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a cached active attempt when the snapshot is fresh, belongs to
    /// the same device, and has not reached its deadline.
    pub async fn heartbeat(&self, id: &str, client_id: &str, now: i64) -> Option<Attempt> {
        let inner = self.inner.read().await;
        let cached = inner.get(id)?;
        if cached.fetched_at.elapsed() >= ATTEMPT_CACHE_TTL {
            return None;
        }
        if cached.attempt.client_id != client_id {
            return None;
        }
        if cached.attempt.status == AttemptStatus::Active && now >= cached.attempt.deadline {
            return None;
        }
        Some(cached.attempt.clone())
    }

    /// Stores a snapshot, pruning expired entries when the cap is reached.
    pub async fn store(&self, attempt: &Attempt) {
        let mut inner = self.inner.write().await;
        if inner.len() >= MAX_CACHED_ATTEMPTS && !inner.contains_key(&attempt.id) {
            inner.retain(|_, entry| entry.fetched_at.elapsed() < ATTEMPT_CACHE_TTL);
            if inner.len() >= MAX_CACHED_ATTEMPTS {
                inner.clear();
            }
        }
        inner.insert(
            attempt.id.clone(),
            CachedAttempt {
                attempt: attempt.clone(),
                fetched_at: Instant::now(),
            },
        );
    }

    /// Drops one snapshot after a write.
    pub async fn invalidate(&self, id: &str) {
        self.inner.write().await.remove(id);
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
    }
}
