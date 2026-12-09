//! Task D2/D3 attempt repository contract tests.
//!
//! Every test uses an isolated local libSQL file database. Nothing reads
//! `.env`, connects to Turso, or touches a deployed service.
//!
//! The production modules are imported from the public `examshield_backend`
//! crate, so these tests run against exactly the code the service ships.
//!
//! Coverage:
//! - two independent connections racing starts: exactly one live attempt;
//! - device ownership and committed legacy side effects on rejection;
//! - heartbeat exactly at the deadline, repeated expiry without duplicate logs;
//! - heartbeat racing an extension without losing extended time;
//! - guarded conditional updates and stale snapshot rejection;
//! - audit co-commit and rollback when the log insert fails;
//! - expired same-exam restart committing expiry before returning 409.

#![cfg(feature = "test-local")]
#![allow(dead_code, unused_imports)]

use examshield_backend::{
    attempts::{cache::AttemptCache, lifecycle, model, repository, snapshot::refresh_once},
    storage,
};

use std::path::{Path, PathBuf};

use lifecycle::{AttemptEvent, AttemptEventKind, StartRequest, TIME_UP_REASON};
use model::{Attempt, AttemptStatus, ExamSnapshot};
use repository::{AttemptRepository, AttemptRepositoryError, NewStartInput};
use storage::{run_embedded_migrations, SqlValue, Store};
use tempfile::TempDir;

const BASE: i64 = 1_760_000_000_000;
const CLIENT: &str = "device-12345";
const OTHER_CLIENT: &str = "device-67890";
const EXAM: &str = "exam-1";
const CODE: &str = "123456";
const RACE_ITERATIONS: usize = 100;

fn exam() -> ExamSnapshot {
    ExamSnapshot {
        id: EXAM.to_owned(),
        subject: "Matematika".to_owned(),
        duration_minutes: 1,
    }
}

fn database_path(dir: &TempDir, name: &str) -> PathBuf {
    dir.path().join(name)
}

async fn migrated_store(path: &Path) -> Store {
    let store = Store::open_local(path)
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");
    store
}

/// Opens a second connection to the same file, after migrations ran on the
/// first connection.
async fn second_store(path: &Path) -> Store {
    Store::open_local(path)
        .await
        .expect("open second independent connection")
}

async fn start(
    repository: &AttemptRepository,
    nisn: &str,
    client_id: &str,
    new_id: &str,
    now: i64,
) -> Result<lifecycle::StartResult, AttemptRepositoryError> {
    let exam = exam();
    repository
        .start(StartRequest {
            exam: &exam,
            student_name: "Siti Aminah",
            nisn,
            exam_room: "1",
            client_id,
            now,
            new_id,
            unlock_code: CODE,
        })
        .await
}

async fn log_count(repository: &AttemptRepository, attempt_id: &str) -> i64 {
    repository
        .store()
        .query_one(
            "SELECT count(*) AS total FROM logs WHERE attempt_id = ?1",
            &[SqlValue::Text(attempt_id.to_owned())],
        )
        .await
        .expect("count logs")
        .expect("count row")
        .integer("total")
        .expect("integer count")
}

async fn logs_of_kind(
    repository: &AttemptRepository,
    attempt_id: &str,
    kind: &str,
) -> Vec<storage::Row> {
    repository
        .store()
        .query(
            "SELECT * FROM logs WHERE attempt_id = ?1 AND kind = ?2 ORDER BY rowid",
            &[
                SqlValue::Text(attempt_id.to_owned()),
                SqlValue::Text(kind.to_owned()),
            ],
        )
        .await
        .expect("read logs")
}

async fn live_count(repository: &AttemptRepository, nisn: &str) -> i64 {
    repository
        .store()
        .query_one(
            "SELECT count(*) AS total FROM attempts WHERE nisn = ?1 AND status = 'active'",
            &[SqlValue::Text(nisn.to_owned())],
        )
        .await
        .expect("count live attempts")
        .expect("count row")
        .integer("total")
        .expect("integer count")
}

async fn total_attempts(repository: &AttemptRepository, nisn: &str) -> i64 {
    repository
        .store()
        .query_one(
            "SELECT count(*) AS total FROM attempts WHERE nisn = ?1",
            &[SqlValue::Text(nisn.to_owned())],
        )
        .await
        .expect("count attempts")
        .expect("count row")
        .integer("total")
        .expect("integer count")
}

fn domain_error(error: AttemptRepositoryError) -> lifecycle::AttemptError {
    error
        .into_domain()
        .expect("expected a domain error, not a storage failure")
}

async fn seed_exam_and_global_url(store: &Store, pin: &str) {
    store
        .execute(
            "INSERT INTO exams \
                 (id, subject, date, start_time, end_time, duration, pin, url, uses_global_url) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0)",
            &[
                SqlValue::Text(EXAM.to_owned()),
                SqlValue::Text("Matematika".to_owned()),
                SqlValue::Text("2026-11-16".to_owned()),
                SqlValue::Text("08:00".to_owned()),
                SqlValue::Text("10:00".to_owned()),
                SqlValue::Integer(1),
                SqlValue::Text(pin.to_owned()),
                SqlValue::Text("https://example.test/form".to_owned()),
            ],
        )
        .await
        .expect("seed exam");
    store
        .execute(
            "INSERT INTO settings (id, google_form_url) VALUES ('portal', ?1)",
            &[SqlValue::Text(
                "https://example.test/global-form".to_owned(),
            )],
        )
        .await
        .expect("seed global form url");
}

fn new_start<'a>(nisn: &'a str, pin: &'a str, new_id: &'a str, now: i64) -> NewStartInput<'a> {
    NewStartInput {
        exam_id: EXAM,
        pin,
        student_name: "Siti Aminah",
        nisn,
        exam_room: "1",
        client_id: CLIENT,
        now,
        new_id,
        unlock_code: CODE,
    }
}

// ---------------------------------------------------------------------------
// Start and resume
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bulk_refresh_reloads_hot_attempts_and_keeps_newer_local_rows() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = database_path(&dir, "bulk-refresh.db");
    let store = migrated_store(&path).await;
    let repository = AttemptRepository::new(store.clone());

    let first = start(&repository, "0000000001", CLIENT, "attempt-a", BASE)
        .await
        .expect("first start");
    let second = start(&repository, "0000000002", OTHER_CLIENT, "attempt-b", BASE)
        .await
        .expect("second start");

    assert!(repository
        .find_many(&[])
        .await
        .expect("empty read")
        .is_empty());
    let rows = repository
        .find_many(&[
            "attempt-a".to_owned(),
            "attempt-b".to_owned(),
            "missing".to_owned(),
        ])
        .await
        .expect("bulk read");
    assert_eq!(rows.len(), 2, "one statement serves every known id");

    // Two students poll, so both attempts enter the working set.
    let cache = AttemptCache::new();
    cache.store(&first.attempt).await;
    cache.store(&second.attempt).await;

    // Another instance records a violation. This process only learns about it
    // from the next bulk refresh, never from a per-request read.
    store
        .execute(
            "UPDATE attempts SET violations = 2, strikes = 1, updated_at = ?1 WHERE id = ?2",
            &[
                SqlValue::Text(examshield_backend::exams::time::format_utc_iso(
                    BASE + 1_000,
                )),
                SqlValue::Text("attempt-a".to_owned()),
            ],
        )
        .await
        .expect("foreign write");

    assert_eq!(refresh_once(&store, &cache).await, 2);
    let refreshed = cache
        .heartbeat("attempt-a", CLIENT, BASE + 2_000)
        .await
        .expect("cached attempt");
    assert_eq!(refreshed.violations, 2);
    assert_eq!(refreshed.strikes, 1);

    // A newer local snapshot must survive a slower bulk read.
    let mut local = refreshed.clone();
    local.updated_at = BASE + 5_000;
    local.violations = 3;
    cache.store(&local).await;
    assert_eq!(cache.apply_snapshot(&[refreshed]).await, 0);
    assert_eq!(
        cache
            .heartbeat("attempt-a", CLIENT, BASE + 2_000)
            .await
            .expect("cached attempt")
            .violations,
        3
    );
}

#[tokio::test]
async fn start_persists_the_attempt_and_same_device_start_resumes_it() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "attempts.db");
    let repository = AttemptRepository::new(migrated_store(&path).await);

    let first = start(&repository, "0012345678", CLIENT, "attempt-1", BASE)
        .await
        .expect("first start");
    assert!(!first.resumed);
    assert_eq!(first.attempt.status, AttemptStatus::Active);
    assert_eq!(first.attempt.deadline, BASE + 60_000);
    assert_eq!(first.attempt.unlock_code.as_deref(), Some(CODE));

    let stored = repository
        .get("attempt-1")
        .await
        .expect("read attempt")
        .expect("attempt row");
    assert_eq!(stored, first.attempt);
    assert_eq!(stored.started_at, BASE);
    assert_eq!(stored.created_at, BASE);

    let second = start(&repository, "0012345678", CLIENT, "attempt-2", BASE + 2_000)
        .await
        .expect("same-device start resumes");
    assert!(second.resumed);
    assert_eq!(second.attempt.id, "attempt-1");
    assert_eq!(second.attempt.resume_count, 1);
    assert_eq!(total_attempts(&repository, "0012345678").await, 1);
}

#[tokio::test]
async fn start_new_with_exam_returns_the_attempt_and_exam_in_one_statement() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "one-shot.db");
    let store = migrated_store(&path).await;
    seed_exam_and_global_url(&store, "1234").await;
    let repository = AttemptRepository::new(store);

    let started = repository
        .start_new_with_exam(&new_start("0012345678", "1234", "attempt-1", BASE))
        .await
        .expect("one-shot start")
        .expect("inserted row");

    assert_eq!(started.attempt.id, "attempt-1");
    assert_eq!(started.attempt.status, AttemptStatus::Active);
    assert_eq!(started.attempt.deadline, BASE + 60_000);
    assert_eq!(started.attempt.started_at, BASE);
    assert_eq!(started.attempt.unlock_code.as_deref(), Some(CODE));
    assert_eq!(started.exam.id, EXAM);
    assert_eq!(started.exam.subject, "Matematika");
    assert_eq!(started.exam.date, "2026-11-16");
    assert_eq!(started.exam.start_time, "08:00");
    assert_eq!(started.exam.end_time, "10:00");
    assert_eq!(started.exam.duration, 1);
    assert_eq!(started.exam.url, "https://example.test/form");
    assert!(!started.exam.uses_global_url);
    assert_eq!(
        started.exam.global_form_url,
        "https://example.test/global-form"
    );

    let stored = repository
        .get("attempt-1")
        .await
        .expect("read attempt")
        .expect("attempt row");
    assert_eq!(stored, started.attempt);
}

#[tokio::test]
async fn start_new_with_exam_returns_none_for_wrong_pin_and_open_attempt() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "one-shot-none.db");
    let store = migrated_store(&path).await;
    seed_exam_and_global_url(&store, "1234").await;
    let repository = AttemptRepository::new(store);

    let wrong_pin = repository
        .start_new_with_exam(&new_start("0012345678", "0000", "attempt-1", BASE))
        .await
        .expect("wrong pin is not a storage failure");
    assert!(wrong_pin.is_none());
    assert_eq!(total_attempts(&repository, "0012345678").await, 0);

    repository
        .start_new_with_exam(&new_start("0012345678", "1234", "attempt-2", BASE))
        .await
        .expect("first start")
        .expect("inserted row");

    let open_attempt = repository
        .start_new_with_exam(&new_start("0012345678", "1234", "attempt-3", BASE + 1_000))
        .await
        .expect("open attempt is not a storage failure");
    assert!(open_attempt.is_none());
    assert_eq!(total_attempts(&repository, "0012345678").await, 1);
    assert!(repository
        .get("attempt-3")
        .await
        .expect("read attempt")
        .is_none());
}

#[tokio::test]
async fn concurrent_starts_on_two_connections_create_exactly_one_live_attempt() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "race.db");
    let first = AttemptRepository::new(migrated_store(&path).await);
    let second = AttemptRepository::new(second_store(&path).await);

    let mut created = 0_usize;
    let mut resumed = 0_usize;

    for index in 0..RACE_ITERATIONS {
        let nisn = format!("00123{index:05}");
        let left_id = format!("left-{index}");
        let right_id = format!("right-{index}");
        let (left, right) = tokio::join!(
            start(&first, &nisn, CLIENT, &left_id, BASE),
            start(&second, &nisn, CLIENT, &right_id, BASE)
        );

        let left = left.expect("left start");
        let right = right.expect("right start");
        assert_eq!(
            left.attempt.id, right.attempt.id,
            "both requests refer to the single live row"
        );
        assert_eq!(
            usize::from(!left.resumed) + usize::from(!right.resumed),
            1,
            "exactly one request creates the live attempt"
        );
        assert_eq!(
            usize::from(left.resumed) + usize::from(right.resumed),
            1,
            "the losing request resumes the winner"
        );
        if left.resumed {
            resumed += 1;
        } else {
            created += 1;
        }
        if right.resumed {
            resumed += 1;
        } else {
            created += 1;
        }

        assert_eq!(live_count(&first, &nisn).await, 1, "iteration {index}");
        assert_eq!(total_attempts(&first, &nisn).await, 1, "iteration {index}");
    }

    assert_eq!(created, RACE_ITERATIONS);
    assert_eq!(resumed, RACE_ITERATIONS);
    println!("same-client start race: created={created} resumed={resumed}");
}

#[tokio::test]
async fn concurrent_different_device_starts_keep_one_live_attempt_and_one_strike() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "device-race.db");
    let first = AttemptRepository::new(migrated_store(&path).await);
    let second = AttemptRepository::new(second_store(&path).await);

    let mut created = 0_usize;
    let mut rejected = 0_usize;

    for index in 0..RACE_ITERATIONS {
        let nisn = format!("00987{index:05}");
        let left_id = format!("a-{index}");
        let right_id = format!("b-{index}");
        let (left, right) = tokio::join!(
            start(&first, &nisn, CLIENT, &left_id, BASE),
            start(&second, &nisn, OTHER_CLIENT, &right_id, BASE)
        );

        let mut new_attempt_id = None;
        let mut rejected_id = None;
        for result in [left, right] {
            match result {
                Ok(started) => {
                    assert!(!started.resumed, "only one start may create the row");
                    new_attempt_id = Some(started.attempt.id);
                    created += 1;
                }
                Err(error) => {
                    let error = domain_error(error);
                    assert_eq!(error.status, 409);
                    assert_eq!(error.code, "other-device");
                    rejected += 1;
                    rejected_id = Some(error.persisted.expect("strike was persisted").id);
                }
            }
        }

        let created_id = new_attempt_id.expect("one request creates");
        assert_eq!(rejected_id.as_deref(), Some(created_id.as_str()));
        assert_eq!(live_count(&first, &nisn).await, 1, "iteration {index}");
        assert_eq!(total_attempts(&first, &nisn).await, 1, "iteration {index}");

        let attempt = first
            .get(&created_id)
            .await
            .expect("read attempt")
            .expect("attempt row");
        assert_eq!(attempt.violations, 1);
        assert_eq!(attempt.strikes, 1);
        assert_eq!(
            attempt.last_violation_reason.as_deref(),
            Some(lifecycle::OTHER_DEVICE_REASON)
        );
        assert_eq!(
            logs_of_kind(&first, &created_id, "violation").await.len(),
            1
        );
    }

    assert_eq!(created, RACE_ITERATIONS);
    assert_eq!(rejected, RACE_ITERATIONS);
    println!("different-device start race: created={created} rejected={rejected}");
}

#[tokio::test]
async fn another_device_is_denied_and_its_strike_and_audit_commit_before_the_409() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "ownership.db");
    let repository = AttemptRepository::new(migrated_store(&path).await);
    start(&repository, "0012345678", CLIENT, "attempt-1", BASE)
        .await
        .expect("start");

    let error = start(
        &repository,
        "0012345678",
        OTHER_CLIENT,
        "attempt-2",
        BASE + 1_000,
    )
    .await
    .expect_err("other device is rejected");
    let error = domain_error(error);
    assert_eq!((error.status, error.code), (409, "other-device"));
    assert_eq!(error.persisted.as_ref().map(|item| item.strikes), Some(1));
    assert_eq!(error.events.len(), 1);

    let attempt = repository
        .get("attempt-1")
        .await
        .expect("read")
        .expect("row");
    assert_eq!(attempt.violations, 1);
    assert_eq!(attempt.strikes, 1);
    assert_eq!(
        logs_of_kind(&repository, "attempt-1", "violation")
            .await
            .len(),
        1
    );
    assert_eq!(
        logs_of_kind(&repository, "attempt-1", "exit").await.len(),
        0
    );
}

#[tokio::test]
async fn resume_and_heartbeat_reject_a_different_device_without_writes() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "wrong-device.db");
    let repository = AttemptRepository::new(migrated_store(&path).await);
    start(&repository, "0012345678", CLIENT, "attempt-1", BASE)
        .await
        .expect("start");
    let before = repository
        .get("attempt-1")
        .await
        .expect("read")
        .expect("row");

    let resume = repository
        .resume("attempt-1", OTHER_CLIENT, BASE + 100)
        .await
        .expect_err("resume denied");
    assert_eq!(domain_error(resume).status, 403);

    let heartbeat = repository
        .heartbeat("attempt-1", OTHER_CLIENT, BASE + 100)
        .await
        .expect_err("heartbeat denied");
    assert_eq!(domain_error(heartbeat).status, 403);

    let end = repository
        .end("attempt-1", Some(OTHER_CLIENT), None, BASE + 100)
        .await
        .expect_err("end denied");
    assert_eq!(domain_error(end).status, 403);

    let after = repository
        .get("attempt-1")
        .await
        .expect("read")
        .expect("row");
    assert_eq!(after, before);
    assert_eq!(log_count(&repository, "attempt-1").await, 0);
}

// ---------------------------------------------------------------------------
// Heartbeat, expiry and extension races
// ---------------------------------------------------------------------------

#[tokio::test]
async fn heartbeat_expires_exactly_at_the_deadline_and_repeated_expiry_is_idempotent() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "heartbeat.db");
    let repository = AttemptRepository::new(migrated_store(&path).await);
    let started = start(&repository, "0012345678", CLIENT, "attempt-1", BASE)
        .await
        .expect("start");
    let deadline = started.attempt.deadline;

    let before = repository
        .heartbeat("attempt-1", CLIENT, deadline - 1)
        .await
        .expect("heartbeat before deadline");
    assert_eq!(before.attempt.status, AttemptStatus::Active);
    assert!(before.events.is_empty());

    let at_deadline = repository
        .heartbeat("attempt-1", CLIENT, deadline)
        .await
        .expect("heartbeat at deadline");
    assert_eq!(at_deadline.attempt.status, AttemptStatus::Expired);
    assert_eq!(at_deadline.attempt.ended_at, Some(deadline));
    assert_eq!(
        at_deadline.attempt.exit_reason.as_deref(),
        Some(TIME_UP_REASON)
    );
    assert_eq!(at_deadline.events.len(), 1);

    let repeated = repository
        .heartbeat("attempt-1", CLIENT, deadline + 5_000)
        .await
        .expect("repeat heartbeat");
    assert_eq!(repeated.attempt.status, AttemptStatus::Expired);
    assert!(repeated.events.is_empty(), "expiry is not logged twice");
    assert_eq!(
        logs_of_kind(&repository, "attempt-1", "expired")
            .await
            .len(),
        1
    );

    let stored = repository
        .get("attempt-1")
        .await
        .expect("read")
        .expect("row");
    assert_eq!(stored.status, AttemptStatus::Expired);
    assert_eq!(stored.ended_at, Some(deadline));
}

#[tokio::test]
async fn heartbeat_and_extension_race_never_loses_the_extended_deadline() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "heartbeat-extend-race.db");
    let heartbeat_repo = AttemptRepository::new(migrated_store(&path).await);
    let extend_repo = AttemptRepository::new(second_store(&path).await);

    let mut heartbeat_first = 0_usize;
    let mut extension_first = 0_usize;

    for index in 0..RACE_ITERATIONS {
        let nisn = format!("00555{index:05}");
        let id = format!("race-attempt-{index}");
        let started = start(&heartbeat_repo, &nisn, CLIENT, &id, BASE)
            .await
            .expect("start");
        let deadline = started.attempt.deadline;

        // Alternate which future is polled first so both serializations are
        // exercised, not just the one that happens to acquire the lock first.
        let (beaten, extended) = if index % 2 == 0 {
            tokio::join!(
                heartbeat_repo.heartbeat(&id, CLIENT, deadline),
                extend_repo.extend(&id, 5, "Tambahan waktu uji", deadline)
            )
        } else {
            let (extended, beaten) = tokio::join!(
                extend_repo.extend(&id, 5, "Tambahan waktu uji", deadline),
                heartbeat_repo.heartbeat(&id, CLIENT, deadline)
            );
            (beaten, extended)
        };

        let beaten = beaten.expect("heartbeat");
        let extended = extended.expect("extension");
        assert_eq!(extended.attempt.status, AttemptStatus::Active);
        assert_eq!(extended.attempt.deadline, deadline + 5 * 60_000);
        assert_eq!(extended.attempt.extension_count, 1);

        let stored = heartbeat_repo.get(&id).await.expect("read").expect("row");
        assert_eq!(
            stored.status,
            AttemptStatus::Active,
            "iteration {index}: expiry overwrote the extension"
        );
        assert_eq!(stored.deadline, deadline + 5 * 60_000);
        assert_eq!(stored.ended_at, None);
        assert_eq!(stored.exit_reason, None);
        if beaten.attempt.status == AttemptStatus::Expired {
            assert_eq!(
                beaten.attempt.deadline, deadline,
                "heartbeat saw its snapshot"
            );
        } else {
            assert_eq!(
                beaten.attempt.deadline,
                deadline + 5 * 60_000,
                "heartbeat saw the extension"
            );
        }

        let expire_logs = logs_of_kind(&heartbeat_repo, &id, "expired").await.len();
        assert!(expire_logs <= 1, "at most one expiry audit entry");
        assert_eq!(logs_of_kind(&heartbeat_repo, &id, "extend").await.len(), 1);
        if expire_logs == 1 {
            heartbeat_first += 1;
        } else {
            extension_first += 1;
        }
    }

    // Both orderings are valid serializations. The invariant above is what the
    // contract requires; these counters only report which order occurred.
    assert_eq!(heartbeat_first + extension_first, RACE_ITERATIONS);
    assert!(
        heartbeat_first > 0,
        "expiry-first ordering was not exercised"
    );
    assert!(
        extension_first > 0,
        "extension-first ordering was not exercised"
    );
    println!(
        "heartbeat/extension race: expiry-first={heartbeat_first} extension-first={extension_first}"
    );
}

#[tokio::test]
async fn violation_inside_the_deadline_race_expires_without_an_audit_row() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "violation-expiry.db");
    let repository = AttemptRepository::new(migrated_store(&path).await);
    let started = start(&repository, "0012345678", CLIENT, "attempt-1", BASE)
        .await
        .expect("start");
    let deadline = started.attempt.deadline;

    let invalid = repository
        .record_violation("attempt-1", CLIENT, "   ", deadline)
        .await
        .expect_err("invalid reason is rejected before the deadline race");
    assert_eq!(domain_error(invalid).status, 400);
    assert_eq!(
        repository
            .get("attempt-1")
            .await
            .expect("read")
            .expect("row")
            .status,
        AttemptStatus::Active,
        "invalid reason must not expire the row"
    );

    let error = repository
        .record_violation("attempt-1", CLIENT, "Membuka tab lain", deadline)
        .await
        .expect_err("deadline already reached");
    let error = domain_error(error);
    assert_eq!((error.status, error.code), (409, "expired"));
    let persisted = error.persisted.expect("expiry was persisted");
    assert_eq!(persisted.status, AttemptStatus::Expired);
    assert_eq!(persisted.updated_at, deadline);
    assert_eq!(
        persisted.ended_at, None,
        "legacy race leaves ended_at unset"
    );
    assert_eq!(persisted.exit_reason, None);
    assert!(error.events.is_empty());

    let stored = repository
        .get("attempt-1")
        .await
        .expect("read")
        .expect("row");
    assert_eq!(stored.status, AttemptStatus::Expired);
    assert_eq!(stored.ended_at, None);
    assert_eq!(stored.violations, 0);
    assert_eq!(log_count(&repository, "attempt-1").await, 0);
}

#[tokio::test]
async fn restart_of_an_expired_same_exam_commits_expiry_before_returning_409() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "expired-restart.db");
    let repository = AttemptRepository::new(migrated_store(&path).await);
    let started = start(&repository, "0012345678", CLIENT, "attempt-1", BASE)
        .await
        .expect("start");
    let deadline = started.attempt.deadline;

    let error = start(&repository, "0012345678", CLIENT, "attempt-2", deadline)
        .await
        .expect_err("same exam at deadline is rejected");
    let error = domain_error(error);
    assert_eq!((error.status, error.code), (409, "expired"));
    assert_eq!(
        error.persisted.as_ref().map(|item| item.status),
        Some(AttemptStatus::Expired)
    );

    let stored = repository
        .get("attempt-1")
        .await
        .expect("read")
        .expect("row");
    assert_eq!(stored.status, AttemptStatus::Expired);
    assert_eq!(stored.ended_at, Some(deadline));
    assert_eq!(
        logs_of_kind(&repository, "attempt-1", "expired")
            .await
            .len(),
        1
    );
    assert_eq!(total_attempts(&repository, "0012345678").await, 1);
}

// ---------------------------------------------------------------------------
// Conditional updates and audit atomicity
// ---------------------------------------------------------------------------

#[tokio::test]
async fn conditional_updates_reject_a_stale_snapshot_without_writing_events() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "conditional.db");
    let repository = AttemptRepository::new(migrated_store(&path).await);
    start(&repository, "0012345678", CLIENT, "attempt-1", BASE)
        .await
        .expect("start");

    let expected = repository
        .get("attempt-1")
        .await
        .expect("read")
        .expect("row");
    let mut next = expected.clone();
    next.violations = 1;
    next.strikes = 1;
    next.last_violation_at = Some(BASE + 100);
    next.last_violation_reason = Some("Membuka tab lain".to_owned());
    next.updated_at = BASE + 100;
    let event = AttemptEvent::new(
        &next,
        AttemptEventKind::Violation,
        "Membuka tab lain",
        BASE + 100,
    );

    assert!(repository
        .persist_transition(&expected, &next, std::slice::from_ref(&event))
        .await
        .expect("first transition"));

    let mut stale_next = expected.clone();
    stale_next.violations = 9;
    stale_next.updated_at = BASE + 200;
    let stale_event = AttemptEvent::new(
        &stale_next,
        AttemptEventKind::Violation,
        "stale",
        BASE + 200,
    );
    assert!(!repository
        .persist_transition(&expected, &stale_next, &[stale_event])
        .await
        .expect("stale transition is a no-op"));

    let stored = repository
        .get("attempt-1")
        .await
        .expect("read")
        .expect("row");
    assert_eq!(stored.violations, 1);
    assert_eq!(stored.updated_at, BASE + 100);
    assert_eq!(log_count(&repository, "attempt-1").await, 1);
}

#[tokio::test]
async fn concurrent_conditional_updates_from_one_snapshot_commit_exactly_once() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "conditional-race.db");
    let first = AttemptRepository::new(migrated_store(&path).await);
    let second = AttemptRepository::new(second_store(&path).await);
    start(&first, "0012345678", CLIENT, "attempt-1", BASE)
        .await
        .expect("start");

    let expected = first.get("attempt-1").await.expect("read").expect("row");

    let mut left_next = expected.clone();
    left_next.violations = 1;
    left_next.updated_at = BASE + 100;
    let left_event = AttemptEvent::new(&left_next, AttemptEventKind::Violation, "kiri", BASE + 100);

    let mut right_next = expected.clone();
    right_next.strikes = 1;
    right_next.updated_at = BASE + 101;
    let right_event = AttemptEvent::new(
        &right_next,
        AttemptEventKind::Violation,
        "kanan",
        BASE + 101,
    );

    let (left, right) = tokio::join!(
        first.persist_transition(&expected, &left_next, std::slice::from_ref(&left_event)),
        second.persist_transition(&expected, &right_next, std::slice::from_ref(&right_event))
    );
    let committed = [left.expect("left"), right.expect("right")];
    assert_eq!(committed.iter().filter(|value| **value).count(), 1);
    assert_eq!(log_count(&first, "attempt-1").await, 1);

    let stored = first.get("attempt-1").await.expect("read").expect("row");
    assert!(
        (stored.violations == 1 && stored.strikes == 0)
            || (stored.violations == 0 && stored.strikes == 1),
        "exactly one snapshot was applied"
    );
}

#[tokio::test]
async fn conditional_guard_covers_non_counter_fields_at_the_same_timestamp() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "conditional-fields.db");
    let first = AttemptRepository::new(migrated_store(&path).await);
    let second = AttemptRepository::new(second_store(&path).await);
    start(&first, "0012345678", CLIENT, "attempt-1", BASE)
        .await
        .expect("start");

    let expected = first.get("attempt-1").await.expect("read").expect("row");

    // Both transitions keep the counters and updated_at identical, so only a
    // guard over the remaining mutable fields can prevent one from silently
    // overwriting the other's change.
    let mut code_next = expected.clone();
    code_next.unlock_code = Some("654321".to_owned());

    let mut unlock_next = expected.clone();
    unlock_next.last_unlock_at = Some(BASE);

    let (code, unlock) = tokio::join!(
        first.persist_transition(&expected, &code_next, &[]),
        second.persist_transition(&expected, &unlock_next, &[])
    );
    let committed = [
        code.expect("code transition"),
        unlock.expect("unlock transition"),
    ];
    assert_eq!(committed.iter().filter(|value| **value).count(), 1);

    let stored = first.get("attempt-1").await.expect("read").expect("row");
    if stored.unlock_code.as_deref() == Some("654321") {
        assert_eq!(
            stored.last_unlock_at, None,
            "stale unlock did not overwrite"
        );
    } else {
        assert_eq!(stored.unlock_code.as_deref(), Some(CODE));
        assert_eq!(
            stored.last_unlock_at,
            Some(BASE),
            "stale code did not overwrite"
        );
    }
}

#[tokio::test]
async fn audit_insert_failure_rolls_back_the_attempt_transition() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "audit-rollback.db");
    let repository = AttemptRepository::new(migrated_store(&path).await);
    start(&repository, "0012345678", CLIENT, "attempt-1", BASE)
        .await
        .expect("start");

    repository
        .store()
        .execute(
            "CREATE TRIGGER reject_test_log BEFORE INSERT ON logs \
             BEGIN SELECT RAISE(ABORT, 'audit unavailable'); END",
            &[],
        )
        .await
        .expect("install rejection trigger");

    let failure = repository
        .record_violation("attempt-1", CLIENT, "Membuka tab lain", BASE + 100)
        .await
        .expect_err("audit insert must fail");
    assert!(
        matches!(failure, AttemptRepositoryError::Storage(_)),
        "unexpected failure: {failure:?}"
    );

    let stored = repository
        .get("attempt-1")
        .await
        .expect("read")
        .expect("row");
    assert_eq!(stored.violations, 0, "counter rolled back");
    assert_eq!(stored.strikes, 0, "strike rolled back");
    assert_eq!(stored.updated_at, BASE, "timestamp rolled back");
    assert_eq!(log_count(&repository, "attempt-1").await, 0);

    repository
        .store()
        .execute("DROP TRIGGER reject_test_log", &[])
        .await
        .expect("drop trigger");

    let accepted = repository
        .record_violation("attempt-1", CLIENT, "Membuka tab lain", BASE + 100)
        .await
        .expect("retry after audit recovery");
    assert_eq!(accepted.violations, 1);
    assert_eq!(accepted.strikes, 1);
    assert_eq!(accepted.decision, lifecycle::ViolationDecision::Incremented);

    let logs = logs_of_kind(&repository, "attempt-1", "violation").await;
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].text("reason"), Some("Membuka tab lain"));
    assert_eq!(logs[0].integer("total_violations"), Some(1));
    assert_eq!(logs[0].text("student_name"), Some("Siti Aminah"));
    assert_eq!(logs[0].text("nisn"), Some("0012345678"));
    assert_eq!(logs[0].text("subject"), Some("Matematika"));
    assert_eq!(logs[0].text("exam_room"), Some("1"));
    let created_at = logs[0].text("created_at").expect("created_at");
    assert_eq!(created_at.len(), 24);
    assert!(created_at.ends_with('Z'));
    assert!(logs[0]
        .text("timestamp")
        .is_some_and(|value| !value.is_empty()));
}

#[tokio::test]
async fn violation_dedup_and_unlock_rotation_are_transactional() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir, "counters.db");
    let repository = AttemptRepository::new(migrated_store(&path).await);
    start(&repository, "0012345678", CLIENT, "attempt-1", BASE)
        .await
        .expect("start");

    let first = repository
        .record_violation("attempt-1", CLIENT, "Membuka tab lain", BASE + 100)
        .await
        .expect("violation");
    assert_eq!(first.decision, lifecycle::ViolationDecision::Incremented);

    let duplicate = repository
        .record_violation("attempt-1", CLIENT, "Membuka tab lain", BASE + 200)
        .await
        .expect("duplicate violation");
    assert_eq!(duplicate.decision, lifecycle::ViolationDecision::Deduped);
    assert_eq!(duplicate.violations, 1);
    assert_eq!(
        logs_of_kind(&repository, "attempt-1", "violation")
            .await
            .len(),
        1
    );

    let unlocked = repository
        .unlock("attempt-1", CLIENT, CODE, "654321", BASE + 300)
        .await
        .expect("unlock");
    assert_eq!(unlocked.attempt.strikes, 0);
    assert_eq!(unlocked.attempt.unlock_count, 1);
    assert_eq!(unlocked.attempt.unlock_code.as_deref(), Some("654321"));
    assert_eq!(
        logs_of_kind(&repository, "attempt-1", "unlock").await.len(),
        1
    );

    let reuse = repository
        .unlock("attempt-1", CLIENT, CODE, "111111", BASE + 400)
        .await
        .expect_err("old code is no longer valid");
    assert_eq!(domain_error(reuse).status, 401);
    assert_eq!(
        logs_of_kind(&repository, "attempt-1", "unlock").await.len(),
        1
    );

    let refreshed = repository
        .refresh_unlock_code("attempt-1", "222222", BASE + 500)
        .await
        .expect("refresh code");
    assert_eq!(refreshed.attempt.unlock_code.as_deref(), Some("222222"));
    assert_eq!(
        logs_of_kind(&repository, "attempt-1", "unlock-code")
            .await
            .len(),
        1
    );

    let ended = repository
        .force_end("attempt-1", BASE + 600)
        .await
        .expect("force end");
    assert_eq!(ended.attempt.status, AttemptStatus::Finished);
    assert_eq!(
        logs_of_kind(&repository, "attempt-1", "exit").await.len(),
        1
    );

    let replay = repository
        .force_end("attempt-1", BASE + 700)
        .await
        .expect("force end is idempotent");
    assert_eq!(replay.attempt.status, AttemptStatus::Finished);
    assert_eq!(
        logs_of_kind(&repository, "attempt-1", "exit").await.len(),
        1
    );
}
