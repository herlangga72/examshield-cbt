//! Task B3: serialized SQL migration runner against the committed storage
//! adapter.
//!
//! These tests use only an isolated local libSQL file database compiled with
//! the `test-local` feature. They never read `.env`, connect to Turso, or touch
//! a deployed service.

#![cfg(feature = "test-local")]

use std::path::PathBuf;

use examshield_backend::storage::{
    migrate::{
        checksum_hex, embedded_migrations, run_migrations, split_statements, Migration,
        MigrationError, MigrationReport,
    },
    SqlValue, Store,
};
use tempfile::TempDir;

const RATE_LIMIT_SCHEMA_VERSION: &str = "0002_rate_limits";
const RATE_LIMIT_SCHEMA_SQL: &str = include_str!("../migrations/0002_rate_limits.sql");

fn database_path(dir: &TempDir) -> PathBuf {
    dir.path().join("migrations.db")
}

async fn open_store(dir: &TempDir) -> Store {
    Store::open_local(database_path(dir))
        .await
        .expect("open isolated local database")
}

async fn count_rows(store: &Store, table: &str) -> i64 {
    let row = store
        .query_one(&format!("SELECT count(*) AS total FROM \"{table}\""), &[])
        .await
        .expect("count rows")
        .expect("count row");
    row.integer("total").expect("integer count")
}

async fn table_exists(store: &Store, table: &str) -> bool {
    let row = store
        .query_one(
            "SELECT count(*) AS total FROM sqlite_master WHERE type = 'table' AND name = ?1",
            &[SqlValue::Text(table.to_owned())],
        )
        .await
        .expect("inspect sqlite_master")
        .expect("count row");
    row.integer("total").expect("integer count") > 0
}

async fn column_exists(store: &Store, table: &str, column: &str) -> bool {
    store
        .query(&format!("PRAGMA table_info(\"{table}\")"), &[])
        .await
        .expect("inspect table columns")
        .iter()
        .any(|row| row.text("name") == Some(column))
}

async fn applied_at(store: &Store, version: &str) -> String {
    store
        .query_one(
            "SELECT applied_at FROM schema_migrations WHERE version = ?1",
            &[SqlValue::Text(version.to_owned())],
        )
        .await
        .expect("read ledger")
        .expect("ledger row")
        .text("applied_at")
        .expect("applied_at text")
        .to_owned()
}

fn ledger_bootstrap_sql() -> &'static str {
    "CREATE TABLE schema_migrations (\n\
         version    TEXT PRIMARY KEY NOT NULL,\n\
         checksum   TEXT NOT NULL,\n\
         applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
     )"
}

#[test]
fn registered_migrations_match_committed_files() {
    let migrations = embedded_migrations();

    assert_eq!(
        migrations.len(),
        7,
        "all committed migrations are registered"
    );
    assert_eq!(migrations[0].version, "0001_initial");
    assert_eq!(migrations[1].version, "0002_rate_limits");
    assert_eq!(migrations[2].version, "0003_monitoring_revision");
    assert_eq!(migrations[3].version, "0004_nullable_legacy_logs");
    assert_eq!(migrations[4].version, "0005_exam_room");
    assert_eq!(migrations[5].version, "0006_supervision_policy");
    assert_eq!(migrations[6].version, "0007_log_exam_room");
    assert_eq!(
        migrations[1].version, RATE_LIMIT_SCHEMA_VERSION,
        "the registry key must match the rate-limit module"
    );
    assert_eq!(
        migrations[1].sql, RATE_LIMIT_SCHEMA_SQL,
        "the registry must compile the exact reviewed rate-limit SQL"
    );

    for migration in migrations {
        assert_eq!(checksum_hex(migration.sql).len(), 64);
    }
    assert!(migrations[0].sql.contains("CREATE TABLE schema_migrations"));
    assert!(migrations[1]
        .sql
        .contains("CREATE TABLE rate_limit_buckets"));
    assert!(migrations[1]
        .sql
        .contains("idx_rate_limit_buckets_window_end"));
    assert!(migrations[2]
        .sql
        .contains("CREATE TABLE monitoring_revision"));
    assert!(migrations[2].sql.contains("ADD COLUMN revision"));
    assert!(migrations[2].sql.contains("idx_attempts_revision_id"));
    assert!(migrations[3]
        .sql
        .contains("CREATE TABLE logs_0004_nullable"));
    assert!(migrations[3].sql.contains("attempt_id        TEXT CHECK"));
    assert!(migrations[3].sql.contains("logs_reject_update"));
    assert!(migrations[3].sql.contains("logs_reject_delete"));
    assert!(migrations[4].sql.contains("ADD COLUMN exam_room"));
    assert!(migrations[4].sql.contains("idx_attempts_exam_room_status"));
    assert!(migrations[6].sql.contains("ALTER TABLE logs"));
    assert!(migrations[6].sql.contains("ADD COLUMN exam_room"));
    assert!(migrations[6]
        .sql
        .contains("DROP TRIGGER logs_reject_update"));
    assert!(migrations[6]
        .sql
        .contains("idx_logs_exam_room_created_at_id"));
}

#[tokio::test]
async fn empty_database_applies_committed_migrations() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();
    let expected: Vec<String> = migrations
        .iter()
        .map(|migration| migration.version.to_owned())
        .collect();

    let report: MigrationReport = run_migrations(&store, migrations)
        .await
        .expect("apply migrations to empty database");

    assert_eq!(
        report.applied, expected,
        "every committed migration should be applied exactly once, in order"
    );
    assert_eq!(report.already_applied, 0);

    for table in [
        "schema_migrations",
        "accounts",
        "exams",
        "attempts",
        "logs",
        "settings",
        "rate_limit_buckets",
        "monitoring_revision",
    ] {
        assert!(
            table_exists(&store, table).await,
            "expected table {table} after migration"
        );
    }
    assert!(column_exists(&store, "attempts", "revision").await);
    assert!(column_exists(&store, "logs", "exam_room").await);
    assert_eq!(
        count_rows(&store, "schema_migrations").await,
        migrations.len() as i64
    );
    assert_eq!(count_rows(&store, "accounts").await, 0);
    assert_eq!(count_rows(&store, "exams").await, 0);
    assert_eq!(count_rows(&store, "rate_limit_buckets").await, 0);
    assert_eq!(count_rows(&store, "monitoring_revision").await, 1);

    for migration in migrations {
        let row = store
            .query_one(
                "SELECT checksum FROM schema_migrations WHERE version = ?1",
                &[SqlValue::Text(migration.version.to_owned())],
            )
            .await
            .expect("read checksum")
            .expect("ledger row");
        assert_eq!(
            row.text("checksum"),
            Some(checksum_hex(migration.sql).as_str()),
            "ledger stores the checksum of the exact SQL file"
        );
    }
}

#[tokio::test]
async fn upgrade_from_0001_applies_pending_migrations() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();

    let initial = run_migrations(&store, &migrations[..1])
        .await
        .expect("apply only the 0001 migration");
    assert_eq!(initial.applied, vec!["0001_initial".to_owned()]);
    assert_eq!(initial.already_applied, 0);
    assert!(!table_exists(&store, "rate_limit_buckets").await);
    assert!(!table_exists(&store, "monitoring_revision").await);
    assert!(!column_exists(&store, "attempts", "revision").await);

    let upgraded = run_migrations(&store, migrations)
        .await
        .expect("upgrade an existing 0001 database");

    assert_eq!(
        upgraded.applied,
        vec![
            "0002_rate_limits".to_owned(),
            "0003_monitoring_revision".to_owned(),
            "0004_nullable_legacy_logs".to_owned(),
            "0005_exam_room".to_owned(),
            "0006_supervision_policy".to_owned(),
            "0007_log_exam_room".to_owned(),
        ],
        "only the pending migrations are applied, in order"
    );
    assert_eq!(upgraded.already_applied, 1);
    assert!(table_exists(&store, "rate_limit_buckets").await);
    assert!(table_exists(&store, "monitoring_revision").await);
    assert!(column_exists(&store, "attempts", "revision").await);
    assert_eq!(
        count_rows(&store, "schema_migrations").await,
        migrations.len() as i64
    );

    for migration in migrations {
        let row = store
            .query_one(
                "SELECT checksum FROM schema_migrations WHERE version = ?1",
                &[SqlValue::Text(migration.version.to_owned())],
            )
            .await
            .expect("read checksum")
            .expect("ledger row");
        assert_eq!(
            row.text("checksum"),
            Some(checksum_hex(migration.sql).as_str())
        );
    }
}

#[tokio::test]
async fn upgrade_from_0002_applies_only_0003() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();

    run_migrations(&store, &migrations[..2])
        .await
        .expect("apply 0001 and 0002");
    assert!(table_exists(&store, "rate_limit_buckets").await);
    assert!(!table_exists(&store, "monitoring_revision").await);
    assert!(!column_exists(&store, "attempts", "revision").await);

    let upgraded = run_migrations(&store, migrations)
        .await
        .expect("upgrade an existing 0002 database");

    assert_eq!(
        upgraded.applied,
        vec![
            "0003_monitoring_revision".to_owned(),
            "0004_nullable_legacy_logs".to_owned(),
            "0005_exam_room".to_owned(),
            "0006_supervision_policy".to_owned(),
            "0007_log_exam_room".to_owned(),
        ]
    );
    assert_eq!(upgraded.already_applied, 2);
    assert!(table_exists(&store, "monitoring_revision").await);
    assert!(column_exists(&store, "attempts", "revision").await);
    assert_eq!(count_rows(&store, "monitoring_revision").await, 1);
    assert_eq!(
        count_rows(&store, "schema_migrations").await,
        migrations.len() as i64
    );
}

#[tokio::test]
async fn upgrade_from_0003_applies_only_0004_and_preserves_every_audit_field() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();

    run_migrations(&store, &migrations[..3])
        .await
        .expect("apply the pre-nullable-log schema");
    // A row written by the 0003 schema has both identifiers. The upgrade must
    // copy every column without rewriting it.
    store
        .execute(
            "INSERT INTO logs (\
                 id, attempt_id, kind, reason, total_violations, student_name, nisn, \
                 subject, \"timestamp\", created_at\
             ) VALUES (\
                 'legacy-existing', 'attempt-existing', 'unlock', 'Kode buka', 4, \
                 'Siti', '0012345678', 'Matematika', '15/11/2026, 07.00.00', \
                 '2025-01-01T00:00:00.000Z'\
             )",
            &[],
        )
        .await
        .expect("seed a pre-0004 audit row");

    let upgraded = run_migrations(&store, migrations)
        .await
        .expect("upgrade an existing 0003 database");

    assert_eq!(
        upgraded.applied,
        vec![
            "0004_nullable_legacy_logs".to_owned(),
            "0005_exam_room".to_owned(),
            "0006_supervision_policy".to_owned(),
            "0007_log_exam_room".to_owned(),
        ]
    );
    assert_eq!(upgraded.already_applied, 3);

    let preserved = store
        .query_one(
            "SELECT attempt_id, kind, reason, total_violations, student_name, nisn, \
                    subject, \"timestamp\", created_at \
             FROM logs WHERE id = 'legacy-existing'",
            &[],
        )
        .await
        .expect("read preserved audit row")
        .expect("preserved audit row");
    assert_eq!(preserved.text("attempt_id"), Some("attempt-existing"));
    assert_eq!(preserved.text("kind"), Some("unlock"));
    assert_eq!(preserved.text("reason"), Some("Kode buka"));
    assert_eq!(preserved.integer("total_violations"), Some(4));
    assert_eq!(preserved.text("student_name"), Some("Siti"));
    assert_eq!(preserved.text("nisn"), Some("0012345678"));
    assert_eq!(preserved.text("subject"), Some("Matematika"));
    assert_eq!(preserved.text("timestamp"), Some("15/11/2026, 07.00.00"));
    assert_eq!(
        preserved.text("created_at"),
        Some("2025-01-01T00:00:00.000Z")
    );

    // The production rehearsal shape: neither identifier was recorded. Both
    // stay NULL instead of being fabricated.
    store
        .execute(
            "INSERT INTO logs (\
                 id, reason, total_violations, student_name, nisn, subject, \
                 \"timestamp\", created_at\
             ) VALUES (\
                 'legacy-null', 'Pindah tab', 1, 'Budi', '0099999999', \
                 'Informatika', '15/11/2026, 08.00.00', \
                 '2025-01-02T00:00:00.000Z'\
             )",
            &[],
        )
        .await
        .expect("legacy audit row without identifiers is accepted");
    let legacy = store
        .query_one(
            "SELECT attempt_id, kind FROM logs WHERE id = 'legacy-null'",
            &[],
        )
        .await
        .expect("read legacy row")
        .expect("legacy row");
    assert_eq!(legacy.text("attempt_id"), None);
    assert_eq!(legacy.text("kind"), None);

    // Present values keep their constraints.
    assert!(store
        .execute(
            "INSERT INTO logs (id, attempt_id, reason, student_name, nisn, subject, \
                               \"timestamp\") \
             VALUES ('bad-attempt', '', 'x', 'Budi', '1', 'X', 'now')",
            &[],
        )
        .await
        .is_err());
    assert!(store
        .execute(
            "INSERT INTO logs (id, kind, reason, student_name, nisn, subject, \
                               \"timestamp\") \
             VALUES ('bad-kind', 'note', 'x', 'Budi', '1', 'X', 'now')",
            &[],
        )
        .await
        .is_err());

    // The rebuild must not weaken append-only integrity or the indexes.
    assert!(store
        .execute(
            "UPDATE logs SET reason = 'changed' WHERE id = 'legacy-null'",
            &[]
        )
        .await
        .is_err());
    assert!(store
        .execute("DELETE FROM logs WHERE id = 'legacy-null'", &[])
        .await
        .is_err());
    for trigger in ["logs_reject_update", "logs_reject_delete"] {
        let row = store
            .query_one(
                "SELECT count(*) AS total FROM sqlite_master \
                 WHERE type = 'trigger' AND name = ?1",
                &[SqlValue::Text(trigger.to_owned())],
            )
            .await
            .expect("inspect triggers")
            .expect("count row");
        assert_eq!(row.integer("total"), Some(1), "expected trigger {trigger}");
    }
    for index in [
        "idx_logs_created_at_id",
        "idx_logs_kind_created_at",
        "idx_logs_attempt_id_created_at",
        "idx_logs_exam_room_created_at_id",
    ] {
        let row = store
            .query_one(
                "SELECT count(*) AS total FROM sqlite_master \
                 WHERE type = 'index' AND name = ?1",
                &[SqlValue::Text(index.to_owned())],
            )
            .await
            .expect("inspect indexes")
            .expect("count row");
        assert_eq!(row.integer("total"), Some(1), "expected index {index}");
    }
}

#[tokio::test]
async fn log_room_backfill_normalizes_legacy_attempt_rooms() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();

    run_migrations(&store, &migrations[..6])
        .await
        .expect("apply the pre-room-log schema");
    for (id, room) in [("attempt-7", "07"), ("attempt-8", "8")] {
        store
            .execute(
                "INSERT INTO attempts (\
                     id, exam_id, subject, student_name, nisn, client_id, exam_room, \
                     status, started_at, deadline, last_resume_at\
                 ) VALUES (?1, 'exam-1', 'Matematika', 'Siti', ?1, 'device-12345', ?2, \
                           'active', '2026-11-15T00:00:00.000Z', 1, \
                           '2026-11-15T00:00:00.000Z')",
                &[
                    SqlValue::Text(id.to_owned()),
                    SqlValue::Text(room.to_owned()),
                ],
            )
            .await
            .expect("seed attempt");
    }
    for (id, attempt_id) in [
        ("log-room-7", Some("attempt-7")),
        ("log-room-8", Some("attempt-8")),
        ("log-legacy", None),
    ] {
        store
            .execute(
                "INSERT INTO logs (\
                     id, attempt_id, kind, reason, total_violations, student_name, \
                     nisn, subject, \"timestamp\", created_at\
                 ) VALUES (?1, ?2, 'violation', 'Pindah tab', 1, 'Siti', '1', \
                           'Matematika', '15/11/2026, 07.00.00', \
                           '2026-11-15T00:00:00.000Z')",
                &[
                    SqlValue::Text(id.to_owned()),
                    attempt_id
                        .map(|value| SqlValue::Text(value.to_owned()))
                        .unwrap_or(SqlValue::Null),
                ],
            )
            .await
            .expect("seed audit row");
    }

    let upgraded = run_migrations(&store, migrations)
        .await
        .expect("apply the room-log migration");
    assert_eq!(upgraded.applied, vec!["0007_log_exam_room".to_owned()]);

    for (id, expected) in [("log-room-7", "7"), ("log-room-8", "8"), ("log-legacy", "")] {
        let row = store
            .query_one(
                "SELECT exam_room FROM logs WHERE id = ?1",
                &[SqlValue::Text(id.to_owned())],
            )
            .await
            .expect("read room")
            .expect("log row");
        assert_eq!(row.text("exam_room"), Some(expected), "log {id}");
    }

    // The append-only guard is restored after the backfill.
    assert!(store
        .execute(
            "UPDATE logs SET exam_room = '8' WHERE id = 'log-room-7'",
            &[]
        )
        .await
        .is_err());
}

#[tokio::test]
async fn monitoring_revision_migration_is_locally_valid() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;

    let migration = &embedded_migrations()[2];
    let statements = split_statements(migration.sql)
        .expect("the committed monitoring revision SQL must split cleanly");
    assert_eq!(
        statements.len(),
        8,
        "expected ALTER, counter table, seed, four triggers, and index: {statements:#?}"
    );

    run_migrations(&store, embedded_migrations())
        .await
        .expect("apply committed migrations");

    assert!(column_exists(&store, "attempts", "revision").await);
    let counter = store
        .query_one("SELECT revision FROM monitoring_revision WHERE id = 1", &[])
        .await
        .expect("read revision counter")
        .expect("counter row");
    assert_eq!(counter.integer("revision"), Some(0));

    for trigger in [
        "attempts_assign_revision_after_insert",
        "attempts_reject_revision_edit",
        "attempts_assign_revision_after_update",
        "attempts_reject_delete",
    ] {
        let row = store
            .query_one(
                "SELECT count(*) AS total FROM sqlite_master \
                 WHERE type = 'trigger' AND name = ?1",
                &[SqlValue::Text(trigger.to_owned())],
            )
            .await
            .expect("inspect triggers")
            .expect("count row");
        assert_eq!(row.integer("total"), Some(1), "expected trigger {trigger}");
    }
}

#[tokio::test]
async fn nullable_legacy_logs_migration_is_locally_valid() {
    let migration = &embedded_migrations()[3];
    let statements =
        split_statements(migration.sql).expect("the committed nullable-log SQL must split cleanly");
    assert_eq!(
        statements.len(),
        9,
        "expected table rebuild, copy, drop, rename, three indexes, and two triggers: {statements:#?}"
    );
    assert!(statements[0].contains("CREATE TABLE logs_0004_nullable"));
    assert!(statements[1].contains("INSERT INTO logs_0004_nullable"));
    assert!(statements[2].contains("DROP TABLE logs"));
    assert!(statements[3].contains("ALTER TABLE logs_0004_nullable RENAME TO logs"));
}

#[tokio::test]
async fn ledger_must_remain_a_prefix_of_the_committed_set() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();
    run_migrations(&store, migrations)
        .await
        .expect("initial apply");

    store
        .execute(
            "DELETE FROM schema_migrations WHERE version = ?1",
            &[SqlValue::Text("0001_initial".to_owned())],
        )
        .await
        .expect("remove an earlier ledger row");

    let error = run_migrations(&store, migrations)
        .await
        .expect_err("a gapped ledger must fail closed");
    assert_eq!(
        error,
        MigrationError::LedgerOutOfOrder("0002_rate_limits".to_owned())
    );
    assert!(table_exists(&store, "rate_limit_buckets").await);
}

#[tokio::test]
async fn rate_limit_migration_is_locally_valid() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;

    let statements = split_statements(RATE_LIMIT_SCHEMA_SQL)
        .expect("the committed rate-limit SQL must split cleanly");
    assert_eq!(
        statements.len(),
        2,
        "expected the table and its index: {statements:#?}"
    );

    run_migrations(&store, embedded_migrations())
        .await
        .expect("apply committed migrations");

    let bucket_hash = "a".repeat(64);
    store
        .execute(
            "INSERT INTO rate_limit_buckets \
             (bucket_hash, window_start_ms, window_end_ms, hits, updated_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            &[
                SqlValue::Text(bucket_hash.clone()),
                SqlValue::Integer(1_700_000_000_000),
                SqlValue::Integer(1_700_000_600_000),
                SqlValue::Integer(1),
                SqlValue::Integer(1_700_000_000_000),
            ],
        )
        .await
        .expect("a well-formed bucket is accepted");

    let rejected = |hash: String, start: i64, end: i64| {
        let store = store.clone();
        async move {
            store
                .execute(
                    "INSERT INTO rate_limit_buckets \
                     (bucket_hash, window_start_ms, window_end_ms, hits, updated_at_ms) \
                     VALUES (?1, ?2, ?3, 1, ?2)",
                    &[
                        SqlValue::Text(hash),
                        SqlValue::Integer(start),
                        SqlValue::Integer(end),
                    ],
                )
                .await
        }
    };

    assert!(
        rejected("A".repeat(64), 1_700_000_000_000, 1_700_000_600_000)
            .await
            .is_err(),
        "uppercase digests are rejected by the CHECK constraint"
    );
    assert!(
        rejected("b".repeat(63), 1_700_000_000_000, 1_700_000_600_000)
            .await
            .is_err(),
        "short digests are rejected by the CHECK constraint"
    );
    assert!(
        rejected("c".repeat(64), 1_700_000_600_000, 1_700_000_600_000)
            .await
            .is_err(),
        "an empty window is rejected by the CHECK constraint"
    );
    assert_eq!(count_rows(&store, "rate_limit_buckets").await, 1);
}

#[tokio::test]
async fn second_apply_is_idempotent() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();

    let first = run_migrations(&store, migrations)
        .await
        .expect("first apply");
    assert_eq!(first.applied.len(), migrations.len());
    let first_applied_at = applied_at(&store, migrations[0].version).await;
    let last_applied_at = applied_at(&store, migrations[migrations.len() - 1].version).await;

    let second = run_migrations(&store, migrations)
        .await
        .expect("second apply");

    assert!(second.applied.is_empty(), "nothing should be re-applied");
    assert_eq!(second.already_applied, migrations.len());
    assert_eq!(
        count_rows(&store, "schema_migrations").await,
        migrations.len() as i64
    );
    assert_eq!(
        applied_at(&store, migrations[0].version).await,
        first_applied_at,
        "re-running must not rewrite the applied_at timestamp"
    );
    assert_eq!(
        applied_at(&store, migrations[migrations.len() - 1].version).await,
        last_applied_at,
        "the newest migration timestamp must also be preserved"
    );
}

#[tokio::test]
async fn checksum_mismatch_is_rejected_without_schema_changes() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();
    run_migrations(&store, migrations)
        .await
        .expect("initial apply");

    store
        .execute(
            "UPDATE schema_migrations SET checksum = ?1 WHERE version = ?2",
            &[
                SqlValue::Text("0".repeat(64)),
                SqlValue::Text(migrations[0].version.to_owned()),
            ],
        )
        .await
        .expect("tamper with ledger checksum");

    let error = run_migrations(&store, migrations)
        .await
        .expect_err("checksum mismatch must fail closed");
    assert_eq!(
        error,
        MigrationError::ChecksumMismatch(migrations[0].version.to_owned())
    );
    assert_eq!(
        count_rows(&store, "schema_migrations").await,
        migrations.len() as i64
    );
    assert!(table_exists(&store, "accounts").await);
}

#[tokio::test]
async fn supervision_policy_columns_default_to_the_former_constants() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    run_migrations(&store, embedded_migrations())
        .await
        .expect("apply every migration");

    for column in [
        "strikes_before_lockdown",
        "away_ignore_ms",
        "away_lock_ms",
        "max_violation_reason_length",
        "attempt_resume_grace_ms",
        "violation_dedupe_ms",
    ] {
        assert!(column_exists(&store, "settings", column).await, "{column}");
    }

    store
        .execute("INSERT INTO settings (id) VALUES ('portal')", &[])
        .await
        .expect("seed settings row");
    let row = store
        .query_one(
            "SELECT strikes_before_lockdown, away_ignore_ms, away_lock_ms, \
                    max_violation_reason_length, attempt_resume_grace_ms, violation_dedupe_ms \
             FROM settings WHERE id = 'portal'",
            &[],
        )
        .await
        .expect("read defaults")
        .expect("settings row");
    assert_eq!(row.integer("strikes_before_lockdown"), Some(3));
    assert_eq!(row.integer("away_ignore_ms"), Some(1_200));
    assert_eq!(row.integer("away_lock_ms"), Some(6_000));
    assert_eq!(row.integer("max_violation_reason_length"), Some(200));
    assert_eq!(row.integer("attempt_resume_grace_ms"), Some(1_500));
    assert_eq!(row.integer("violation_dedupe_ms"), Some(3_000));
}

#[tokio::test]
async fn modified_0002_content_with_same_version_is_rejected() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();
    run_migrations(&store, migrations)
        .await
        .expect("initial apply");

    let edited = [
        migrations[0],
        Migration {
            version: "0002_rate_limits",
            sql: "CREATE TABLE rate_limit_buckets (bucket_hash TEXT);\n-- edited after apply\n",
        },
        migrations[2],
        migrations[3],
        migrations[4],
        migrations[5],
        migrations[6],
    ];
    let error = run_migrations(&store, &edited)
        .await
        .expect_err("edited migration content must be rejected");
    assert_eq!(
        error,
        MigrationError::ChecksumMismatch("0002_rate_limits".to_owned())
    );
    assert!(table_exists(&store, "rate_limit_buckets").await);
}

#[tokio::test]
async fn modified_0003_content_with_same_version_is_rejected() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();
    run_migrations(&store, migrations)
        .await
        .expect("initial apply");

    let edited = [
        migrations[0],
        migrations[1],
        Migration {
            version: "0003_monitoring_revision",
            sql: "CREATE TABLE monitoring_revision (id INTEGER PRIMARY KEY);\n-- edited after apply\n",
        },
        migrations[3],
        migrations[4],
        migrations[5],
        migrations[6],
    ];
    let error = run_migrations(&store, &edited)
        .await
        .expect_err("edited migration content must be rejected");
    assert_eq!(
        error,
        MigrationError::ChecksumMismatch("0003_monitoring_revision".to_owned())
    );
    assert!(table_exists(&store, "monitoring_revision").await);
    assert!(column_exists(&store, "attempts", "revision").await);
}

#[tokio::test]
async fn modified_migration_content_with_same_version_is_rejected() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;

    let original = [Migration {
        version: "0001_test",
        sql: "CREATE TABLE schema_migrations (\n\
                  version TEXT PRIMARY KEY NOT NULL,\n\
                  checksum TEXT NOT NULL,\n\
                  applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
              )",
    }];
    run_migrations(&store, &original)
        .await
        .expect("apply original");

    let edited = [Migration {
        version: "0001_test",
        sql: "CREATE TABLE schema_migrations (\n\
                  version TEXT PRIMARY KEY NOT NULL,\n\
                  checksum TEXT NOT NULL,\n\
                  applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))\n\
              );\n-- edited after apply\n",
    }];
    let error = run_migrations(&store, &edited)
        .await
        .expect_err("edited migration content must be rejected");
    assert_eq!(
        error,
        MigrationError::ChecksumMismatch("0001_test".to_owned())
    );
}

#[tokio::test]
async fn failed_migration_rolls_back_every_statement() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;

    let migrations = [
        Migration {
            version: "0001_ledger",
            sql: ledger_bootstrap_sql(),
        },
        Migration {
            version: "0002_fails",
            sql: "CREATE TABLE rollback_partial (id TEXT NOT NULL);\n\
                  INSERT INTO table_that_does_not_exist (id) VALUES ('boom');",
        },
    ];

    let error = run_migrations(&store, &migrations)
        .await
        .expect_err("invalid migration must fail");
    assert!(
        matches!(error, MigrationError::Storage(_)),
        "expected a sanitized storage failure, got {error:?}"
    );

    assert!(
        !table_exists(&store, "schema_migrations").await,
        "the ledger created in the failed transaction must roll back"
    );
    assert!(
        !table_exists(&store, "rollback_partial").await,
        "statements before the failure must roll back"
    );
}

#[tokio::test]
async fn unmanaged_existing_schema_fails_closed() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    store
        .execute("CREATE TABLE rogue (id TEXT NOT NULL)", &[])
        .await
        .expect("create unmanaged table");

    let error = run_migrations(&store, embedded_migrations())
        .await
        .expect_err("unmanaged schema must fail closed");
    assert_eq!(error, MigrationError::UnmanagedSchema);
    assert!(table_exists(&store, "rogue").await);
    assert!(!table_exists(&store, "schema_migrations").await);
}

#[tokio::test]
async fn turso_internal_metadata_table_is_not_treated_as_unmanaged() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    // Hosted Turso/libSQL databases expose this engine bookkeeping table before
    // any application schema exists. It is not application-managed schema.
    store
        .execute(
            "CREATE TABLE __turso_internal_mvcc_meta (id INTEGER PRIMARY KEY)",
            &[],
        )
        .await
        .expect("create Turso internal metadata table");

    let report = run_migrations(&store, embedded_migrations())
        .await
        .expect("proven Turso system table must not block migrations");

    assert_eq!(report.applied.len(), embedded_migrations().len());
    assert!(table_exists(&store, "accounts").await);
    assert!(table_exists(&store, "__turso_internal_mvcc_meta").await);
}

#[tokio::test]
async fn unproven_turso_internal_like_table_still_fails_closed() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    store
        .execute(
            "CREATE TABLE __turso_internal_unproven (id TEXT NOT NULL)",
            &[],
        )
        .await
        .expect("create unknown internal-like table");

    let error = run_migrations(&store, embedded_migrations())
        .await
        .expect_err("only exact, proven system tables may be ignored");
    assert_eq!(error, MigrationError::UnmanagedSchema);
    assert!(!table_exists(&store, "schema_migrations").await);
}

#[tokio::test]
async fn turso_internal_metadata_does_not_mask_application_tables() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    store
        .execute(
            "CREATE TABLE __turso_internal_mvcc_meta (id INTEGER PRIMARY KEY)",
            &[],
        )
        .await
        .expect("create Turso internal metadata table");
    store
        .execute("CREATE TABLE rogue (id TEXT NOT NULL)", &[])
        .await
        .expect("create unmanaged application table");

    let error = run_migrations(&store, embedded_migrations())
        .await
        .expect_err("an unmanaged application table must still fail closed");
    assert_eq!(error, MigrationError::UnmanagedSchema);
    assert!(table_exists(&store, "rogue").await);
    assert!(!table_exists(&store, "schema_migrations").await);
}

#[tokio::test]
async fn unknown_applied_migration_is_rejected() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    run_migrations(&store, embedded_migrations())
        .await
        .expect("initial apply");

    store
        .execute(
            "INSERT INTO schema_migrations (version, checksum) VALUES (?1, ?2)",
            &[
                SqlValue::Text("9999_unknown".to_owned()),
                SqlValue::Text("deadbeef".to_owned()),
            ],
        )
        .await
        .expect("insert unknown ledger row");

    let error = run_migrations(&store, embedded_migrations())
        .await
        .expect_err("unknown applied migration must fail closed");
    assert_eq!(
        error,
        MigrationError::UnknownAppliedMigration("9999_unknown".to_owned())
    );
}

#[tokio::test]
async fn invalid_migration_definitions_are_rejected() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;

    let out_of_order = [
        Migration {
            version: "0002_second",
            sql: "CREATE TABLE second (id TEXT)",
        },
        Migration {
            version: "0001_first",
            sql: "CREATE TABLE first (id TEXT)",
        },
    ];
    let error = run_migrations(&store, &out_of_order)
        .await
        .expect_err("out of order migrations must be rejected");
    assert!(matches!(error, MigrationError::OutOfOrderMigrations(_)));

    let duplicate = [
        Migration {
            version: "0001_same",
            sql: "CREATE TABLE one (id TEXT)",
        },
        Migration {
            version: "0001_same",
            sql: "CREATE TABLE two (id TEXT)",
        },
    ];
    let error = run_migrations(&store, &duplicate)
        .await
        .expect_err("duplicate versions must be rejected");
    assert_eq!(
        error,
        MigrationError::DuplicateVersion("0001_same".to_owned())
    );

    assert!(!table_exists(&store, "first").await);
    assert!(!table_exists(&store, "second").await);
}

#[tokio::test]
async fn concurrent_runners_apply_migrations_exactly_once() {
    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir);
    let first_store = Store::open_local(&path).await.expect("first connection");
    let second_store = Store::open_local(&path).await.expect("second connection");
    let migrations = embedded_migrations();

    let (first, second) = tokio::join!(
        run_migrations(&first_store, migrations),
        run_migrations(&second_store, migrations)
    );
    let first = first.expect("first runner");
    let second = second.expect("second runner");

    assert_eq!(
        first.applied.len() + second.applied.len(),
        migrations.len(),
        "exactly one runner applies the pending migrations"
    );
    assert_eq!(
        first.already_applied + second.already_applied,
        migrations.len(),
        "the other runner observes them as already applied"
    );
    assert_eq!(
        count_rows(&first_store, "schema_migrations").await,
        migrations.len() as i64
    );
    for table in ["accounts", "rate_limit_buckets", "monitoring_revision"] {
        assert!(table_exists(&first_store, table).await);
        assert!(table_exists(&second_store, table).await);
    }
    assert!(column_exists(&first_store, "attempts", "revision").await);
    assert!(column_exists(&second_store, "attempts", "revision").await);
}
