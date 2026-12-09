//! Remote Turso adapter built on the official `libsql` Rust client.
//!
//! Compatibility gates are documented in `docs/contracts/turso-spike.md`.
//! The adapter deliberately exposes a tiny surface: parameterized execute,
//! parameterized query, explicit transactions, and an `atomic` helper that
//! rolls back on any handler error. It never interpolates caller values into
//! SQL and never includes database errors in client-facing messages.

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

use libsql::{Builder, Connection};
use thiserror::Error;

use crate::config::SecretString;

/// One bound SQL value. Callers never build SQL by concatenating values.
#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl From<i64> for SqlValue {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<&str> for SqlValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for SqlValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

/// A sanitized storage failure. No variants carry database messages, SQL text,
/// hostnames, or credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum StorageError {
    #[error("database URL is invalid")]
    InvalidUrl,
    #[error("database is unavailable")]
    Unavailable,
    #[error("write conflict")]
    Conflict,
    #[error("storage operation failed")]
    Internal,
}

/// A row with named columns. Values are copied out of the driver so callers do
/// not depend on `libsql` types.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    columns: Vec<(String, SqlValue)>,
}

impl Row {
    pub fn new(columns: Vec<(String, SqlValue)>) -> Self {
        Self { columns }
    }

    pub fn get(&self, column: &str) -> Option<&SqlValue> {
        self.columns
            .iter()
            .find(|(name, _)| name == column)
            .map(|(_, value)| value)
    }

    pub fn text(&self, column: &str) -> Option<&str> {
        match self.get(column) {
            Some(SqlValue::Text(value)) => Some(value),
            _ => None,
        }
    }

    pub fn integer(&self, column: &str) -> Option<i64> {
        match self.get(column) {
            Some(SqlValue::Integer(value)) => Some(*value),
            _ => None,
        }
    }

    pub fn real(&self, column: &str) -> Option<f64> {
        match self.get(column) {
            Some(SqlValue::Real(value)) => Some(*value),
            _ => None,
        }
    }

    pub fn blob(&self, column: &str) -> Option<&[u8]> {
        match self.get(column) {
            Some(SqlValue::Blob(value)) => Some(value),
            _ => None,
        }
    }

    pub fn is_null(&self, column: &str) -> bool {
        matches!(self.get(column), Some(SqlValue::Null))
    }
}

/// Transaction isolation requested from the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionMode {
    Deferred,
    Immediate,
    ReadOnly,
}

impl From<TransactionMode> for libsql::TransactionBehavior {
    fn from(value: TransactionMode) -> Self {
        match value {
            TransactionMode::Deferred => Self::Deferred,
            TransactionMode::Immediate => Self::Immediate,
            TransactionMode::ReadOnly => Self::ReadOnly,
        }
    }
}

/// Number of independent remote connections kept for direct statements.
///
/// A libsql `Connection` owns a single Hrana stream and serializes every
/// `execute`/`query` sent through it behind a mutex. Sharing one connection
/// across the whole process therefore turns all non-transaction reads and
/// writes into a single request pipeline, which saturates well before a Cloud
/// Run instance reaches its configured concurrency. A small pool gives direct
/// statements the same server-side parallelism that explicit transactions
/// already get from their own streams.
pub const DEFAULT_REMOTE_POOL_SIZE: usize = 8;

/// Upper bound on one direct read statement.
///
/// The libsql client has no per-statement deadline. A stalled Hrana stream can
/// therefore sit for the transport's own timeout (observed p99 was 30 s) while
/// the caller has already given up. Session resolution caps its wait at 5 s, so
/// reads that exceed this bound are abandoned and their pool slot is replaced,
/// which keeps the eight directory workers from wedging permanently.
///
/// Writes are deliberately not time-bounded here: a timed-out write may still
/// commit, and the request layer already has a 20 s deadline for that path.
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(4);

/// One independently reconnectable connection slot.
struct PoolSlot {
    /// Incremented whenever this slot is replaced, so a concurrent failure
    /// cannot make several requests reconnect the same slot.
    generation: u64,
    connection: Connection,
}

/// A reusable remote database client.
///
/// `Store` is cheaply cloneable and safe to share across request handlers. It
/// owns a small pool of remote connections so direct statements can overlap.
/// Each explicit transaction still opens its own server-side stream, so
/// transactions remain isolated even when they begin from the same slot.
#[derive(Clone)]
pub struct Store {
    _database: Arc<libsql::Database>,
    pool: Arc<Vec<tokio::sync::RwLock<PoolSlot>>>,
    next: Arc<AtomicUsize>,
    read_timeout: Duration,
}

impl Store {
    /// Connects to remote Turso over TLS. `libsql://` and `https://` are
    /// accepted everywhere; plaintext `http://`/`ws://` is accepted only for
    /// loopback, private-network, or single-label local development hosts so a
    /// remote credential can never travel in clear text.
    pub async fn connect_remote(
        database_url: &str,
        auth_token: &SecretString,
    ) -> Result<Self, StorageError> {
        Self::connect_remote_with_pool_size(database_url, auth_token, DEFAULT_REMOTE_POOL_SIZE)
            .await
    }

    /// Connects with an explicit pool size. Primarily for tests and operators
    /// who need to match a provider's connection limits.
    pub async fn connect_remote_with_pool_size(
        database_url: &str,
        auth_token: &SecretString,
        pool_size: usize,
    ) -> Result<Self, StorageError> {
        validate_remote_url(database_url)?;
        let database = Builder::new_remote(
            database_url.trim().to_owned(),
            auth_token.expose_secret().to_owned(),
        )
        .build()
        .await
        .map_err(classify)?;
        Self::from_database(database, pool_size, false)
    }

    /// Opens an isolated local database for adapter compatibility tests.
    ///
    /// This constructor is compiled only with the `test-local` feature. It is
    /// not available in production builds by design.
    #[cfg(feature = "test-local")]
    pub async fn open_local(path: impl AsRef<std::path::Path>) -> Result<Self, StorageError> {
        let database = Builder::new_local(path.as_ref())
            .build()
            .await
            .map_err(classify)?;
        // Keep one local connection so the existing serialized-file semantics
        // used by compatibility tests do not change. Production always uses
        // the remote pool.
        Self::from_database(database, 1, true)
    }

    fn from_database(
        database: libsql::Database,
        pool_size: usize,
        local: bool,
    ) -> Result<Self, StorageError> {
        let pool_size = pool_size.max(1);
        let mut pool = Vec::with_capacity(pool_size);
        for _ in 0..pool_size {
            let connection = database.connect().map_err(classify)?;
            if local {
                // Concurrent conditional writers use separate connections;
                // serialize lock waits instead of failing immediately with
                // SQLITE_BUSY.
                connection
                    .busy_timeout(std::time::Duration::from_secs(5))
                    .map_err(classify)?;
            }
            pool.push(tokio::sync::RwLock::new(PoolSlot {
                generation: 0,
                connection,
            }));
        }
        Ok(Self {
            _database: Arc::new(database),
            pool: Arc::new(pool),
            next: Arc::new(AtomicUsize::new(0)),
            read_timeout: DEFAULT_READ_TIMEOUT,
        })
    }

    /// Round-robins direct statements across the pool.
    fn slot_index(&self) -> usize {
        // `pool` is never empty because `from_database` clamps to one.
        self.next.fetch_add(1, Ordering::Relaxed) % self.pool.len()
    }

    async fn checkout(&self, index: usize) -> (u64, Connection) {
        let slot = self.pool[index].read().await;
        (slot.generation, slot.connection.clone())
    }

    /// Replaces a slot only when the failed connection is still current.
    async fn reconnect_if_current(
        &self,
        index: usize,
        failed_generation: u64,
    ) -> Result<Connection, StorageError> {
        let mut slot = self.pool[index].write().await;
        if slot.generation != failed_generation {
            return Ok(slot.connection.clone());
        }
        let fresh = self._database.connect().map_err(classify)?;
        slot.generation = slot.generation.wrapping_add(1);
        slot.connection = fresh.clone();
        Ok(fresh)
    }

    /// Executes one parameterized statement and returns the affected row count.
    pub async fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64, StorageError> {
        let index = self.slot_index();
        let (generation, conn) = self.checkout(index).await;
        match conn
            .execute(sql, to_libsql_params(params))
            .await
            .map_err(classify)
        {
            Err(StorageError::Unavailable) => {
                let fresh = self.reconnect_if_current(index, generation).await?;
                fresh
                    .execute(sql, to_libsql_params(params))
                    .await
                    .map_err(classify)
            }
            other => other,
        }
    }

    /// Executes one parameterized indexed read.
    pub async fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Row>, StorageError> {
        let index = self.slot_index();
        let (generation, conn) = self.checkout(index).await;
        let operation = async {
            let rows = match conn
                .query(sql, to_libsql_params(params))
                .await
                .map_err(classify)
            {
                Err(StorageError::Unavailable) => {
                    let fresh = self.reconnect_if_current(index, generation).await?;
                    fresh
                        .query(sql, to_libsql_params(params))
                        .await
                        .map_err(classify)?
                }
                other => other?,
            };
            let mut rows = rows;
            collect_rows(&mut rows).await
        };

        match tokio::time::timeout(self.read_timeout, operation).await {
            Ok(result) => result,
            Err(_) => {
                tracing::warn!(
                    timeout_ms = self.read_timeout.as_millis() as u64,
                    "read query exceeded timeout; replacing pool slot"
                );
                let _ = self.reconnect_if_current(index, generation).await;
                Err(StorageError::Unavailable)
            }
        }
    }

    /// Executes a read expected to produce at most one row.
    pub async fn query_one(
        &self,
        sql: &str,
        params: &[SqlValue],
    ) -> Result<Option<Row>, StorageError> {
        Ok(self.query(sql, params).await?.into_iter().next())
    }

    /// Begins an explicit transaction. Callers must commit or roll back.
    pub async fn begin(&self, mode: TransactionMode) -> Result<Transaction, StorageError> {
        let index = self.slot_index();
        let (generation, conn) = self.checkout(index).await;
        let inner = match conn
            .transaction_with_behavior(mode.into())
            .await
            .map_err(classify)
        {
            Err(StorageError::Unavailable) => {
                let fresh = self.reconnect_if_current(index, generation).await?;
                fresh
                    .transaction_with_behavior(mode.into())
                    .await
                    .map_err(classify)?
            }
            other => other?,
        };
        Ok(Transaction { inner })
    }

    /// Runs a conditional transaction and rolls back on any handler error.
    ///
    /// State transitions such as "close if still open" belong here so the
    /// read, condition, mutation, and commit form one atomic unit.
    pub async fn atomic<F, T>(&self, mode: TransactionMode, f: F) -> Result<T, StorageError>
    where
        F: for<'a> AsyncFnOnce(&'a Transaction) -> Result<T, StorageError>,
    {
        let transaction = self.begin(mode).await?;
        match f(&transaction).await {
            Ok(value) => {
                transaction.commit().await?;
                Ok(value)
            }
            Err(error) => {
                // Preserve the original failure if rollback also fails.
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }
}

/// An explicit storage transaction. Dropping it rolls back locally and makes a
/// best-effort rollback against a remote server; callers must still call
/// `commit` or `rollback` explicitly on all normal paths.
pub struct Transaction {
    inner: libsql::Transaction,
}

impl Transaction {
    pub async fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64, StorageError> {
        self.inner
            .execute(sql, to_libsql_params(params))
            .await
            .map_err(classify)
    }

    pub async fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Row>, StorageError> {
        let mut rows = self
            .inner
            .query(sql, to_libsql_params(params))
            .await
            .map_err(classify)?;
        collect_rows(&mut rows).await
    }

    pub async fn query_one(
        &self,
        sql: &str,
        params: &[SqlValue],
    ) -> Result<Option<Row>, StorageError> {
        Ok(self.query(sql, params).await?.into_iter().next())
    }

    pub async fn commit(self) -> Result<(), StorageError> {
        self.inner.commit().await.map_err(classify)
    }

    pub async fn rollback(self) -> Result<(), StorageError> {
        self.inner.rollback().await.map_err(classify)
    }
}

fn to_libsql_params(params: &[SqlValue]) -> Vec<libsql::Value> {
    params
        .iter()
        .map(|value| match value {
            SqlValue::Null => libsql::Value::Null,
            SqlValue::Integer(value) => libsql::Value::Integer(*value),
            SqlValue::Real(value) => libsql::Value::Real(*value),
            SqlValue::Text(value) => libsql::Value::Text(value.clone()),
            SqlValue::Blob(value) => libsql::Value::Blob(value.clone()),
        })
        .collect()
}

fn from_libsql_value(value: libsql::Value) -> SqlValue {
    match value {
        libsql::Value::Null => SqlValue::Null,
        libsql::Value::Integer(value) => SqlValue::Integer(value),
        libsql::Value::Real(value) => SqlValue::Real(value),
        libsql::Value::Text(value) => SqlValue::Text(value),
        libsql::Value::Blob(value) => SqlValue::Blob(value),
    }
}

async fn collect_rows(rows: &mut libsql::Rows) -> Result<Vec<Row>, StorageError> {
    let mut collected = Vec::new();
    while let Some(row) = rows.next().await.map_err(classify)? {
        let column_count = row.column_count();
        let mut columns = Vec::with_capacity(column_count.max(0) as usize);
        for index in 0..column_count {
            let name = row
                .column_name(index)
                .ok_or(StorageError::Internal)?
                .to_owned();
            let value = row.get_value(index).map_err(classify)?;
            columns.push((name, from_libsql_value(value)));
        }
        collected.push(Row::new(columns));
    }
    Ok(collected)
}

/// Accepts TLS-capable Turso endpoints and rejects embedded credentials.
///
/// Plaintext `http://`/`ws://` is allowed only for loopback, RFC1918/ULA
/// addresses, `.localhost`/`.local` names, and single-label hostnames such as
/// the `libsql` service in `docker-compose.yml`. A public hostname that lacks
/// TLS is rejected.
pub(crate) fn validate_remote_url(database_url: &str) -> Result<(), StorageError> {
    let url = database_url.trim();
    if url.is_empty() || url.len() > 2048 || url.chars().any(char::is_whitespace) {
        return Err(StorageError::InvalidUrl);
    }
    let (scheme, authority_and_path) = if let Some(rest) = url.strip_prefix("libsql://") {
        ("libsql", rest)
    } else if let Some(rest) = url.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        ("http", rest)
    } else if let Some(rest) = url.strip_prefix("ws://") {
        ("ws", rest)
    } else {
        return Err(StorageError::InvalidUrl);
    };
    let authority = authority_and_path
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return Err(StorageError::InvalidUrl);
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => host,
        _ => authority,
    };
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') {
        return Err(StorageError::InvalidUrl);
    }
    if matches!(scheme, "http" | "ws") && !is_local_development_host(host) {
        return Err(StorageError::InvalidUrl);
    }
    Ok(())
}

/// True for hosts where plaintext transport does not cross an untrusted
/// network. Single-label names are included so container service discovery
/// (`libsql`) works without a dot.
fn is_local_development_host(host: &str) -> bool {
    let host = host.trim_matches(&['[', ']'][..]);
    let lower = host.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || !host.contains('.')
    {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(address)) => {
            address.is_loopback() || address.is_private() || address.is_link_local()
        }
        Ok(std::net::IpAddr::V6(address)) => {
            address.is_loopback() || address.is_unique_local() || address.is_unicast_link_local()
        }
        Err(_) => false,
    }
}

fn classify(error: libsql::Error) -> StorageError {
    use libsql::Error as DriverError;

    let mapped = if is_constraint_violation(&error) {
        StorageError::Conflict
    } else {
        match &error {
            DriverError::ConnectionFailed(_) | DriverError::InvalidTlsConfiguration(_) => {
                StorageError::Unavailable
            }
            DriverError::Hrana(inner) => {
                let text = inner.to_string();
                if text.contains("http error")
                    || text.contains("api error")
                    || text.contains("stream closed")
                    || text.contains("unexpected response")
                {
                    StorageError::Unavailable
                } else {
                    StorageError::Internal
                }
            }
            _ => StorageError::Internal,
        }
    };

    // Log only the sanitized category, never the driver message.
    tracing::debug!(?mapped, "storage operation failed");
    mapped
}

fn is_constraint_violation(error: &libsql::Error) -> bool {
    use libsql::Error as DriverError;

    match error {
        DriverError::SqliteFailure(code, _) => is_constraint_code(*code),
        DriverError::RemoteSqliteFailure(code, extended, _) => {
            is_constraint_code(*code) || is_constraint_code(*extended)
        }
        DriverError::Hrana(inner) => {
            let text = inner.to_string();
            text.contains("SQLITE_CONSTRAINT") || text.contains("constraint failed")
        }
        _ => false,
    }
}

fn is_constraint_code(code: i32) -> bool {
    // Primary SQLITE_CONSTRAINT is 19; extended codes retain it in the low
    // byte (1555 primary key, 2067 unique, 2579 not-null, ...).
    (code & 0xff) == 19 || matches!(code, 1555 | 2067 | 2579)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_url_requires_tls_and_no_userinfo() {
        assert!(validate_remote_url("libsql://test-example.turso.io").is_ok());
        assert!(validate_remote_url("https://test-example.turso.io").is_ok());
        // Plaintext never leaves a local/development host.
        assert!(validate_remote_url("http://test-example.turso.io").is_err());
        assert!(validate_remote_url("ws://test-example.turso.io").is_err());
        assert!(validate_remote_url("http://libsql:8080").is_ok());
        assert!(validate_remote_url("http://127.0.0.1:8080").is_ok());
        assert!(validate_remote_url("http://192.168.1.10:8080").is_ok());
        assert!(validate_remote_url("libsql://user:pass@test.turso.io").is_err());
        assert!(validate_remote_url("turso://test-example.turso.io").is_err());
        assert!(validate_remote_url("   ").is_err());
        assert!(validate_remote_url("libsql:///path-only").is_err());
    }

    #[test]
    fn constraint_codes_map_to_conflict() {
        assert!(is_constraint_code(19));
        assert!(is_constraint_code(1555));
        assert!(is_constraint_code(2067));
        assert!(is_constraint_code(2579));
        assert!(!is_constraint_code(1));
        assert!(!is_constraint_code(5));
    }

    #[test]
    fn row_accessors_are_typed() {
        let row = Row::new(vec![
            ("text".to_owned(), SqlValue::Text("value".to_owned())),
            ("number".to_owned(), SqlValue::Integer(7)),
            ("nothing".to_owned(), SqlValue::Null),
        ]);
        assert_eq!(row.text("text"), Some("value"));
        assert_eq!(row.integer("number"), Some(7));
        assert!(row.is_null("nothing"));
        assert_eq!(row.get("missing"), None);
    }

    #[cfg(feature = "test-local")]
    #[tokio::test]
    async fn pooled_connections_serve_concurrent_statements() {
        let dir = tempfile::tempdir().expect("temp dir");
        let database = Builder::new_local(dir.path().join("pool.db"))
            .build()
            .await
            .expect("local database");
        let store = Store::from_database(database, 4, true).expect("pooled store");
        assert_eq!(store.pool.len(), 4);

        store
            .execute("CREATE TABLE pool_probe (value INTEGER)", &[])
            .await
            .expect("create table");

        let mut tasks = Vec::new();
        for value in 0..32_i64 {
            let store = store.clone();
            tasks.push(tokio::spawn(async move {
                store
                    .execute(
                        "INSERT INTO pool_probe (value) VALUES (?1)",
                        &[SqlValue::Integer(value)],
                    )
                    .await
            }));
        }
        for task in tasks {
            task.await
                .expect("join")
                .expect("insert through a pooled slot");
        }

        let row = store
            .query_one("SELECT count(*) AS total FROM pool_probe", &[])
            .await
            .expect("count")
            .expect("count row");
        assert_eq!(row.integer("total"), Some(32));
    }
}
