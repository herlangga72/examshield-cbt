//! Task C1: shared fixed-window rate-limit storage.
//!
//! These tests exercise only an isolated local libSQL file database compiled
//! with the `test-local` feature. They never read `.env`, connect to Turso, or
//! touch a deployed service.
//!
//! The rate-limit module is not registered in `lib.rs` yet because wiring is a
//! separate review step. The `#[path]` include keeps the production module
//! source under test without changing the crate root, router, or handlers.

#![cfg(feature = "test-local")]

pub use examshield_backend::{config, storage};

#[allow(dead_code, unused_imports)]
#[path = "../src/rate_limit/mod.rs"]
mod rate_limit;

use std::path::PathBuf;
use std::time::Duration;

use examshield_backend::storage::{migrate::split_statements, SqlValue, Store};
use rate_limit::{
    RateLimitDecision, RateLimitHasher, RateLimitIdentity, RateLimitKeyError, RateLimitOutcome,
    RateLimitPolicy, RateLimitScope, SharedRateLimiter, MAX_CLEANUP_BATCH, MIN_KEY_BYTES,
};
use tempfile::TempDir;

const KEY: &[u8] = b"shared-rate-limit-test-key-0123456789abcdef";
const OTHER_KEY: &[u8] = b"another-rate-limit-key-9876543210zyxwvutsrq";
const NOW_MS: i64 = 1_700_000_123_456;

fn database_path(dir: &TempDir) -> PathBuf {
    dir.path().join("rate-limit.db")
}

async fn open_store(dir: &TempDir) -> Store {
    open_store_at(&database_path(dir)).await
}

async fn open_store_at(path: &PathBuf) -> Store {
    Store::open_local(path)
        .await
        .expect("open isolated local database")
}

async fn apply_rate_limit_schema(store: &Store) {
    let statements =
        split_statements(rate_limit::SCHEMA_SQL).expect("split rate-limit migration SQL");
    assert!(
        !statements.is_empty(),
        "the committed rate-limit migration must contain statements"
    );
    for statement in statements {
        store
            .execute(&statement, &[])
            .await
            .expect("apply rate-limit schema");
    }
}

async fn limiter(store: &Store) -> SharedRateLimiter {
    SharedRateLimiter::new(store.clone(), KEY).expect("build limiter")
}

fn window_start(now_ms: i64, window_ms: i64) -> i64 {
    now_ms.div_euclid(window_ms) * window_ms
}

fn expected_retry_after(now_ms: i64, reset_at_ms: i64) -> u64 {
    (reset_at_ms.saturating_sub(now_ms).max(1) as u64).div_ceil(1_000)
}

async fn bucket_count(store: &Store) -> i64 {
    let row = store
        .query_one("SELECT count(*) AS total FROM rate_limit_buckets", &[])
        .await
        .expect("count buckets")
        .expect("count row");
    row.integer("total").expect("integer count")
}

async fn hits_for(store: &Store, bucket_hash: &str) -> Option<i64> {
    store
        .query_one(
            "SELECT hits FROM rate_limit_buckets WHERE bucket_hash = ?1",
            &[SqlValue::Text(bucket_hash.to_owned())],
        )
        .await
        .expect("read bucket")
        .and_then(|row| row.integer("hits"))
}

fn assert_decision(outcome: &RateLimitOutcome) -> &RateLimitDecision {
    match outcome {
        RateLimitOutcome::Allowed(decision) | RateLimitOutcome::Limited(decision) => decision,
        RateLimitOutcome::Unavailable => panic!("expected a rate-limit decision, got unavailable"),
    }
}

#[test]
fn scopes_match_the_documented_policy_table() {
    let cases = [
        (RateLimitScope::LoginByAddress, 20, 600),
        (RateLimitScope::LoginByUsername, 5, 600),
        (RateLimitScope::ExamUnlock, 8, 300),
        (RateLimitScope::Heartbeat, 120, 60),
        (RateLimitScope::Resume, 60, 60),
        (RateLimitScope::Exit, 6, 300),
        (RateLimitScope::Violations, 60, 60),
        (RateLimitScope::AttemptUnlock, 6, 300),
    ];
    for (scope, limit, window_seconds) in cases {
        assert_eq!(
            scope.policy(),
            RateLimitPolicy {
                limit,
                window: Duration::from_secs(window_seconds),
            },
            "policy mismatch for {scope:?}"
        );
    }
}

#[test]
fn weak_hasher_key_is_rejected_without_echoing_it() {
    let error = RateLimitHasher::new(b"short-key").expect_err("weak key");
    assert_eq!(error, RateLimitKeyError::TooShort { min: MIN_KEY_BYTES });
    assert!(!error.to_string().contains("short-key"));
}

#[tokio::test]
async fn login_username_bucket_blocks_after_five_attempts() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    apply_rate_limit_schema(&store).await;
    let limiter = limiter(&store).await;
    let identity = RateLimitIdentity::new("203.0.113.7").with_resource("Contract-Guru");

    for attempt in 1..=5 {
        let outcome = limiter
            .check_at(RateLimitScope::LoginByUsername, identity, NOW_MS)
            .await;
        assert!(
            outcome.is_allowed(),
            "attempt {attempt} should be allowed: {outcome:?}"
        );
        let decision = assert_decision(&outcome);
        assert_eq!(decision.limit, 5);
        assert_eq!(decision.remaining, 5 - attempt);
    }

    let blocked = limiter
        .check_at(RateLimitScope::LoginByUsername, identity, NOW_MS)
        .await;
    assert!(!blocked.is_allowed(), "sixth attempt must be blocked");
    let decision = assert_decision(&blocked);
    assert_eq!(decision.remaining, 0);
    assert_eq!(decision.limit, 5);

    let reset_at = window_start(NOW_MS, 600_000) + 600_000;
    assert_eq!(decision.reset_at_ms, reset_at);
    assert_eq!(
        decision.retry_after_seconds,
        expected_retry_after(NOW_MS, reset_at)
    );
    assert!(decision.retry_after_seconds >= 1);
}

#[tokio::test]
async fn reset_clears_only_the_selected_bucket() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    apply_rate_limit_schema(&store).await;
    let limiter = limiter(&store).await;

    let alpha = RateLimitIdentity::new("198.51.100.4").with_resource("alpha");
    let beta = RateLimitIdentity::new("198.51.100.4").with_resource("beta");

    for _ in 0..5 {
        assert!(limiter
            .check_at(RateLimitScope::LoginByUsername, alpha, NOW_MS)
            .await
            .is_allowed());
    }
    assert!(!limiter
        .check_at(RateLimitScope::LoginByUsername, alpha, NOW_MS)
        .await
        .is_allowed());
    assert!(limiter
        .check_at(RateLimitScope::LoginByUsername, beta, NOW_MS)
        .await
        .is_allowed());

    assert!(
        limiter
            .reset(RateLimitScope::LoginByUsername, alpha)
            .await
            .expect("reset alpha"),
        "an existing bucket reports a reset"
    );
    assert!(
        !limiter
            .reset(RateLimitScope::LoginByUsername, alpha)
            .await
            .expect("second reset"),
        "resetting a missing bucket is idempotent"
    );

    let alpha_after = limiter
        .check_at(RateLimitScope::LoginByUsername, alpha, NOW_MS)
        .await;
    assert!(alpha_after.is_allowed(), "reset must clear the bucket");
    assert_eq!(assert_decision(&alpha_after).remaining, 4);

    let beta_after = limiter
        .check_at(RateLimitScope::LoginByUsername, beta, NOW_MS)
        .await;
    assert!(beta_after.is_allowed());
    assert_eq!(
        assert_decision(&beta_after).remaining,
        3,
        "resetting alpha must not clear beta"
    );
}

#[tokio::test]
async fn fixed_window_resets_exactly_at_its_absolute_boundary() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    apply_rate_limit_schema(&store).await;
    let limiter = limiter(&store).await;

    let t0 = window_start(NOW_MS, 600_000);
    let first_at = t0 + 12_345;
    let identity = RateLimitIdentity::new("192.0.2.44");

    for _ in 0..20 {
        assert!(limiter
            .check_at(RateLimitScope::LoginByAddress, identity, first_at)
            .await
            .is_allowed());
    }
    let blocked = limiter
        .check_at(RateLimitScope::LoginByAddress, identity, first_at)
        .await;
    assert!(!blocked.is_allowed());
    let first_decision = assert_decision(&blocked);
    assert_eq!(first_decision.reset_at_ms, t0 + 600_000);
    assert_eq!(
        first_decision.retry_after_seconds,
        expected_retry_after(first_at, t0 + 600_000)
    );

    let last_ms = t0 + 599_999;
    let last = limiter
        .check_at(RateLimitScope::LoginByAddress, identity, last_ms)
        .await;
    assert!(!last.is_allowed(), "the old window is still closed");
    assert_eq!(
        assert_decision(&last).retry_after_seconds,
        1,
        "Retry-After rounds up and never reports zero"
    );

    let new_window = limiter
        .check_at(RateLimitScope::LoginByAddress, identity, t0 + 600_000)
        .await;
    assert!(new_window.is_allowed(), "the next fixed window is open");
    let decision = assert_decision(&new_window);
    assert_eq!(decision.remaining, 19);
    assert_eq!(decision.reset_at_ms, t0 + 1_200_000);
    assert_eq!(decision.retry_after_seconds, 600);
}

#[tokio::test]
async fn cleanup_is_expiry_only_and_bounded_per_call() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    apply_rate_limit_schema(&store).await;
    let limiter = limiter(&store).await;

    let t0 = window_start(NOW_MS, 600_000);
    for index in 0..6 {
        let address = format!("203.0.113.{index}");
        assert!(limiter
            .check_at(
                RateLimitScope::LoginByAddress,
                RateLimitIdentity::new(&address),
                t0,
            )
            .await
            .is_allowed());
    }
    assert_eq!(bucket_count(&store).await, 6);

    assert_eq!(
        limiter
            .cleanup_expired(t0 + 599_999, 2)
            .await
            .expect("cleanup live window"),
        0,
        "cleanup must not remove buckets from the active window"
    );
    assert_eq!(bucket_count(&store).await, 6);

    assert_eq!(
        limiter
            .cleanup_expired(t0 + 600_000, 2)
            .await
            .expect("first bounded cleanup"),
        2
    );
    assert_eq!(bucket_count(&store).await, 4);

    assert_eq!(
        limiter
            .cleanup_expired(t0 + 600_000, 2)
            .await
            .expect("second bounded cleanup"),
        2
    );
    assert_eq!(
        limiter
            .cleanup_expired(t0 + 600_000, MAX_CLEANUP_BATCH)
            .await
            .expect("final cleanup"),
        2
    );
    assert_eq!(bucket_count(&store).await, 0);
}

#[tokio::test]
async fn database_failure_fails_closed_and_recovers() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let limiter = limiter(&store).await;
    let identity = RateLimitIdentity::new("192.0.2.10");

    let unavailable = limiter
        .check_at(RateLimitScope::LoginByAddress, identity, NOW_MS)
        .await;
    assert_eq!(unavailable, RateLimitOutcome::Unavailable);
    assert!(!unavailable.is_allowed(), "storage failure must deny");
    assert_eq!(unavailable.retry_after_seconds(), 1);

    apply_rate_limit_schema(&store).await;
    assert!(
        limiter
            .check_at(RateLimitScope::LoginByAddress, identity, NOW_MS)
            .await
            .is_allowed(),
        "the limiter recovers after the schema exists"
    );

    store
        .execute("DROP TABLE rate_limit_buckets", &[])
        .await
        .expect("simulate database failure");
    let failed = limiter
        .check_at(RateLimitScope::LoginByAddress, identity, NOW_MS)
        .await;
    assert_eq!(failed, RateLimitOutcome::Unavailable);
    assert!(!failed.is_allowed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_independent_instances_share_one_atomic_bucket() {
    let dir = TempDir::new().expect("temp dir");
    let setup = open_store(&dir).await;
    apply_rate_limit_schema(&setup).await;
    let path = database_path(&dir);

    // Independent Store instances model separate Cloud Run instances. They do
    // not share a connection or an in-process mutex.
    let mut tasks = Vec::new();
    for _ in 0..24 {
        let store = open_store_at(&path).await;
        let limiter = SharedRateLimiter::new(store, KEY).expect("build limiter");
        tasks.push(tokio::spawn(async move {
            limiter
                .check_at(
                    RateLimitScope::ExamUnlock,
                    RateLimitIdentity::new("203.0.113.200").with_resource("exam_race"),
                    NOW_MS,
                )
                .await
        }));
    }

    let mut allowed = 0usize;
    let mut limited = 0usize;
    for task in tasks {
        let outcome = task.await.expect("join limiter task");
        match outcome {
            RateLimitOutcome::Allowed(decision) => {
                assert_eq!(decision.limit, 8);
                allowed += 1;
            }
            RateLimitOutcome::Limited(decision) => {
                assert_eq!(decision.remaining, 0);
                limited += 1;
            }
            RateLimitOutcome::Unavailable => {
                panic!("a concurrent caller failed closed instead of observing the bucket")
            }
        }
    }

    assert_eq!(allowed, 8, "exactly the policy limit may pass");
    assert_eq!(limited, 16, "every other caller must be limited");

    let row = setup
        .query_one(
            "SELECT hits FROM rate_limit_buckets WHERE window_start_ms = ?1",
            &[SqlValue::Integer(window_start(NOW_MS, 300_000))],
        )
        .await
        .expect("read shared bucket")
        .expect("one shared bucket");
    assert_eq!(
        row.integer("hits"),
        Some(24),
        "no attempt may be lost across independent connections"
    );
    assert_eq!(bucket_count(&setup).await, 1);
}

#[tokio::test]
async fn stored_identity_is_a_keyed_hash_without_raw_values() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    apply_rate_limit_schema(&store).await;
    let first = limiter(&store).await;
    let second = SharedRateLimiter::new(store.clone(), OTHER_KEY).expect("second limiter");

    let address = "198.51.100.77";
    let username = "Teacher.Secret";
    first
        .check_at(
            RateLimitScope::LoginByAddress,
            RateLimitIdentity::new(address),
            NOW_MS,
        )
        .await;
    first
        .check_at(
            RateLimitScope::LoginByUsername,
            RateLimitIdentity::new(address).with_resource(username),
            NOW_MS,
        )
        .await;
    second
        .check_at(
            RateLimitScope::LoginByAddress,
            RateLimitIdentity::new(address),
            NOW_MS,
        )
        .await;

    let columns: Vec<String> = store
        .query("PRAGMA table_info(rate_limit_buckets)", &[])
        .await
        .expect("inspect columns")
        .into_iter()
        .map(|row| row.text("name").expect("column name").to_owned())
        .collect();
    assert_eq!(
        columns,
        vec![
            "bucket_hash",
            "window_start_ms",
            "window_end_ms",
            "hits",
            "updated_at_ms"
        ],
        "the table must have no raw identity column"
    );

    let rows = store
        .query("SELECT bucket_hash FROM rate_limit_buckets", &[])
        .await
        .expect("read hashes");
    assert_eq!(rows.len(), 3, "two scopes and two keys are distinct");
    let mut hashes = Vec::new();
    for row in rows {
        let hash = row.text("bucket_hash").expect("hash text").to_owned();
        assert_eq!(hash.len(), 64);
        assert!(
            hash.bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "hashes are lowercase hex"
        );
        assert!(!hash.contains(address));
        assert!(!hash.contains("198.51.100"));
        assert!(!hash.contains("teacher"));
        hashes.push(hash);
    }
    hashes.sort();
    hashes.dedup();
    assert_eq!(hashes.len(), 3, "distinct keys and scopes must not collide");
}

#[tokio::test]
async fn login_username_is_case_normalized_and_address_is_trimmed() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    apply_rate_limit_schema(&store).await;
    let limiter = limiter(&store).await;

    let upper = RateLimitIdentity::new("  203.0.113.90  ").with_resource("Teacher-Guru");
    let lower = RateLimitIdentity::new("203.0.113.90").with_resource("teacher-guru");

    assert!(limiter
        .check_at(RateLimitScope::LoginByUsername, upper, NOW_MS)
        .await
        .is_allowed());
    let second = limiter
        .check_at(RateLimitScope::LoginByUsername, lower, NOW_MS)
        .await;
    assert!(second.is_allowed());
    assert_eq!(
        assert_decision(&second).remaining,
        3,
        "normalized username and trimmed address share the same bucket"
    );
    assert_eq!(bucket_count(&store).await, 1);
}

#[tokio::test]
async fn reset_on_a_missing_schema_fails_closed() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let limiter = limiter(&store).await;
    let error = limiter
        .reset(
            RateLimitScope::LoginByAddress,
            RateLimitIdentity::new("192.0.2.55"),
        )
        .await
        .expect_err("reset without schema must fail");
    assert_eq!(
        error,
        examshield_backend::storage::StorageError::Internal,
        "storage errors stay sanitized"
    );
}

#[tokio::test]
async fn disabled_clock_values_fail_closed() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    apply_rate_limit_schema(&store).await;
    let limiter = limiter(&store).await;

    for now_ms in [-1, i64::MIN, i64::MAX] {
        let outcome = limiter
            .check_at(
                RateLimitScope::LoginByAddress,
                RateLimitIdentity::new("192.0.2.1"),
                now_ms,
            )
            .await;
        assert_eq!(
            outcome,
            RateLimitOutcome::Unavailable,
            "an invalid clock value must fail closed"
        );
    }
    assert_eq!(
        limiter
            .cleanup_expired(-1, 8)
            .await
            .expect_err("invalid clock"),
        examshield_backend::storage::StorageError::Internal
    );
    assert_eq!(hits_for(&store, "missing").await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_requests_on_one_instance_share_the_same_bucket() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    apply_rate_limit_schema(&store).await;
    let limiter = limiter(&store).await;

    let mut tasks = Vec::new();
    for _ in 0..12 {
        let limiter = limiter.clone();
        tasks.push(tokio::spawn(async move {
            limiter
                .check_at(
                    RateLimitScope::ExamUnlock,
                    RateLimitIdentity::new("203.0.113.201").with_resource("exam_same_instance"),
                    NOW_MS,
                )
                .await
        }));
    }

    let mut allowed = 0usize;
    let mut unavailable = 0usize;
    for task in tasks {
        match task.await.expect("join limiter task") {
            RateLimitOutcome::Allowed(_) => allowed += 1,
            RateLimitOutcome::Limited(_) => {}
            RateLimitOutcome::Unavailable => unavailable += 1,
        }
    }
    assert_eq!(
        unavailable, 0,
        "a shared connection must not fail closed under load"
    );
    assert_eq!(allowed, 8);
}
