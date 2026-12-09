//! Task E1 monitoring and dashboard query-layer tests.
//!
//! Every test uses an isolated local libSQL file database. Nothing reads
//! `.env`, connects to Turso, or targets a deployed service.
//!
//! The production monitoring module is imported from `src/monitoring` so these
//! tests run against the exact source that will be wired into `lib.rs` later.
//! The shim re-exports the crate modules the monitoring source refers to via
//! `crate::...`, which is also how those names resolve once the module is
//! registered in the library.
//!
//! Coverage:
//! - Jakarta day boundaries independent of host timezone;
//! - exact counts with more than 1,000 matching rows;
//! - >500-row delta and full page drains with identical timestamps;
//! - a truncated page never advances the watermark;
//! - writes during pagination are delivered by the next delta;
//! - detectable clock-regression boundaries fail closed;
//! - reconnect, invalid cursors, open ordering and dashboard attention.

#![cfg(feature = "test-local")]
#![allow(dead_code)]

pub use examshield_backend::{attempts, settings, storage};

#[path = "../src/features/monitoring/mod.rs"]
mod monitoring;

use std::path::{Path, PathBuf};

use attempts::model::AttemptStatus;
use monitoring::cursor::{CursorError, Listing, SnapshotCursor};
use monitoring::repository::{
    GapReason, MonitoringError, MonitoringRepository, PageCompletion, PageMode,
    TeacherAttemptsRequest,
};
use monitoring::time::{parse_utc_iso, JakartaDay};
use storage::{run_embedded_migrations, SqlValue, Store, Transaction, TransactionMode};
use tempfile::TempDir;

const NOW_ISO: &str = "2026-11-15T05:00:00.000Z";
const DAY_START_ISO: &str = "2026-11-14T17:00:00.000Z";
const DAY_END_ISO: &str = "2026-11-15T17:00:00.000Z";

fn now_ms() -> i64 {
    parse_utc_iso(NOW_ISO).expect("fixed test clock")
}

fn iso(ms: i64) -> String {
    monitoring::time::format_utc_iso(ms)
}

fn database_path(dir: &TempDir) -> PathBuf {
    dir.path().join("monitoring.db")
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

#[derive(Clone)]
struct SeedAttempt {
    id: String,
    exam_id: String,
    subject: String,
    student_name: String,
    nisn: String,
    client_id: String,
    exam_room: String,
    status: &'static str,
    started_at: String,
    deadline: i64,
    violations: i64,
    strikes: i64,
    ended_at: Option<String>,
    exit_reason: Option<String>,
    created_at: String,
    updated_at: String,
}

impl SeedAttempt {
    fn new(
        id: impl Into<String>,
        status: &'static str,
        created_at: &str,
        updated_at: &str,
    ) -> Self {
        let id = id.into();
        Self {
            exam_id: "exam-1".to_owned(),
            subject: "Matematika".to_owned(),
            student_name: "Siti Aminah".to_owned(),
            nisn: format!("nisn-{id}"),
            client_id: format!("device-{id}"),
            exam_room: String::new(),
            status,
            started_at: created_at.to_owned(),
            deadline: now_ms() + 3_600_000,
            violations: 0,
            strikes: 0,
            ended_at: None,
            exit_reason: None,
            created_at: created_at.to_owned(),
            updated_at: updated_at.to_owned(),
            id,
        }
    }

    fn deadline(mut self, deadline: i64) -> Self {
        self.deadline = deadline;
        self
    }

    fn violations(mut self, violations: i64) -> Self {
        self.violations = violations;
        self
    }

    fn strikes(mut self, strikes: i64) -> Self {
        self.strikes = strikes;
        self
    }

    fn ended(mut self, ended_at: impl Into<String>) -> Self {
        self.ended_at = Some(ended_at.into());
        self
    }

    fn room(mut self, exam_room: impl Into<String>) -> Self {
        self.exam_room = exam_room.into();
        self
    }
}

async fn insert_attempt(store: &Store, seed: &SeedAttempt) {
    insert_attempt_in(Exec::Store(store), seed).await;
}

async fn insert_attempt_in(target: Exec<'_>, seed: &SeedAttempt) {
    target
        .execute(
            "INSERT INTO attempts (\
                id, exam_id, subject, student_name, nisn, client_id, exam_room, status, started_at, \
                deadline, violations, strikes, unlock_count, resume_count, extension_count, \
                extended_ms, last_resume_at, ended_at, exit_reason, created_at, updated_at\
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, 0, 0, ?, ?, ?, ?, ?)",
            &[
                SqlValue::Text(seed.id.clone()),
                SqlValue::Text(seed.exam_id.clone()),
                SqlValue::Text(seed.subject.clone()),
                SqlValue::Text(seed.student_name.clone()),
                SqlValue::Text(seed.nisn.clone()),
                SqlValue::Text(seed.client_id.clone()),
                SqlValue::Text(seed.exam_room.clone()),
                SqlValue::Text(seed.status.to_owned()),
                SqlValue::Text(seed.started_at.clone()),
                SqlValue::Integer(seed.deadline),
                SqlValue::Integer(seed.violations),
                SqlValue::Integer(seed.strikes),
                SqlValue::Text(seed.started_at.clone()),
                seed.ended_at
                    .clone()
                    .map(SqlValue::Text)
                    .unwrap_or(SqlValue::Null),
                seed.exit_reason
                    .clone()
                    .map(SqlValue::Text)
                    .unwrap_or(SqlValue::Null),
                SqlValue::Text(seed.created_at.clone()),
                SqlValue::Text(seed.updated_at.clone()),
            ],
        )
        .await
        .expect("insert attempt");
}

async fn insert_log(store: &Store, id: &str, kind: &str, created_at: &str) {
    insert_log_for_attempt(store, id, kind, created_at, "attempt-1").await;
}

async fn insert_log_for_attempt(
    store: &Store,
    id: &str,
    kind: &str,
    created_at: &str,
    attempt_id: &str,
) {
    store
        .execute(
            "INSERT INTO logs (\
                id, attempt_id, kind, reason, total_violations, student_name, nisn, \
                subject, \"timestamp\", created_at, exam_room\
             ) VALUES (?, ?, ?, 'Alasan', 1, 'Siti Aminah', 'nisn-1', \
                       'Matematika', '15/11/2026, 12.00.00', ?, \
                       COALESCE((\
                           SELECT CASE WHEN a.exam_room = '' THEN '' \
                                       ELSE CAST(CAST(a.exam_room AS INTEGER) AS TEXT) END \
                             FROM attempts a WHERE a.id = ?\
                       ), ''))",
            &[
                SqlValue::Text(id.to_owned()),
                SqlValue::Text(attempt_id.to_owned()),
                SqlValue::Text(kind.to_owned()),
                SqlValue::Text(created_at.to_owned()),
                SqlValue::Text(attempt_id.to_owned()),
            ],
        )
        .await
        .expect("insert log");
}

/// Small abstraction so bulk seeding can run inside one transaction while the
/// single-row helper can use a plain `Store`.
#[derive(Clone, Copy)]
enum Exec<'a> {
    Store(&'a Store),
    Tx(&'a Transaction),
}

impl Exec<'_> {
    async fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64, storage::StorageError> {
        match self {
            Self::Store(store) => Store::execute(store, sql, params).await,
            Self::Tx(transaction) => Transaction::execute(transaction, sql, params).await,
        }
    }
}

async fn seed_large_counts(store: &Store) {
    let now = now_ms();
    let today_clock = iso(now - 3_600_000);
    let yesterday_clock = "2026-11-14T16:30:00.000Z".to_owned();
    let yesterday_end = "2026-11-14T16:00:00.000Z".to_owned();

    let transaction = store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin");
    // 1,100 finished attempts created and ended today.
    for index in 0..1_100 {
        let seed = SeedAttempt::new(
            format!("finished-today-{index:04}"),
            "finished",
            &today_clock,
            &today_clock,
        )
        .ended(iso(now - 1_800_000));
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    // 7 effective active attempts created today.
    for index in 0..7 {
        let seed = SeedAttempt::new(
            format!("active-today-{index:02}"),
            "active",
            &today_clock,
            &today_clock,
        )
        .deadline(now + 3_600_000 + index as i64);
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    // 3 stored expired attempts created today, ended one hour ago.
    for index in 0..3 {
        let seed = SeedAttempt::new(
            format!("expired-today-{index:02}"),
            "expired",
            &today_clock,
            &today_clock,
        )
        .deadline(now - 1_800_000)
        .ended(iso(now - 1_800_000));
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    // 5 still-"active" rows whose deadline already passed: effective expired.
    for index in 0..5 {
        let seed = SeedAttempt::new(
            format!("expired-by-deadline-{index:02}"),
            "active",
            &today_clock,
            &today_clock,
        )
        .deadline(now - 3_600_000);
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    // 2 finished today but ended before the Jakarta day started.
    for index in 0..2 {
        let seed = SeedAttempt::new(
            format!("finished-yesterday-{index:02}"),
            "finished",
            &today_clock,
            &today_clock,
        )
        .ended(yesterday_end.clone());
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    // 9 attempts created before the Jakarta day and finished before it.
    for index in 0..9 {
        let seed = SeedAttempt::new(
            format!("old-finished-{index:02}"),
            "finished",
            &yesterday_clock,
            &yesterday_clock,
        )
        .ended(yesterday_end.clone());
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    // 1,200 violation logs today, 300 yesterday, 50 non-violation logs today.
    for index in 0..1_200 {
        insert_log_in(
            Exec::Tx(&transaction),
            &format!("log-violation-today-{index:04}"),
            "violation",
            &today_clock,
        )
        .await;
    }
    for index in 0..300 {
        insert_log_in(
            Exec::Tx(&transaction),
            &format!("log-violation-old-{index:04}"),
            "violation",
            &yesterday_clock,
        )
        .await;
    }
    for index in 0..50 {
        insert_log_in(
            Exec::Tx(&transaction),
            &format!("log-unlock-today-{index:04}"),
            "unlock",
            &today_clock,
        )
        .await;
    }
    transaction.commit().await.expect("commit bulk seed");
}

async fn insert_log_in(target: Exec<'_>, id: &str, kind: &str, created_at: &str) {
    target
        .execute(
            "INSERT INTO logs (\
                id, attempt_id, kind, reason, total_violations, student_name, nisn, \
                subject, \"timestamp\", created_at, exam_room\
             ) VALUES (?, 'attempt-1', ?, 'Alasan', 1, 'Siti Aminah', 'nisn-1', \
                       'Matematika', '15/11/2026, 12.00.00', ?, \
                       COALESCE((\
                           SELECT CASE WHEN a.exam_room = '' THEN '' \
                                       ELSE CAST(CAST(a.exam_room AS INTEGER) AS TEXT) END \
                             FROM attempts a WHERE a.id = 'attempt-1'\
                       ), ''))",
            &[
                SqlValue::Text(id.to_owned()),
                SqlValue::Text(kind.to_owned()),
                SqlValue::Text(created_at.to_owned()),
            ],
        )
        .await
        .expect("insert log");
}

async fn drain(
    repository: &MonitoringRepository,
    mut request: TeacherAttemptsRequest,
) -> Vec<monitoring::repository::AttemptsPage> {
    let mut pages = Vec::new();
    loop {
        let page = repository
            .teacher_attempts_page(request.clone())
            .await
            .expect("read monitoring page");
        let next = page.next_cursor.clone();
        let done = !matches!(page.completion, PageCompletion::More);
        pages.push(page);
        match next {
            Some(cursor) if !done => {
                request.cursor = Some(cursor);
                request.since = None;
            }
            _ => break,
        }
    }
    pages
}

fn assert_day_bounds(day: &JakartaDay) {
    assert_eq!(day.start_iso, DAY_START_ISO);
    assert_eq!(day.end_iso, DAY_END_ISO);
    assert_eq!(day.today, "2026-11-15");
}

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

#[test]
fn jakarta_day_is_fixed_utc_plus_seven_across_midnight() {
    // 2026-11-15 23:59:59.999 Jakarta = 16:59:59.999 UTC on 2026-11-15.
    let late = parse_utc_iso("2026-11-15T16:59:59.999Z").expect("late clock");
    let day = monitoring::time::jakarta_day(late);
    assert_day_bounds(&day);

    // One millisecond later is the next Jakarta day.
    let next = monitoring::time::jakarta_day(late + 1);
    assert_eq!(next.today, "2026-11-16");
    assert_eq!(next.start_iso, DAY_END_ISO);
    assert_eq!(next.end_iso, "2026-11-16T17:00:00.000Z");

    // 2026-11-14 16:59:59.999 UTC is still 2026-11-14 in Jakarta.
    let before = parse_utc_iso("2026-11-14T16:59:59.999Z").expect("before clock");
    assert_eq!(monitoring::time::jakarta_day(before).today, "2026-11-14");
    assert_eq!(
        monitoring::time::jakarta_day(before + 1).today,
        "2026-11-15"
    );
}

#[test]
fn utc_iso_round_trips() {
    let value = parse_utc_iso(NOW_ISO).expect("parse");
    assert_eq!(iso(value), NOW_ISO);
    assert!(parse_utc_iso("not-a-timestamp").is_none());
    assert!(parse_utc_iso("2026-13-15T05:00:00.000Z").is_none());
    // 12:00 at UTC+7 is 05:00 UTC.
    assert_eq!(
        parse_utc_iso("2026-11-15T12:00:00.000+07:00"),
        parse_utc_iso(NOW_ISO)
    );
    assert_eq!(
        parse_utc_iso("2026-11-15T00:00:00.000-05:00"),
        parse_utc_iso("2026-11-15T05:00:00.000Z")
    );
    assert!(parse_utc_iso("2026-11-15T12:00:00.000+7:00").is_none());
}

// ---------------------------------------------------------------------------
// Exact dashboard counts
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dashboard_counts_are_exact_for_the_jakarta_day() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    seed_large_counts(&store).await;
    let repository = MonitoringRepository::new(store);

    let counts = repository.dashboard_counts(now_ms()).await.expect("counts");

    assert_eq!(counts.today, "2026-11-15");
    assert_eq!(counts.active_count, 7);
    assert_eq!(counts.expired_count, 8);
    assert_eq!(counts.finished_today, 1_100);
    assert_eq!(counts.violations_today, 1_200);
    assert_eq!(counts.attempts_created_today, 1_117);
    assert_eq!(counts.finished_created_today, 1_102);
    // Math.round(100 * 1102 / 1117) = 99.
    assert_eq!(counts.completion_rate, 99);
}

#[tokio::test]
async fn dashboard_counts_do_not_count_a_capped_page() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let transaction = store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin");
    for index in 0..1_234 {
        let seed = SeedAttempt::new(format!("bulk-{index:04}"), "active", NOW_ISO, NOW_ISO)
            .deadline(now_ms() + 3_600_000);
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    transaction.commit().await.expect("commit");

    let repository = MonitoringRepository::new(store);
    let counts = repository.dashboard_counts(now_ms()).await.expect("counts");
    assert_eq!(counts.active_count, 1_234);
    assert_eq!(counts.attempts_created_today, 1_234);
    assert_eq!(counts.finished_created_today, 0);
    assert_eq!(counts.completion_rate, 0);
}

#[tokio::test]
async fn room_scoped_counts_and_recent_logs_exclude_other_rooms() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;

    insert_attempt(
        &store,
        &SeedAttempt::new("room-7", "active", NOW_ISO, NOW_ISO).room("7"),
    )
    .await;
    insert_attempt(
        &store,
        &SeedAttempt::new("room-8", "active", NOW_ISO, NOW_ISO).room("8"),
    )
    .await;
    insert_log_for_attempt(&store, "log-room-7", "violation", NOW_ISO, "room-7").await;
    insert_log_for_attempt(&store, "log-room-8", "violation", NOW_ISO, "room-8").await;

    let repository = MonitoringRepository::new(store);
    let counts = repository
        .dashboard_counts_in_room(now_ms(), Some("7"))
        .await
        .expect("room counts");
    assert_eq!(counts.active_count, 1);
    assert_eq!(counts.violations_today, 1);
    assert_eq!(counts.attempts_created_today, 1);

    let logs = repository
        .recent_logs_in_room(100, Some("7"))
        .await
        .expect("room logs");
    let ids: Vec<&str> = logs.iter().map(|log| log.id.as_str()).collect();
    assert_eq!(ids, vec!["log-room-7"]);

    let logs = repository
        .recent_logs_in_range_in_room(
            "2026-11-15T00:00:00.000Z",
            "2026-11-16T00:00:00.000Z",
            100,
            Some("7"),
        )
        .await
        .expect("room range logs");
    let ids: Vec<&str> = logs.iter().map(|log| log.id.as_str()).collect();
    assert_eq!(ids, vec!["log-room-7"]);

    let logs = repository
        .recent_logs_in_range_in_room(
            "2026-11-16T00:00:00.000Z",
            "2026-11-17T00:00:00.000Z",
            100,
            Some("7"),
        )
        .await
        .expect("outside range logs");
    assert!(logs.is_empty());
}

// ---------------------------------------------------------------------------
// Delta pagination
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delta_drains_more_than_five_hundred_rows_with_identical_timestamps() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let transaction = store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin");
    let timestamp = "2026-11-15T04:00:00.000Z";
    for index in 0..1_205 {
        let seed = SeedAttempt::new(format!("delta-{index:04}"), "active", timestamp, timestamp)
            .deadline(now_ms() + 3_600_000 + index as i64);
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    transaction.commit().await.expect("commit");

    let repository = MonitoringRepository::new(store);
    let request =
        TeacherAttemptsRequest::delta("2026-11-15T03:59:00.000Z", now_ms()).with_limit(100);
    let pages = drain(&repository, request).await;

    assert!(pages.len() >= 13, "expected at least 13 pages");
    for page in &pages[..pages.len() - 1] {
        assert_eq!(page.completion, PageCompletion::More);
        assert!(page.next_cursor.is_some());
        assert!(
            page.next_since.is_none(),
            "a truncated page must not advance the watermark"
        );
    }

    let mut ids = Vec::new();
    for page in &pages {
        assert_eq!(page.mode, PageMode::Delta);
        ids.extend(page.attempts.iter().map(|attempt| attempt.id.clone()));
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 1_205);
    assert_eq!(ids.first().map(String::as_str), Some("delta-0000"));
    assert_eq!(ids.last().map(String::as_str), Some("delta-1204"));

    let last = pages.last().expect("last page");
    assert_eq!(last.completion, PageCompletion::Complete);
    assert_eq!(last.next_since.as_deref(), Some(timestamp));
}

#[tokio::test]
async fn full_snapshot_drains_more_than_five_hundred_rows() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let transaction = store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin");
    for index in 0..750 {
        // Created in ascending order, updated at a different constant so a
        // created_at key is exercised end to end.
        let created = iso(now_ms() - 1_000_000 + index * 1_000);
        let seed = SeedAttempt::new(
            format!("full-{index:04}"),
            "active",
            &created,
            "2026-11-15T04:30:00.000Z",
        )
        .deadline(now_ms() + 3_600_000);
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    transaction.commit().await.expect("commit");

    let repository = MonitoringRepository::new(store);
    let pages = drain(
        &repository,
        TeacherAttemptsRequest::full(now_ms()).with_limit(100),
    )
    .await;

    let mut ids = Vec::new();
    for page in &pages {
        assert_eq!(page.mode, PageMode::Full);
        assert!(page.next_since.is_none());
        ids.extend(page.attempts.iter().map(|attempt| attempt.id.clone()));
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 750);
    assert_eq!(
        pages.last().expect("last").completion,
        PageCompletion::Complete
    );
}

#[tokio::test]
async fn new_rows_written_during_pagination_are_delivered_by_the_next_delta() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let snapshot_time = "2026-11-15T04:00:00.000Z";
    let transaction = store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin");
    for index in 0..120 {
        let seed = SeedAttempt::new(
            format!("before-{index:03}"),
            "active",
            snapshot_time,
            snapshot_time,
        )
        .deadline(now_ms() + 3_600_000);
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    transaction.commit().await.expect("commit");

    let repository = MonitoringRepository::new(store.clone());
    let first = repository
        .teacher_attempts_page(
            TeacherAttemptsRequest::delta("2026-11-15T03:00:00.000Z", now_ms()).with_limit(50),
        )
        .await
        .expect("first page");
    assert_eq!(first.completion, PageCompletion::More);

    // Concurrent write after the snapshot bound was captured.
    let later = "2026-11-15T04:05:00.000Z";
    insert_attempt(
        &store,
        &SeedAttempt::new("during-pagination", "active", later, later)
            .deadline(now_ms() + 7_200_000),
    )
    .await;

    let mut seen: Vec<String> = first.attempts.iter().map(|a| a.id.clone()).collect();
    let mut cursor = first.next_cursor.clone();
    let mut final_page = None;
    while let Some(token) = cursor {
        let page = repository
            .teacher_attempts_page(
                TeacherAttemptsRequest::delta("2026-11-15T03:00:00.000Z", now_ms())
                    .with_limit(50)
                    .with_cursor(token),
            )
            .await
            .expect("continuation page");
        seen.extend(page.attempts.iter().map(|a| a.id.clone()));
        assert!(
            !seen.iter().any(|id| id == "during-pagination"),
            "the captured snapshot must not absorb a later write"
        );
        cursor = page.next_cursor.clone();
        final_page = Some(page);
    }
    let final_page = final_page.expect("final page");
    assert_eq!(final_page.completion, PageCompletion::Complete);
    let watermark = final_page.next_since.expect("delta watermark");
    assert_eq!(watermark, snapshot_time);

    // The next delta from the completed watermark must include the new row.
    let next = repository
        .teacher_attempts_page(TeacherAttemptsRequest::delta(watermark, now_ms()).with_limit(500))
        .await
        .expect("next delta");
    assert_eq!(next.completion, PageCompletion::Complete);
    assert!(
        next.attempts
            .iter()
            .any(|attempt| attempt.id == "during-pagination"),
        "the row written during pagination must appear in the next delta"
    );
}

#[tokio::test]
async fn a_write_sharing_the_watermark_millisecond_is_not_dropped() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let timestamp = "2026-11-15T04:00:00.000Z";
    let transaction = store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin");
    for index in 0..10 {
        let seed = SeedAttempt::new(format!("same-{index:02}"), "active", timestamp, timestamp)
            .deadline(now_ms() + 3_600_000);
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    transaction.commit().await.expect("commit");

    let repository = MonitoringRepository::new(store.clone());
    let first = repository
        .teacher_attempts_page(
            TeacherAttemptsRequest::delta("2026-11-15T03:00:00.000Z", now_ms()).with_limit(5),
        )
        .await
        .expect("first page");
    let token = first.next_cursor.expect("cursor");

    // Concurrent insert after the bound capture, with exactly the same
    // millisecond as the bound but an id above the captured tie-breaker.
    insert_attempt(
        &store,
        &SeedAttempt::new("same-99", "active", timestamp, timestamp).deadline(now_ms() + 3_600_000),
    )
    .await;

    let final_page = repository
        .teacher_attempts_page(
            TeacherAttemptsRequest::delta("2026-11-15T03:00:00.000Z", now_ms())
                .with_limit(5)
                .with_cursor(token),
        )
        .await
        .expect("final page");
    assert_eq!(final_page.completion, PageCompletion::Complete);
    assert!(!final_page
        .attempts
        .iter()
        .any(|attempt| attempt.id == "same-99"));
    let watermark = final_page.next_since.expect("watermark");
    assert_eq!(watermark, timestamp);

    // The inclusive delta lower bound re-delivers the shared millisecond, so
    // the equal-timestamp write is observed at least once.
    let next = repository
        .teacher_attempts_page(TeacherAttemptsRequest::delta(watermark, now_ms()).with_limit(50))
        .await
        .expect("next delta");
    assert!(next.attempts.iter().any(|attempt| attempt.id == "same-99"));
}

#[tokio::test]
async fn a_since_value_newer_than_the_newest_row_does_not_move_the_watermark_backwards() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    insert_attempt(
        &store,
        &SeedAttempt::new(
            "oldest",
            "active",
            "2026-11-15T04:00:00.000Z",
            "2026-11-15T04:00:00.000Z",
        )
        .deadline(now_ms() + 3_600_000),
    )
    .await;

    let repository = MonitoringRepository::new(store);
    let since = "2026-11-15T04:30:00.000Z";
    let page = repository
        .teacher_attempts_page(TeacherAttemptsRequest::delta(since, now_ms()))
        .await
        .expect("delta");
    assert!(page.attempts.is_empty());
    assert_eq!(page.completion, PageCompletion::Complete);
    assert_eq!(page.next_since.as_deref(), Some(since));
}

#[tokio::test]
async fn finished_rows_are_returned_in_delta_so_clients_can_remove_them() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let snapshot_time = "2026-11-15T04:00:00.000Z";
    insert_attempt(
        &store,
        &SeedAttempt::new("finishing", "active", snapshot_time, snapshot_time)
            .deadline(now_ms() + 3_600_000),
    )
    .await;

    let repository = MonitoringRepository::new(store.clone());
    let first = repository
        .teacher_attempts_page(
            TeacherAttemptsRequest::delta("2026-11-15T03:00:00.000Z", now_ms()).with_limit(10),
        )
        .await
        .expect("first delta");
    let watermark = first.next_since.expect("watermark");
    assert_eq!(first.attempts[0].status, AttemptStatus::Active);

    let finished_at = "2026-11-15T04:10:00.000Z";
    store
        .execute(
            "UPDATE attempts SET status = 'finished', ended_at = ?, exit_reason = 'Selesai', \
             updated_at = ? WHERE id = 'finishing'",
            &[
                SqlValue::Text(finished_at.to_owned()),
                SqlValue::Text(finished_at.to_owned()),
            ],
        )
        .await
        .expect("finish attempt");

    let next = repository
        .teacher_attempts_page(TeacherAttemptsRequest::delta(watermark, now_ms()))
        .await
        .expect("delta after finish");
    assert_eq!(next.attempts.len(), 1);
    assert_eq!(next.attempts[0].status, AttemptStatus::Finished);
    assert_eq!(next.attempts[0].ended_at.as_deref(), Some(finished_at));
}

#[tokio::test]
async fn reconnect_after_a_page_uses_the_opaque_cursor() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let transaction = store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin");
    for index in 0..220 {
        let seed = SeedAttempt::new(
            format!("reconnect-{index:03}"),
            "active",
            "2026-11-15T04:00:00.000Z",
            "2026-11-15T04:00:00.000Z",
        )
        .deadline(now_ms() + 3_600_000);
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    transaction.commit().await.expect("commit");

    // First "connection".
    let repository = MonitoringRepository::new(store.clone());
    let first = repository
        .teacher_attempts_page(
            TeacherAttemptsRequest::delta("2026-11-15T03:00:00.000Z", now_ms()).with_limit(100),
        )
        .await
        .expect("first page");
    let token = first.next_cursor.expect("cursor");

    // Reconnect with a fresh repository value, as a new request would.
    let reconnected = MonitoringRepository::new(store);
    let second = reconnected
        .teacher_attempts_page(
            TeacherAttemptsRequest::delta("2026-11-15T03:00:00.000Z", now_ms())
                .with_limit(100)
                .with_cursor(token),
        )
        .await
        .expect("continued page");
    assert_eq!(second.completion, PageCompletion::More);

    let mut ids: Vec<String> = first.attempts.iter().map(|a| a.id.clone()).collect();
    ids.extend(second.attempts.iter().map(|a| a.id.clone()));
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 200);
}

#[tokio::test]
async fn invalid_or_tampered_cursors_are_rejected() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let repository = MonitoringRepository::new(store);

    let error = repository
        .teacher_attempts_page(
            TeacherAttemptsRequest::delta("2026-11-15T03:00:00.000Z", now_ms())
                .with_cursor("not-a-valid-cursor"),
        )
        .await
        .expect_err("invalid cursor must fail");
    assert_eq!(error, MonitoringError::Cursor(CursorError::Malformed));

    let decoded = SnapshotCursor::initial(
        Listing::Delta,
        monitoring::cursor::CursorKey::Iso("2026-11-15T04:00:00.000Z".to_owned()),
        "~".to_owned(),
        Some(7),
        None,
        None,
        10,
        None,
    )
    .expect("valid cursor");
    let token = decoded.encode().expect("encode");
    let tampered = format!("{token}tampered");
    assert!(SnapshotCursor::decode(&tampered).is_err());
}

#[tokio::test]
async fn a_provably_regressed_insert_fails_closed_without_advancing() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let transaction = store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin");
    for index in 0..10 {
        let seed = SeedAttempt::new(
            format!("gap-{index:02}"),
            "active",
            "2026-11-15T04:00:00.000Z",
            "2026-11-15T04:00:00.000Z",
        )
        .deadline(now_ms() + 3_600_000);
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    transaction.commit().await.expect("commit");

    let repository = MonitoringRepository::new(store.clone());
    let first = repository
        .teacher_attempts_page(
            TeacherAttemptsRequest::delta("2026-11-15T03:00:00.000Z", now_ms()).with_limit(5),
        )
        .await
        .expect("first page");
    let token = first.next_cursor.expect("cursor");

    // New insert after the bound capture, but with a lower timestamp.
    let regressed = "2026-11-15T03:30:00.000Z";
    insert_attempt(
        &store,
        &SeedAttempt::new("regressed", "active", regressed, regressed)
            .deadline(now_ms() + 3_600_000),
    )
    .await;

    let final_page = repository
        .teacher_attempts_page(
            TeacherAttemptsRequest::delta("2026-11-15T03:00:00.000Z", now_ms())
                .with_limit(5)
                .with_cursor(token),
        )
        .await
        .expect("final page");

    assert_eq!(
        final_page.completion,
        PageCompletion::Gap(GapReason::InsertBelowWatermark)
    );
    assert!(
        final_page.next_since.is_none(),
        "a gap must never advance the permanent watermark"
    );
}

#[tokio::test]
async fn a_future_watermark_is_reported_as_a_gap() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let future = iso(now_ms() + 60_000);
    insert_attempt(
        &store,
        &SeedAttempt::new("future", "active", &future, &future).deadline(now_ms() + 3_600_000),
    )
    .await;

    let repository = MonitoringRepository::new(store);
    let page = repository
        .teacher_attempts_page(TeacherAttemptsRequest::delta(
            "2026-11-15T03:00:00.000Z",
            now_ms(),
        ))
        .await
        .expect("page");
    assert_eq!(
        page.completion,
        PageCompletion::Gap(GapReason::WatermarkInFuture)
    );
    assert!(page.next_since.is_none());
}

// ---------------------------------------------------------------------------
// Open monitoring and dashboard lists
// ---------------------------------------------------------------------------

#[tokio::test]
async fn open_monitoring_excludes_finished_and_old_expired_rows_and_sorts_by_deadline() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;

    insert_attempt(
        &store,
        &SeedAttempt::new("active-late", "active", NOW_ISO, NOW_ISO).deadline(now_ms() + 900_000),
    )
    .await;
    insert_attempt(
        &store,
        &SeedAttempt::new("active-early", "active", NOW_ISO, NOW_ISO).deadline(now_ms() + 100_000),
    )
    .await;
    insert_attempt(
        &store,
        &SeedAttempt::new("expired-recent", "expired", NOW_ISO, NOW_ISO)
            .deadline(now_ms() - 60_000)
            .ended(iso(now_ms() - 60_000)),
    )
    .await;
    insert_attempt(
        &store,
        &SeedAttempt::new("expired-old", "expired", NOW_ISO, NOW_ISO)
            .deadline(now_ms() - 13 * 3_600_000)
            .ended(iso(now_ms() - 13 * 3_600_000)),
    )
    .await;
    insert_attempt(
        &store,
        &SeedAttempt::new("finished", "finished", NOW_ISO, NOW_ISO)
            .deadline(now_ms() + 200_000)
            .ended(iso(now_ms() - 10_000)),
    )
    .await;

    let repository = MonitoringRepository::new(store);
    let open = repository.open_attempts(now_ms(), 500).await.expect("open");
    let ids: Vec<&str> = open.iter().map(|attempt| attempt.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["expired-recent", "active-early", "active-late"],
        "open list must be ordered by ascending deadline"
    );
    assert_eq!(open[0].status, AttemptStatus::Expired);
}

#[tokio::test]
async fn room_scoped_open_monitoring_matches_leading_zero_room_values() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;

    insert_attempt(
        &store,
        &SeedAttempt::new("legacy-room", "active", NOW_ISO, NOW_ISO).deadline(now_ms() + 100_000),
    )
    .await;
    insert_attempt(
        &store,
        &SeedAttempt::new("other-room", "active", NOW_ISO, NOW_ISO).deadline(now_ms() + 200_000),
    )
    .await;
    store
        .execute(
            "UPDATE attempts SET exam_room = '07' WHERE id = 'legacy-room'",
            &[],
        )
        .await
        .expect("store a pre-normalization room");
    store
        .execute(
            "UPDATE attempts SET exam_room = '8' WHERE id = 'other-room'",
            &[],
        )
        .await
        .expect("store another room");

    let repository = MonitoringRepository::new(store);
    let open = repository
        .open_attempts_in_room(now_ms(), 500, Some("7"))
        .await
        .expect("room-scoped open");
    let ids: Vec<&str> = open.iter().map(|attempt| attempt.id.as_str()).collect();
    assert_eq!(ids, vec!["legacy-room"]);
}

#[tokio::test]
async fn dashboard_active_and_attention_lists_follow_the_legacy_order() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;

    insert_attempt(
        &store,
        &SeedAttempt::new("steady", "active", NOW_ISO, NOW_ISO).deadline(now_ms() + 3_600_000),
    )
    .await;
    insert_attempt(
        &store,
        &SeedAttempt::new("stripes", "active", NOW_ISO, NOW_ISO)
            .deadline(now_ms() + 3_600_000)
            .strikes(2),
    )
    .await;
    insert_attempt(
        &store,
        &SeedAttempt::new("many-violations", "active", NOW_ISO, NOW_ISO)
            .deadline(now_ms() + 2_000_000)
            .violations(3),
    )
    .await;
    insert_attempt(
        &store,
        &SeedAttempt::new("nearly-done", "active", NOW_ISO, NOW_ISO).deadline(now_ms() + 60_000),
    )
    .await;
    insert_attempt(
        &store,
        &SeedAttempt::new("finished", "finished", NOW_ISO, NOW_ISO)
            .deadline(now_ms() + 10_000)
            .ended(iso(now_ms() - 5_000)),
    )
    .await;

    let repository = MonitoringRepository::new(store);
    let active = repository
        .dashboard_active_attempts(now_ms(), 8)
        .await
        .expect("active");
    let active_ids: Vec<&str> = active.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(
        active_ids,
        vec!["nearly-done", "many-violations", "steady", "stripes"]
    );

    let attention = repository
        .dashboard_attention_attempts(now_ms(), 8)
        .await
        .expect("attention");
    let attention_ids: Vec<&str> = attention.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(
        attention_ids,
        vec!["stripes", "many-violations", "nearly-done"]
    );
}

#[tokio::test]
async fn room_scoped_dashboard_lists_apply_the_limit_after_room_filtering() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;

    // Ten other-room attempts with earlier deadlines would occupy every slot if
    // the room filter were applied after the global LIMIT.
    for index in 0..10 {
        insert_attempt(
            &store,
            &SeedAttempt::new(format!("other-{index}"), "active", NOW_ISO, NOW_ISO)
                .deadline(now_ms() + 10_000 + index),
        )
        .await;
    }
    insert_attempt(
        &store,
        &SeedAttempt::new("mine", "active", NOW_ISO, NOW_ISO).deadline(now_ms() + 900_000),
    )
    .await;
    store
        .execute("UPDATE attempts SET exam_room = '7' WHERE id = 'mine'", &[])
        .await
        .expect("assign room 7");
    store
        .execute(
            "UPDATE attempts SET exam_room = '8' WHERE id LIKE 'other-%'",
            &[],
        )
        .await
        .expect("assign other room");

    let repository = MonitoringRepository::new(store);
    let active = repository
        .dashboard_active_attempts_in_room(now_ms(), 1, Some("7"))
        .await
        .expect("room-scoped active");
    let ids: Vec<&str> = active.iter().map(|attempt| attempt.id.as_str()).collect();
    assert_eq!(ids, vec!["mine"]);
}

#[tokio::test]
async fn recent_logs_are_newest_first_and_bounded() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    insert_log(&store, "log-old", "violation", "2026-11-15T03:00:00.000Z").await;
    insert_log(&store, "log-mid", "unlock", "2026-11-15T04:00:00.000Z").await;
    insert_log(&store, "log-new", "violation", "2026-11-15T05:00:00.000Z").await;

    let repository = MonitoringRepository::new(store);
    let logs = repository.recent_logs(2).await.expect("logs");
    let ids: Vec<&str> = logs.iter().map(|log| log.id.as_str()).collect();
    assert_eq!(ids, vec!["log-new", "log-mid"]);
    assert_eq!(logs[0].violation_type, "Alasan");
}

#[tokio::test]
async fn status_filter_is_applied_after_paging_without_skipping_rows() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let transaction = store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin");
    for index in 0..120 {
        let status = if index % 2 == 0 { "finished" } else { "active" };
        let seed = SeedAttempt::new(
            format!("filtered-{index:03}"),
            status,
            &iso(now_ms() - 100_000 + index * 1_000),
            NOW_ISO,
        )
        .deadline(now_ms() + 3_600_000);
        let seed = if status == "finished" {
            seed.ended(iso(now_ms() - 10_000))
        } else {
            seed
        };
        insert_attempt_in(Exec::Tx(&transaction), &seed).await;
    }
    transaction.commit().await.expect("commit");

    let repository = MonitoringRepository::new(store);
    let pages = drain(
        &repository,
        TeacherAttemptsRequest::full(now_ms())
            .with_limit(25)
            .with_status("finished"),
    )
    .await;

    let mut finished = Vec::new();
    for page in &pages {
        assert!(page.attempts.len() <= 25);
        finished.extend(page.attempts.iter().map(|a| a.id.clone()));
        assert!(page
            .attempts
            .iter()
            .all(|a| a.status == AttemptStatus::Finished));
    }
    finished.sort();
    finished.dedup();
    assert_eq!(finished.len(), 60, "every finished row must be reachable");
}
