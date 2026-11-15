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
        checksum_hex, embedded_migrations, run_migrations, Migration, MigrationError,
        MigrationReport,
    },
    SqlValue, Store,
};
use tempfile::TempDir;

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

#[tokio::test]
async fn empty_database_applies_committed_migrations() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();

    let report: MigrationReport = run_migrations(&store, migrations)
        .await
        .expect("apply migrations to empty database");

    assert_eq!(
        report.applied,
        vec![migrations[0].version.to_owned()],
        "the committed 0001 migration should be applied exactly once"
    );
    assert_eq!(report.already_applied, 0);

    for table in [
        "schema_migrations",
        "accounts",
        "exams",
        "attempts",
        "logs",
        "settings",
    ] {
        assert!(
            table_exists(&store, table).await,
            "expected table {table} after migration"
        );
    }
    assert_eq!(count_rows(&store, "schema_migrations").await, 1);
    assert_eq!(count_rows(&store, "accounts").await, 0);
    assert_eq!(count_rows(&store, "exams").await, 0);

    let row = store
        .query_one(
            "SELECT checksum FROM schema_migrations WHERE version = ?1",
            &[SqlValue::Text(migrations[0].version.to_owned())],
        )
        .await
        .expect("read checksum")
        .expect("ledger row");
    assert_eq!(
        row.text("checksum"),
        Some(checksum_hex(migrations[0].sql).as_str()),
        "ledger stores the checksum of the exact SQL file"
    );
}

#[tokio::test]
async fn second_apply_is_idempotent() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&dir).await;
    let migrations = embedded_migrations();

    let first = run_migrations(&store, migrations)
        .await
        .expect("first apply");
    assert_eq!(first.applied.len(), 1);
    let first_applied_at = applied_at(&store, migrations[0].version).await;

    let second = run_migrations(&store, migrations)
        .await
        .expect("second apply");

    assert!(second.applied.is_empty(), "nothing should be re-applied");
    assert_eq!(second.already_applied, 1);
    assert_eq!(count_rows(&store, "schema_migrations").await, 1);
    assert_eq!(
        applied_at(&store, migrations[0].version).await,
        first_applied_at,
        "re-running must not rewrite the applied_at timestamp"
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
    assert_eq!(count_rows(&store, "schema_migrations").await, 1);
    assert!(table_exists(&store, "accounts").await);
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
        1,
        "exactly one runner applies the migration"
    );
    assert_eq!(
        first.already_applied + second.already_applied,
        1,
        "the other runner observes it as already applied"
    );
    assert_eq!(count_rows(&first_store, "schema_migrations").await, 1);
    assert!(table_exists(&first_store, "accounts").await);
    assert!(table_exists(&second_store, "accounts").await);
}
