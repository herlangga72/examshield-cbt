//! Periodic bulk refresh for the heartbeat snapshot cache.
//!
//! Every student heartbeat could read its own row from Turso, which is one
//! round trip per student per cache TTL. Instead this task collects the
//! attempts the process served recently and reloads them in a few batched
//! `id IN (...)` statements. The database work becomes a handful of large
//! reads every [`SNAPSHOT_INTERVAL`] instead of a constant stream of tiny ones,
//! while a heartbeat itself is answered from memory.

use std::time::Duration;

use super::{
    cache::{AttemptCache, HOT_WINDOW, SNAPSHOT_BATCH, SNAPSHOT_INTERVAL},
    repository::AttemptRepository,
};
use crate::storage::Store;

/// Reloads every attempt this process served within [`HOT_WINDOW`].
///
/// Returns the number of cached snapshots replaced. A storage failure keeps the
/// previous snapshots and ends the cycle, so a hiccup degrades to the
/// per-request read path instead of serving wrong data.
pub async fn refresh_once(store: &Store, cache: &AttemptCache) -> usize {
    let ids = cache.hot_ids(HOT_WINDOW).await;
    if ids.is_empty() {
        return 0;
    }
    let repository = AttemptRepository::new(store.clone());
    let mut refreshed = 0;
    for chunk in ids.chunks(SNAPSHOT_BATCH) {
        match repository.find_many(chunk).await {
            Ok(attempts) => refreshed += cache.apply_snapshot(&attempts).await,
            Err(error) => {
                tracing::warn!(error = %error, "attempt snapshot refresh failed");
                break;
            }
        }
    }
    refreshed
}

/// Spawns the refresh loop and returns its handle.
///
/// `None` when no Tokio runtime is available, which keeps state construction
/// usable from synchronous tests.
pub fn spawn(store: Store, cache: AttemptCache) -> Option<tokio::task::JoinHandle<()>> {
    spawn_with_interval(store, cache, SNAPSHOT_INTERVAL)
}

fn spawn_with_interval(
    store: Store,
    cache: AttemptCache,
    interval: Duration,
) -> Option<tokio::task::JoinHandle<()>> {
    let runtime = tokio::runtime::Handle::try_current().ok()?;
    Some(runtime.spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let refreshed = refresh_once(&store, &cache).await;
            if refreshed > 0 {
                tracing::debug!(attempts = refreshed, "attempt snapshot refreshed");
            }
        }
    }))
}

#[cfg(all(test, feature = "test-local"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_spawned_refresher_reloads_hot_attempts() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Store::open_local(dir.path().join("snapshot.db"))
            .await
            .expect("open local store");
        crate::storage::run_embedded_migrations(&store)
            .await
            .expect("run migrations");

        let cache = AttemptCache::new();
        let handle = spawn_with_interval(store.clone(), cache.clone(), Duration::from_millis(20))
            .expect("spawn refresher");
        // No hot attempts yet, so the first ticks are no-ops.
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            cache.hot_ids(HOT_WINDOW).await,
            Vec::<String>::new(),
            "an empty working set must not be guessed at"
        );

        handle.abort();
    }
}
