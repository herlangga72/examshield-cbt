//! Task B2: Turso/libSQL client and transaction compatibility spike.
//!
//! The default suite runs against an isolated local libSQL file database. It
//! verifies the storage adapter contract only; it does not prove that Turso's
//! hosted service has equivalent behaviour.
//!
//! The `#[ignore]`d remote suite writes a uniquely named table to a test-only
//! database. It refuses to run without explicit confirmation, refuses the
//! configured production URL, and drops only the table it created. It is
//! intentionally not run by ordinary `cargo test`.
//!
//! Required remote variables (names only; values are never printed):
//! - `TURSO_TEST_DATABASE_URL`
//! - `TURSO_TEST_AUTH_TOKEN`
//! - `TURSO_TEST_CONFIRM_SINGAPORE=1`

#![cfg(feature = "test-local")]

use std::{
    panic::{resume_unwind, AssertUnwindSafe},
    time::{SystemTime, UNIX_EPOCH},
};

use examshield_backend::{
    config::SecretString,
    storage::{Row, SqlValue, StorageError, Store, TransactionMode},
};
use futures_util::FutureExt;
use tempfile::TempDir;

const TABLE_PREFIX: &str = "b2_turso_spike_";
const ROW_ID: &str = "attempt-1";

fn unique_table_name() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_nanos();
    format!("{TABLE_PREFIX}{}_{}", std::process::id(), nanos)
}

/// The cleanup guard must never be able to drop a table it did not create.
fn is_safe_test_table_name(name: &str) -> bool {
    name.starts_with(TABLE_PREFIX)
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn create_table_sql(table: &str) -> String {
    assert!(
        is_safe_test_table_name(table),
        "refusing to build SQL for an unsafe table name"
    );
    format!(
        r#"CREATE TABLE "{table}" (
            id TEXT PRIMARY KEY NOT NULL,
            state TEXT NOT NULL,
            version INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        )"#
    )
}

fn create_index_sql(table: &str) -> String {
    assert!(is_safe_test_table_name(table));
    format!(r#"CREATE INDEX "{table}_state_idx" ON "{table}" (state, updated_at, id)"#)
}

fn drop_table_sql(table: &str) -> String {
    assert!(
        is_safe_test_table_name(table),
        "refusing to drop an unsafe table name"
    );
    format!(r#"DROP TABLE IF EXISTS "{table}""#)
}

fn insert_sql(table: &str) -> String {
    assert!(is_safe_test_table_name(table));
    format!(r#"INSERT INTO "{table}" (id, state, version, updated_at) VALUES (?1, ?2, ?3, ?4)"#)
}

fn select_by_state_and_id_sql(table: &str) -> String {
    assert!(is_safe_test_table_name(table));
    format!(r#"SELECT id, state, version, updated_at FROM "{table}" WHERE state = ?1 AND id = ?2"#)
}

fn select_state_sql(table: &str) -> String {
    assert!(is_safe_test_table_name(table));
    format!(r#"SELECT state FROM "{table}" WHERE id = ?1"#)
}

fn count_sql(table: &str) -> String {
    assert!(is_safe_test_table_name(table));
    format!(r#"SELECT COUNT(*) AS total FROM "{table}""#)
}

fn conditional_close_sql(table: &str) -> String {
    assert!(is_safe_test_table_name(table));
    format!(
        r#"UPDATE "{table}" SET state = 'closed', version = version + 1, updated_at = ?2
           WHERE id = ?1 AND state = 'open'"#
    )
}

async fn create_schema(store: &Store, table: &str) -> Result<(), StorageError> {
    store.execute(&create_table_sql(table), &[]).await?;
    store.execute(&create_index_sql(table), &[]).await?;
    Ok(())
}

async fn insert_row(
    store: &Store,
    table: &str,
    id: &str,
    state: &str,
    version: i64,
    updated_at: i64,
) -> Result<u64, StorageError> {
    store
        .execute(
            &insert_sql(table),
            &[
                SqlValue::Text(id.to_owned()),
                SqlValue::Text(state.to_owned()),
                SqlValue::Integer(version),
                SqlValue::Integer(updated_at),
            ],
        )
        .await
}

async fn read_row(store: &Store, table: &str, id: &str) -> Result<Option<Row>, StorageError> {
    store
        .query_one(
            &select_by_state_and_id_sql(table),
            &[
                SqlValue::Text("open".to_owned()),
                SqlValue::Text(id.to_owned()),
            ],
        )
        .await
}

async fn row_count(store: &Store, table: &str) -> Result<i64, StorageError> {
    let row = store
        .query_one(&count_sql(table), &[])
        .await?
        .ok_or(StorageError::Internal)?;
    row.integer("total").ok_or(StorageError::Internal)
}

/// One conditional transition guarded by a transaction. Two callers racing
/// this operation must produce exactly one winner.
async fn close_if_open(
    store: &Store,
    table: &str,
    id: &str,
    now_ms: i64,
) -> Result<(), StorageError> {
    let sql = conditional_close_sql(table);
    let state_sql = select_state_sql(table);
    store
        .atomic(TransactionMode::Immediate, async |tx| {
            let row = tx
                .query_one(&state_sql, &[SqlValue::Text(id.to_owned())])
                .await?
                .ok_or(StorageError::Conflict)?;
            if row.text("state") != Some("open") {
                return Err(StorageError::Conflict);
            }
            let changed = tx
                .execute(
                    &sql,
                    &[SqlValue::Text(id.to_owned()), SqlValue::Integer(now_ms)],
                )
                .await?;
            if changed != 1 {
                return Err(StorageError::Conflict);
            }
            Ok(())
        })
        .await
}

/// Drops only the table named by this guard. `cleanup` is the deterministic
/// path; `Drop` is a best-effort safety net for panicking tests.
struct TableGuard {
    store: Store,
    table: String,
    armed: bool,
}

impl TableGuard {
    fn new(store: Store, table: String) -> Self {
        assert!(is_safe_test_table_name(&table));
        Self {
            store,
            table,
            armed: true,
        }
    }

    async fn cleanup(mut self) -> Result<(), StorageError> {
        self.store
            .execute(&drop_table_sql(&self.table), &[])
            .await?;
        self.armed = false;
        Ok(())
    }
}

impl Drop for TableGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let store = self.store.clone();
        let table = self.table.clone();
        handle.spawn(async move {
            let _ = store.execute(&drop_table_sql(&table), &[]).await;
        });
    }
}

async fn local_store(dir: &TempDir) -> Store {
    Store::open_local(dir.path().join("spike.db"))
        .await
        .expect("open isolated local libSQL database")
}

fn is_conflict<T>(result: Result<T, StorageError>) -> bool {
    matches!(result, Err(StorageError::Conflict))
}

#[tokio::test]
async fn local_parameterized_writes_and_indexed_reads() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = local_store(&dir).await;
    let table = unique_table_name();
    let guard = TableGuard::new(store.clone(), table.clone());

    create_schema(&store, &table).await.expect("schema");

    // A value that would corrupt SQL if it were interpolated.
    let hostile = "x' OR 1=1; DROP TABLE b2_turso_spike_; --";
    insert_row(&store, &table, "hostile", hostile, 0, 1_700_000_000_000)
        .await
        .expect("parameterized insert");
    insert_row(&store, &table, ROW_ID, "open", 0, 1_700_000_000_001)
        .await
        .expect("indexed row");

    // Exercise the declared (state, updated_at, id) index with both columns.
    let indexed = store
        .query(
            &select_by_state_and_id_sql(&table),
            &[
                SqlValue::Text("open".to_owned()),
                SqlValue::Text(ROW_ID.to_owned()),
            ],
        )
        .await
        .expect("indexed read");
    assert_eq!(indexed.len(), 1);

    let row = store
        .query_one(
            &format!(r#"SELECT id, state, version, updated_at FROM "{table}" WHERE id = ?1"#),
            &[SqlValue::Text("hostile".to_owned())],
        )
        .await
        .expect("parameterized read")
        .expect("row present");
    assert_eq!(row.get("state"), Some(&SqlValue::Text(hostile.to_owned())));
    assert_eq!(row.integer("version"), Some(0));
    assert_eq!(row.integer("updated_at"), Some(1_700_000_000_000));
    assert_eq!(row_count(&store, &table).await.expect("count"), 2);

    guard.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn local_rollback_removes_uncommitted_insert() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = local_store(&dir).await;
    let table = unique_table_name();
    let guard = TableGuard::new(store.clone(), table.clone());
    create_schema(&store, &table).await.expect("schema");

    let tx = store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin");
    tx.execute(
        &insert_sql(&table),
        &[
            SqlValue::Text(ROW_ID.to_owned()),
            SqlValue::Text("open".to_owned()),
            SqlValue::Integer(0),
            SqlValue::Integer(1),
        ],
    )
    .await
    .expect("insert in transaction");
    tx.rollback().await.expect("rollback");

    assert!(read_row(&store, &table, ROW_ID)
        .await
        .expect("read")
        .is_none());
    assert_eq!(row_count(&store, &table).await.expect("count"), 0);

    guard.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn local_duplicate_primary_key_is_a_conflict() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = local_store(&dir).await;
    let table = unique_table_name();
    let guard = TableGuard::new(store.clone(), table.clone());
    create_schema(&store, &table).await.expect("schema");

    insert_row(&store, &table, ROW_ID, "open", 0, 1)
        .await
        .expect("first insert");
    let duplicate = insert_row(&store, &table, ROW_ID, "closed", 1, 2).await;
    assert!(
        is_conflict(duplicate),
        "duplicate primary key must map to StorageError::Conflict"
    );

    let row = read_row(&store, &table, ROW_ID)
        .await
        .expect("read")
        .expect("original row");
    assert_eq!(row.text("state"), Some("open"));
    assert_eq!(row.integer("version"), Some(0));
    assert_eq!(row_count(&store, &table).await.expect("count"), 1);

    guard.cleanup().await.expect("cleanup");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_concurrent_conditional_writers_yield_one_winner() {
    let dir = tempfile::tempdir().expect("temp dir");
    let setup = local_store(&dir).await;
    let table = unique_table_name();
    let guard = TableGuard::new(setup.clone(), table.clone());
    create_schema(&setup, &table).await.expect("schema");
    insert_row(&setup, &table, ROW_ID, "open", 0, 0)
        .await
        .expect("seed row");

    // Two independent connections, as two service instances would have.
    let store_a = local_store(&dir).await;
    let store_b = local_store(&dir).await;

    let table_a = table.clone();
    let table_b = table.clone();
    let a = tokio::spawn(async move { close_if_open(&store_a, &table_a, ROW_ID, 100).await });
    let b = tokio::spawn(async move { close_if_open(&store_b, &table_b, ROW_ID, 200).await });
    let (result_a, result_b) = tokio::join!(a, b);
    let result_a = result_a.expect("join a");
    let result_b = result_b.expect("join b");

    let winners = usize::from(result_a.is_ok()) + usize::from(result_b.is_ok());
    assert_eq!(
        winners, 1,
        "exactly one conditional writer may win; got {result_a:?} and {result_b:?}"
    );

    let row = setup
        .query_one(
            &format!(r#"SELECT state, version FROM "{table}" WHERE id = ?1"#),
            &[SqlValue::Text(ROW_ID.to_owned())],
        )
        .await
        .expect("read final")
        .expect("row");
    assert_eq!(row.text("state"), Some("closed"));
    assert_eq!(row.integer("version"), Some(1));

    guard.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn local_failed_write_does_not_partially_commit() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = local_store(&dir).await;
    let table = unique_table_name();
    let guard = TableGuard::new(store.clone(), table.clone());
    create_schema(&store, &table).await.expect("schema");
    insert_row(&store, &table, "existing", "open", 0, 0)
        .await
        .expect("seed row");

    let insert = insert_sql(&table);
    let result: Result<(), StorageError> = store
        .atomic(TransactionMode::Immediate, async |tx| {
            // This would commit if the adapter did not roll back on failure.
            tx.execute(
                &insert,
                &[
                    SqlValue::Text("should-not-survive".to_owned()),
                    SqlValue::Text("open".to_owned()),
                    SqlValue::Integer(0),
                    SqlValue::Integer(1),
                ],
            )
            .await?;
            // Duplicate primary key: the transaction must fail and roll back.
            tx.execute(
                &insert,
                &[
                    SqlValue::Text("existing".to_owned()),
                    SqlValue::Text("closed".to_owned()),
                    SqlValue::Integer(1),
                    SqlValue::Integer(2),
                ],
            )
            .await?;
            Ok(())
        })
        .await;

    assert!(is_conflict(result), "expected a constraint conflict");
    assert_eq!(
        row_count(&store, &table).await.expect("count"),
        1,
        "no partial insert may survive a failed transaction"
    );
    assert!(read_row(&store, &table, "should-not-survive")
        .await
        .expect("read")
        .is_none());

    guard.cleanup().await.expect("cleanup");
}

#[tokio::test]
async fn local_dropping_a_transaction_rolls_back() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = local_store(&dir).await;
    let table = unique_table_name();
    let guard = TableGuard::new(store.clone(), table.clone());
    create_schema(&store, &table).await.expect("schema");

    let tx = store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin");
    tx.execute(
        &insert_sql(&table),
        &[
            SqlValue::Text(ROW_ID.to_owned()),
            SqlValue::Text("open".to_owned()),
            SqlValue::Integer(0),
            SqlValue::Integer(1),
        ],
    )
    .await
    .expect("insert");
    drop(tx);

    assert_eq!(row_count(&store, &table).await.expect("count"), 0);

    guard.cleanup().await.expect("cleanup");
}

#[test]
fn unsafe_table_names_are_rejected() {
    for unsafe_name in [
        "accounts",
        "b2_turso_spike_ok; DROP TABLE accounts",
        "b2_turso_spike_UPPER",
        "b2_turso_spike_with-dash",
        "b2_turso_spike_with space",
        "b2_turso_spike_\"",
        "",
    ] {
        assert!(
            !is_safe_test_table_name(unsafe_name),
            "accepted unsafe table name: {unsafe_name:?}"
        );
    }
    assert!(is_safe_test_table_name("b2_turso_spike_123_456"));
}

/// Hosted Turso spike. Runs only with explicit credentials and confirmation:
///
/// ```text
/// cargo test --manifest-path backend/Cargo.toml --test turso_compat \
///   remote_turso_spike -- --ignored --exact --nocapture
/// ```
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "writes a unique table to an explicitly confirmed Turso test database; requires test-only credentials"]
async fn remote_turso_spike() {
    let (url, token) = remote_test_config();
    let store = Store::connect_remote(&url, &token)
        .await
        .expect("connect to the confirmed Turso test database");
    let peer = Store::connect_remote(&url, &token)
        .await
        .expect("open an independent second connection");

    let table = unique_table_name();
    let guard = TableGuard::new(store.clone(), table.clone());

    let started = std::time::Instant::now();
    let outcome = AssertUnwindSafe(run_remote_assertions(&store, &peer, &table))
        .catch_unwind()
        .await;
    let cleanup = guard.cleanup().await;

    match outcome {
        Ok(Ok(())) => {
            cleanup.expect("drop the uniquely named test table");
            eprintln!(
                "remote turso spike passed in {:?}; only the test table was dropped",
                started.elapsed()
            );
        }
        Ok(Err(error)) => {
            if let Err(cleanup_error) = cleanup {
                panic!("remote spike failed: {error}; cleanup also failed: {cleanup_error}");
            }
            panic!("remote spike failed: {error}");
        }
        Err(panic) => {
            let _ = cleanup;
            resume_unwind(panic);
        }
    }
}

async fn run_remote_assertions(store: &Store, peer: &Store, table: &str) -> Result<(), String> {
    create_schema(store, table)
        .await
        .map_err(|error| format!("create table: {error}"))?;

    // Parameterized insert and indexed read.
    insert_row(store, table, ROW_ID, "open", 0, 0)
        .await
        .map_err(|error| format!("insert: {error}"))?;
    let row = read_row(store, table, ROW_ID)
        .await
        .map_err(|error| format!("read: {error}"))?
        .ok_or_else(|| "inserted row was not readable".to_owned())?;
    if row.text("state") != Some("open") {
        return Err("parameterized read returned the wrong state".to_owned());
    }

    // Rollback removes the inserted row.
    let tx = store
        .begin(TransactionMode::Immediate)
        .await
        .map_err(|error| format!("begin rollback case: {error}"))?;
    tx.execute(
        &insert_sql(table),
        &[
            SqlValue::Text("rolled-back".to_owned()),
            SqlValue::Text("open".to_owned()),
            SqlValue::Integer(0),
            SqlValue::Integer(1),
        ],
    )
    .await
    .map_err(|error| format!("insert for rollback: {error}"))?;
    tx.rollback()
        .await
        .map_err(|error| format!("rollback: {error}"))?;
    if read_row(store, table, "rolled-back")
        .await
        .map_err(|error| format!("read after rollback: {error}"))?
        .is_some()
    {
        return Err("rollback left the inserted row behind".to_owned());
    }

    // Duplicate primary key is rejected.
    if !is_conflict(insert_row(store, table, ROW_ID, "duplicate", 1, 2).await) {
        return Err("duplicate primary key was not rejected as a conflict".to_owned());
    }

    // Failed multi-statement transaction commits nothing.
    let insert = insert_sql(table);
    let failed: Result<(), StorageError> = store
        .atomic(TransactionMode::Immediate, async |tx| {
            tx.execute(
                &insert,
                &[
                    SqlValue::Text("partial".to_owned()),
                    SqlValue::Text("open".to_owned()),
                    SqlValue::Integer(0),
                    SqlValue::Integer(3),
                ],
            )
            .await?;
            tx.execute(
                &insert,
                &[
                    SqlValue::Text(ROW_ID.to_owned()),
                    SqlValue::Text("duplicate".to_owned()),
                    SqlValue::Integer(1),
                    SqlValue::Integer(4),
                ],
            )
            .await?;
            Ok(())
        })
        .await;
    if !is_conflict(failed) {
        return Err("failed transaction did not surface a conflict".to_owned());
    }
    if read_row(store, table, "partial")
        .await
        .map_err(|error| format!("read partial insert: {error}"))?
        .is_some()
    {
        return Err("failed transaction left a partial commit".to_owned());
    }

    // Simultaneous conditional writers: exactly one may win.
    let table_a = table.to_owned();
    let table_b = table.to_owned();
    let store_a = store.clone();
    let store_b = peer.clone();
    let a = tokio::spawn(async move { close_if_open(&store_a, &table_a, ROW_ID, 100).await });
    let b = tokio::spawn(async move { close_if_open(&store_b, &table_b, ROW_ID, 200).await });
    let (result_a, result_b) = tokio::join!(a, b);
    let result_a = result_a.map_err(|error| format!("join writer a: {error}"))?;
    let result_b = result_b.map_err(|error| format!("join writer b: {error}"))?;
    let winners = usize::from(result_a.is_ok()) + usize::from(result_b.is_ok());
    if winners != 1 {
        return Err(format!(
            "expected exactly one conditional winner, got {result_a:?} and {result_b:?}"
        ));
    }

    let final_row = store
        .query_one(
            &format!(r#"SELECT state, version FROM "{table}" WHERE id = ?1"#),
            &[SqlValue::Text(ROW_ID.to_owned())],
        )
        .await
        .map_err(|error| format!("read final state: {error}"))?
        .ok_or_else(|| "final row missing".to_owned())?;
    if final_row.text("state") != Some("closed") || final_row.integer("version") != Some(1) {
        return Err("final state did not reflect exactly one committed transition".to_owned());
    }

    Ok(())
}

/// Reads test-only credentials without printing them. Refuses to run against
/// the production URL or an unconfirmed database.
fn remote_test_config() -> (String, SecretString) {
    let url = std::env::var("TURSO_TEST_DATABASE_URL").unwrap_or_else(|_| {
        panic!(
            "TURSO_TEST_DATABASE_URL is required for the remote Turso spike. \
             Remote tests were not run; production readiness is not claimed."
        )
    });
    let token = std::env::var("TURSO_TEST_AUTH_TOKEN")
        .unwrap_or_else(|_| panic!("TURSO_TEST_AUTH_TOKEN is required for the remote Turso spike"));
    if std::env::var("TURSO_TEST_CONFIRM_SINGAPORE").as_deref() != Ok("1") {
        panic!(
            "set TURSO_TEST_CONFIRM_SINGAPORE=1 only after confirming the Singapore test database"
        );
    }
    if let Ok(production_url) = std::env::var("TURSO_DATABASE_URL") {
        if production_url.trim() == url.trim() {
            panic!("refusing to run remote spike against TURSO_DATABASE_URL");
        }
    }

    let lower = url.to_ascii_lowercase();
    assert!(
        lower.starts_with("libsql://") || lower.starts_with("https://"),
        "test database URL must use libsql:// or https://"
    );
    assert!(
        lower.contains(".turso.io"),
        "test database URL must target a Turso host"
    );
    assert!(
        !lower.contains("prod"),
        "refusing to run remote spike against a URL that looks like production"
    );

    (url, SecretString::new(token))
}
