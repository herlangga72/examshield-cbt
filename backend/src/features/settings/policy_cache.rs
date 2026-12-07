//! Short-lived process cache for the editable supervision policy.
//!
//! Every monitoring page load and attempt transition needs the strike and
//! dedupe thresholds. Reading the singleton `settings` row on each hot path
//! would add a Turso round trip to every heartbeat, so the policy is cached for
//! [`POLICY_CACHE_TTL`]. A superadmin save updates the cache immediately in the
//! serving instance; other Cloud Run instances converge within the TTL.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::sync::{Mutex, RwLock};

use super::{repository::SettingsRepository, SupervisionPolicy};
use crate::storage::Store;

/// Maximum age of a cached policy before it is reloaded from Turso.
pub const POLICY_CACHE_TTL: Duration = Duration::from_secs(15);

/// Cheaply cloneable policy cache shared by every service in one process.
#[derive(Clone)]
pub struct PolicyCache {
    inner: Arc<RwLock<CachedPolicy>>,
    refresh: Arc<Mutex<()>>,
}

struct CachedPolicy {
    policy: SupervisionPolicy,
    loaded_at: Option<Instant>,
}

impl Default for PolicyCache {
    fn default() -> Self {
        Self::new()
    }
}

impl PolicyCache {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(CachedPolicy {
                policy: SupervisionPolicy::default(),
                loaded_at: None,
            })),
            refresh: Arc::new(Mutex::new(())),
        }
    }

    /// Returns the current policy, refreshing from Turso at most once per TTL.
    ///
    /// A storage failure keeps the last known policy (or defaults) so an
    /// unrelated database outage does not silently disable enforcement.
    pub async fn get(&self, store: &Store) -> SupervisionPolicy {
        {
            let cached = self.inner.read().await;
            if cached
                .loaded_at
                .is_some_and(|loaded_at| loaded_at.elapsed() < POLICY_CACHE_TTL)
            {
                return cached.policy;
            }
        }

        // Single-flight: only one request reloads an expired cache.
        let _refresh = self.refresh.lock().await;
        {
            let cached = self.inner.read().await;
            if cached
                .loaded_at
                .is_some_and(|loaded_at| loaded_at.elapsed() < POLICY_CACHE_TTL)
            {
                return cached.policy;
            }
        }

        let fetched = SettingsRepository::new(store.clone()).get_policy().await;
        let mut cached = self.inner.write().await;
        match fetched {
            Ok(policy) => {
                cached.policy = policy;
                cached.loaded_at = Some(Instant::now());
                policy
            }
            Err(_) => {
                // Cache the fallback briefly so a failing database is not hit
                // by every request. The previous policy is retained.
                cached.loaded_at = Some(Instant::now());
                cached.policy
            }
        }
    }

    /// Applies a policy that was just committed to storage.
    pub async fn set(&self, policy: SupervisionPolicy) {
        let mut cached = self.inner.write().await;
        cached.policy = policy;
        cached.loaded_at = Some(Instant::now());
    }
}

#[cfg(all(test, feature = "test-local"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn set_publishes_immediately_and_storage_errors_keep_defaults() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Store::open_local(dir.path().join("policy-cache.db"))
            .await
            .expect("open local store");

        let cache = PolicyCache::new();
        // A store without the settings table must not fail the proctoring path.
        assert_eq!(cache.get(&store).await, SupervisionPolicy::default());

        let policy = SupervisionPolicy {
            strikes_before_lockdown: 7,
            ..SupervisionPolicy::default()
        };
        cache.set(policy).await;
        assert_eq!(cache.get(&store).await, policy);
    }
}
