//! Task E1 follow-up: monotonic revision safety for the monitoring delta feed.
//!
//! The committed monitoring query layer keys its delta on the application
//! supplied `updated_at` wall clock. A row updated after a watermark was
//! captured with an equal or earlier clock is therefore invisible to that feed.
//! These tests exercise the additive `0003_monitoring_revision` migration and
//! the revision-based query module:
//!
//! - equal wall-clock updates keep advancing the revision watermark;
//! - a regressed wall-clock update is still delivered by the next delta;
//! - a truncated page never advances the permanent revision watermark;
//! - writes captured after the snapshot bound arrive in the next delta even
//!   when their wall clock regressed;
//! - attempt rows cannot be hard-deleted, so a stale row cannot disappear
//!   without a visible change;
//! - status filtering keeps the legacy effective-status behavior.
//!
//! Every test uses an isolated local libSQL file database. Nothing reads
//! `.env`, connects to Turso, or targets a deployed service. The production
//! module source is loaded with `#[path]` because the migration registry and
//! `monitoring/mod.rs` wiring are owned by separate review steps.

#![cfg(feature = "test-local")]

pub use examshield_backend::{attempts, storage};

// Only the transport-free monitoring submodules are needed here. Including the
// complete `monitoring/mod.rs` would also compile the HTTP handlers, which are
// wired separately.
#[path = "support/monitoring_shim.rs"]
mod monitoring;

#[path = "../src/monitoring/query.rs"]
#[allow(dead_code)]
mod query;

use std::path::{Path, PathBuf};

use monitoring::cursor::CursorError;
use monitoring::repository::{
    MonitoringError, MonitoringRepository, PageCompletion, PageMode, TeacherAttemptsRequest,
};
use monitoring::time::parse_utc_iso;
use query::{RevisionRepository, RevisionRequest};
use storage::{
    migrate::{embedded_migrations, run_migrations, split_statements, Migration},
    run_embedded_migrations, SqlValue, Store,
};
use tempfile::TempDir;

const NOW_ISO: &str = "2026-11-15T05:00:00.000Z";
/// A wall clock clearly above the regressed values used below.
const LATER_ISO: &str = "2026-11-15T04:00:00.000Z";
const REGRESSED_ISO: &str = "2026-11-15T03:00:00.000Z";

fn now_ms() -> i64 {
    parse_utc_iso(NOW_ISO).expect("fixed test clock")
}

fn database_path(dir: &TempDir) -> PathBuf {
    dir.path().join("monitoring-revision.db")
}

async fn migrated_store(path: &Path) -> Store {
    let store = store_with_embedded_migrations_only(path).await;
    // The migration registry is owned by a separate integration step, so this
    // test applies the reviewed 0003 SQL exactly as the runner will.
    apply_revision_migration(&store).await;
    store
}

async fn store_with_embedded_migrations_only(path: &Path) -> Store {
    let store = Store::open_local(path)
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");
    store
}

async fn apply_revision_migration(store: &Store) {
    for statement in split_statements(query::SCHEMA_SQL).expect("split revision migration") {
        store
            .execute(&statement, &[])
            .await
            .expect("apply revision migration");
    }
}

async fn insert_attempt(store: &Store, id: &str, updated_at: &str, deadline: i64, violations: i64) {
    store
        .execute(
            "INSERT INTO attempts (\
                id, exam_id, subject, student_name, nisn, client_id, status, started_at, \
                deadline, violations, strikes, unlock_count, resume_count, extension_count, \
                extended_ms, last_resume_at, ended_at, exit_reason, created_at, updated_at\
             ) VALUES (?, 'exam-1', 'Matematika', 'Siti Aminah', ?, ?, 'active', ?, ?, ?, 0, \
                       0, 0, 0, 0, ?, NULL, NULL, ?, ?)",
            &[
                SqlValue::Text(id.to_owned()),
                SqlValue::Text(format!("nisn-{id}")),
                SqlValue::Text(format!("device-{id}")),
                SqlValue::Text(updated_at.to_owned()),
                SqlValue::Integer(deadline),
                SqlValue::Integer(violations),
                SqlValue::Text(updated_at.to_owned()),
                SqlValue::Text(updated_at.to_owned()),
                SqlValue::Text(updated_at.to_owned()),
            ],
        )
        .await
        .expect("insert attempt");
}

async fn update_attempt(store: &Store, id: &str, violations: i64, updated_at: &str) {
    store
        .execute(
            "UPDATE attempts SET violations = ?, updated_at = ? WHERE id = ?",
            &[
                SqlValue::Integer(violations),
                SqlValue::Text(updated_at.to_owned()),
                SqlValue::Text(id.to_owned()),
            ],
        )
        .await
        .expect("update attempt");
}

async fn revision_of(store: &Store, id: &str) -> i64 {
    store
        .query_one(
            "SELECT revision FROM attempts WHERE id = ?",
            &[SqlValue::Text(id.to_owned())],
        )
        .await
        .expect("read revision")
        .expect("attempt row")
        .integer("revision")
        .expect("revision integer")
}

async fn drain(
    repository: &RevisionRepository,
    mut request: RevisionRequest,
) -> Vec<query::RevisionPage> {
    let mut pages = Vec::new();
    loop {
        let page = repository
            .revision_page(request.clone())
            .await
            .expect("read revision page");
        let next = page.next_cursor.clone();
        let done = !matches!(page.completion, PageCompletion::More);
        pages.push(page);
        match next {
            Some(cursor) if !done => {
                request.cursor = Some(cursor);
                request.after_revision = None;
            }
            _ => break,
        }
    }
    pages
}

#[tokio::test]
async fn equal_wall_clock_updates_keep_advancing_the_revision_watermark() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    insert_attempt(&store, "same-clock", LATER_ISO, now_ms() + 3_600_000, 0).await;

    let repository = RevisionRepository::new(store.clone());
    let snapshot = repository
        .revision_page(RevisionRequest::full(now_ms()))
        .await
        .expect("full snapshot");
    assert_eq!(snapshot.mode, PageMode::Full);
    assert_eq!(snapshot.completion, PageCompletion::Complete);
    let watermark = snapshot.next_revision.expect("snapshot watermark");
    assert_eq!(watermark, 1);

    // First change: same wall-clock millisecond as the captured snapshot.
    update_attempt(&store, "same-clock", 1, LATER_ISO).await;
    let first = repository
        .revision_page(RevisionRequest::delta(watermark, now_ms()))
        .await
        .expect("first delta");
    assert_eq!(first.mode, PageMode::Delta);
    assert_eq!(first.attempts.len(), 1);
    assert_eq!(first.attempts[0].violations, 1);
    assert_eq!(first.next_revision, Some(2));

    // Second change at the exact same wall clock must not be coalesced away.
    update_attempt(&store, "same-clock", 2, LATER_ISO).await;
    let second = repository
        .revision_page(RevisionRequest::delta(2, now_ms()))
        .await
        .expect("second delta");
    assert_eq!(second.attempts.len(), 1);
    assert_eq!(second.attempts[0].violations, 2);
    assert_eq!(second.next_revision, Some(3));
}

#[tokio::test]
async fn a_regressed_wall_clock_update_is_visible_while_the_wall_clock_feed_misses_it() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    insert_attempt(&store, "regressed", LATER_ISO, now_ms() + 3_600_000, 0).await;

    let repository = RevisionRepository::new(store.clone());
    let snapshot = repository
        .revision_page(RevisionRequest::full(now_ms()))
        .await
        .expect("full snapshot");
    let watermark = snapshot.next_revision.expect("snapshot watermark");
    assert_eq!(watermark, 1);

    // The host clock moves backwards before the next accepted mutation.
    update_attempt(&store, "regressed", 4, REGRESSED_ISO).await;

    // The legacy wall-clock delta compares `updated_at` and cannot see it.
    let legacy = MonitoringRepository::new(store.clone())
        .teacher_attempts_page(TeacherAttemptsRequest::delta(LATER_ISO, now_ms()))
        .await
        .expect("legacy delta");
    assert!(
        legacy.attempts.is_empty(),
        "the wall-clock delta is expected to miss a regressed update"
    );

    // The revision feed is based on the assigned write order, not the clock.
    let delta = repository
        .revision_page(RevisionRequest::delta(watermark, now_ms()))
        .await
        .expect("revision delta");
    assert_eq!(delta.attempts.len(), 1);
    assert_eq!(delta.attempts[0].id, "regressed");
    assert_eq!(delta.attempts[0].violations, 4);
    assert_eq!(delta.attempts[0].updated_at, REGRESSED_ISO);
    assert_eq!(delta.next_revision, Some(2));
}

#[tokio::test]
async fn a_truncated_page_never_advances_the_revision_watermark() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    for index in 0..12 {
        insert_attempt(
            &store,
            &format!("snapshot-{index:02}"),
            LATER_ISO,
            now_ms() + 3_600_000 + index,
            0,
        )
        .await;
    }

    let repository = RevisionRepository::new(store.clone());
    let pages = drain(&repository, RevisionRequest::full(now_ms()).with_limit(5)).await;

    assert!(pages.len() >= 3);
    for page in &pages[..pages.len() - 1] {
        assert_eq!(page.completion, PageCompletion::More);
        assert!(page.next_cursor.is_some());
        assert!(
            page.next_revision.is_none(),
            "a truncated page must not expose a permanent watermark"
        );
    }

    let mut ids = Vec::new();
    for page in &pages {
        ids.extend(page.attempts.iter().map(|attempt| attempt.id.clone()));
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 12);
    let final_page = pages.last().expect("final page");
    assert_eq!(final_page.completion, PageCompletion::Complete);
    assert_eq!(final_page.next_revision, Some(12));
}

#[tokio::test]
async fn a_delta_spanning_several_pages_advances_only_after_the_bound_is_drained() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    insert_attempt(&store, "seed", LATER_ISO, now_ms() + 3_600_000, 0).await;

    let repository = RevisionRepository::new(store.clone());
    let snapshot = repository
        .revision_page(RevisionRequest::full(now_ms()))
        .await
        .expect("full snapshot");
    let watermark = snapshot.next_revision.expect("watermark");

    for index in 0..7 {
        insert_attempt(
            &store,
            &format!("later-{index:02}"),
            REGRESSED_ISO,
            now_ms() + 7_200_000 + index,
            1,
        )
        .await;
    }

    let pages = drain(
        &repository,
        RevisionRequest::delta(watermark, now_ms()).with_limit(3),
    )
    .await;
    assert_eq!(pages.len(), 3);
    for page in &pages[..2] {
        assert_eq!(page.completion, PageCompletion::More);
        assert!(page.next_revision.is_none());
        assert!(page.next_cursor.is_some());
    }

    let mut ids = Vec::new();
    for page in &pages {
        ids.extend(page.attempts.iter().map(|attempt| attempt.id.clone()));
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 7);
    assert_eq!(pages.last().expect("last").next_revision, Some(8));
}

#[tokio::test]
async fn a_regressed_insert_after_the_capture_arrives_in_the_next_delta() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    for index in 0..10 {
        insert_attempt(
            &store,
            &format!("before-{index:02}"),
            LATER_ISO,
            now_ms() + 3_600_000 + index,
            0,
        )
        .await;
    }

    let repository = RevisionRepository::new(store.clone());
    let first = repository
        .revision_page(RevisionRequest::full(now_ms()).with_limit(5))
        .await
        .expect("first snapshot page");
    assert_eq!(first.completion, PageCompletion::More);

    // Written after the upper bound was captured, with an earlier wall clock.
    insert_attempt(
        &store,
        "late-regressed",
        REGRESSED_ISO,
        now_ms() + 7_200_000,
        2,
    )
    .await;

    let mut cursor = first.next_cursor.clone();
    let mut seen: Vec<String> = first.attempts.iter().map(|a| a.id.clone()).collect();
    let mut final_page = None;
    while let Some(token) = cursor {
        let page = repository
            .revision_page(
                RevisionRequest::full(now_ms())
                    .with_limit(5)
                    .with_cursor(token),
            )
            .await
            .expect("continuation page");
        seen.extend(page.attempts.iter().map(|a| a.id.clone()));
        cursor = page.next_cursor.clone();
        final_page = Some(page);
    }
    let final_page = final_page.expect("final page");
    assert_eq!(final_page.completion, PageCompletion::Complete);
    assert!(!seen.iter().any(|id| id == "late-regressed"));
    let watermark = final_page.next_revision.expect("watermark");
    assert_eq!(watermark, 10);

    let delta = repository
        .revision_page(RevisionRequest::delta(watermark, now_ms()))
        .await
        .expect("next delta");
    let late = delta
        .attempts
        .iter()
        .find(|attempt| attempt.id == "late-regressed")
        .expect("the late regressed insert must arrive");
    assert_eq!(late.updated_at, REGRESSED_ISO);
    assert_eq!(delta.next_revision, Some(11));
}

#[tokio::test]
async fn attempts_cannot_be_hard_deleted_so_a_watermark_cannot_lose_a_row() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    insert_attempt(&store, "retained", LATER_ISO, now_ms() + 3_600_000, 0).await;
    let revision = revision_of(&store, "retained").await;

    let result = store
        .execute(
            "DELETE FROM attempts WHERE id = ?",
            &[SqlValue::Text("retained".to_owned())],
        )
        .await;
    assert!(result.is_err(), "attempt deletion must be rejected");

    let row = store
        .query_one("SELECT revision FROM attempts WHERE id = 'retained'", &[])
        .await
        .expect("read retained row")
        .expect("attempt remains");
    assert_eq!(row.integer("revision"), Some(revision));
}

#[tokio::test]
async fn status_filter_keeps_legacy_effective_expiry_semantics() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    // Stored as active, but the deadline has passed, so the legacy projection
    // reports expired.
    insert_attempt(&store, "past-deadline", LATER_ISO, now_ms() - 1_000, 0).await;
    insert_attempt(&store, "still-active", LATER_ISO, now_ms() + 3_600_000, 0).await;

    let repository = RevisionRepository::new(store);
    let page = repository
        .revision_page(RevisionRequest::full(now_ms()).with_status("expired"))
        .await
        .expect("status-filtered page");
    let ids: Vec<&str> = page
        .attempts
        .iter()
        .map(|attempt| attempt.id.as_str())
        .collect();
    assert_eq!(ids, vec!["past-deadline"]);
    assert_eq!(page.attempts[0].remaining_seconds, 0);
}

#[tokio::test]
async fn invalid_revisions_and_cursors_are_rejected() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let repository = RevisionRepository::new(store);

    let error = repository
        .revision_page(RevisionRequest::delta(-2, now_ms()))
        .await
        .expect_err("negative revision must fail");
    assert_eq!(
        error,
        MonitoringError::Cursor(CursorError::InvalidLowerBound)
    );

    let error = repository
        .revision_page(RevisionRequest::full(now_ms()).with_cursor("not-a-cursor"))
        .await
        .expect_err("malformed cursor must fail");
    assert_eq!(error, MonitoringError::Cursor(CursorError::Malformed));

    // The legacy deadline-ordered open listing is not a revision mode.
    let error = repository
        .revision_page(RevisionRequest::full(now_ms()).with_status("open"))
        .await
        .expect_err("open listing must stay on the existing query");
    assert_eq!(error, MonitoringError::Cursor(CursorError::InvalidStatus));
}

#[tokio::test]
async fn an_empty_database_returns_a_zero_watermark_without_a_cursor() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    let repository = RevisionRepository::new(store);

    let page = repository
        .revision_page(RevisionRequest::full(now_ms()))
        .await
        .expect("empty snapshot");
    assert!(page.attempts.is_empty());
    assert_eq!(page.completion, PageCompletion::Complete);
    assert!(page.next_cursor.is_none());
    assert_eq!(page.next_revision, Some(0));

    let delta = repository
        .revision_page(RevisionRequest::delta(0, now_ms()))
        .await
        .expect("empty delta");
    assert!(delta.attempts.is_empty());
    assert_eq!(delta.next_revision, Some(0));
}

#[tokio::test]
async fn the_migration_assigns_a_strictly_increasing_revision_to_every_write() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;

    insert_attempt(&store, "first", LATER_ISO, now_ms() + 3_600_000, 0).await;
    insert_attempt(&store, "second", REGRESSED_ISO, now_ms() + 3_600_000, 0).await;
    assert_eq!(revision_of(&store, "first").await, 1);
    assert_eq!(revision_of(&store, "second").await, 2);

    // An update, including one that regresses the wall clock, gets a new
    // revision above both inserts.
    update_attempt(&store, "first", 1, REGRESSED_ISO).await;
    assert_eq!(revision_of(&store, "first").await, 3);
    assert_eq!(revision_of(&store, "second").await, 2);

    // Direct edits to the trigger-owned column are rejected, so a later
    // assignment can never look older than an existing revision.
    let edit = store
        .execute(
            "UPDATE attempts SET revision = 1000 WHERE id = 'second'",
            &[],
        )
        .await;
    assert!(edit.is_err(), "direct revision edits must be rejected");
    assert_eq!(revision_of(&store, "second").await, 2);

    update_attempt(&store, "first", 2, LATER_ISO).await;
    assert_eq!(revision_of(&store, "first").await, 4);
    assert_eq!(revision_of(&store, "second").await, 2);

    let mut rows = store
        .query("SELECT revision FROM attempts ORDER BY revision", &[])
        .await
        .expect("read revisions");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.remove(0).integer("revision"), Some(2));
    assert_eq!(rows.remove(0).integer("revision"), Some(4));
}

#[tokio::test]
async fn an_existing_database_upgrades_without_losing_rows_or_future_changes() {
    let dir = TempDir::new().expect("temp dir");
    let store = store_with_embedded_migrations_only(&database_path(&dir)).await;

    // Rows written by the pre-revision code.
    for index in 0..3 {
        insert_attempt(
            &store,
            &format!("legacy-{index}"),
            LATER_ISO,
            now_ms() + 3_600_000 + index,
            0,
        )
        .await;
    }

    apply_revision_migration(&store).await;
    for index in 0..3 {
        assert_eq!(revision_of(&store, &format!("legacy-{index}")).await, 0);
    }

    let repository = RevisionRepository::new(store.clone());
    let snapshot = repository
        .revision_page(RevisionRequest::full(now_ms()))
        .await
        .expect("upgraded snapshot");
    assert_eq!(snapshot.attempts.len(), 3);
    assert_eq!(snapshot.completion, PageCompletion::Complete);
    assert_eq!(snapshot.next_revision, Some(0));

    // The first write after the upgrade receives a revision above every legacy
    // row, so a delta from 0 observes it.
    update_attempt(&store, "legacy-1", 1, REGRESSED_ISO).await;
    assert_eq!(revision_of(&store, "legacy-1").await, 1);
    let delta = repository
        .revision_page(RevisionRequest::delta(0, now_ms()))
        .await
        .expect("post-upgrade delta");
    assert_eq!(delta.attempts.len(), 1);
    assert_eq!(delta.attempts[0].id, "legacy-1");
    assert_eq!(delta.next_revision, Some(1));
}

#[tokio::test]
async fn the_real_migration_runner_applies_the_revision_migration() {
    let dir = TempDir::new().expect("temp dir");
    let store = Store::open_local(database_path(&dir))
        .await
        .expect("open isolated local database");

    let mut migrations = embedded_migrations().to_vec();
    migrations.push(Migration {
        version: query::SCHEMA_VERSION,
        sql: query::SCHEMA_SQL,
    });

    let report = run_migrations(&store, &migrations)
        .await
        .expect("apply migration set including 0003");
    assert_eq!(
        report.applied.last().map(String::as_str),
        Some(query::SCHEMA_VERSION)
    );

    insert_attempt(&store, "after-runner", LATER_ISO, now_ms() + 3_600_000, 0).await;
    assert_eq!(revision_of(&store, "after-runner").await, 1);

    let ledger = store
        .query_one(
            "SELECT checksum FROM schema_migrations WHERE version = ?",
            &[SqlValue::Text(query::SCHEMA_VERSION.to_owned())],
        )
        .await
        .expect("read ledger")
        .expect("revision migration recorded");
    assert_eq!(ledger.text("checksum").map(str::len), Some(64));
}

#[tokio::test]
async fn the_counter_migration_is_idempotently_described_and_seeded() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&database_path(&dir)).await;
    assert_eq!(query::SCHEMA_VERSION, "0003_monitoring_revision");

    let row = store
        .query_one("SELECT revision FROM monitoring_revision WHERE id = 1", &[])
        .await
        .expect("read counter")
        .expect("counter row");
    assert_eq!(row.integer("revision"), Some(0));

    // Re-applying the schema fails loudly instead of silently resetting the
    // counter, because the migration runner records applied versions.
    let statements = split_statements(query::SCHEMA_SQL).expect("split");
    let reapply = store.execute(&statements[0], &[]).await;
    assert!(
        reapply.is_err(),
        "the SQL file is applied once, through the migration ledger"
    );
}
