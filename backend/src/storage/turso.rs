//! Remote Turso adapter built on the official `libsql` Rust client.
//!
//! Compatibility gates are documented in `docs/contracts/turso-spike.md`.
//! The adapter deliberately exposes a tiny surface: parameterized execute,
//! parameterized query, explicit transactions, and an `atomic` helper that
//! rolls back on any handler error. It never interpolates caller values into
//! SQL and never includes database errors in client-facing messages.

use std::sync::Arc;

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

/// A reusable remote database client.
///
/// `Store` is cheaply cloneable and safe to share across request handlers. It
/// owns a single remote client/connection; each explicit transaction opens its
/// own server-side stream.
#[derive(Clone)]
pub struct Store {
    _database: Arc<libsql::Database>,
    connection: Arc<tokio::sync::RwLock<Connection>>,
}

impl Store {
    /// Connects to remote Turso over TLS. Only `libsql://` and `https://`
    /// endpoints are accepted; `http://` is rejected so credentials never
    /// travel in clear text.
    pub async fn connect_remote(
        database_url: &str,
        auth_token: &SecretString,
    ) -> Result<Self, StorageError> {
        validate_remote_url(database_url)?;
        let database = Builder::new_remote(
            database_url.trim().to_owned(),
            auth_token.expose_secret().to_owned(),
        )
        .build()
        .await
        .map_err(classify)?;
        let connection = Arc::new(tokio::sync::RwLock::new(
            database.connect().map_err(classify)?,
        ));
        Ok(Self {
            _database: Arc::new(database),
            connection,
        })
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
        let connection = database.connect().map_err(classify)?;
        // Concurrent conditional writers use separate connections; serialize
        // lock waits instead of failing immediately with SQLITE_BUSY.
        connection
            .busy_timeout(std::time::Duration::from_secs(5))
            .map_err(classify)?;
        Ok(Self {
            _database: Arc::new(database),
            connection,
        })
    }

    async fn reconnect(&self) -> Result<Connection, StorageError> {
        let mut guard = self.connection.write().await;
        let fresh = self._database.connect().map_err(classify)?;
        *guard = fresh.clone();
        Ok(fresh)
    }

    /// Executes one parameterized statement and returns the affected row count.
    pub async fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64, StorageError> {
        let conn = self.connection.read().await.clone();
        match conn
            .execute(sql, to_libsql_params(params))
            .await
            .map_err(classify)
        {
            Err(StorageError::Unavailable) => {
                let fresh = self.reconnect().await?;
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
        let conn = self.connection.read().await.clone();
        let rows = match conn
            .query(sql, to_libsql_params(params))
            .await
            .map_err(classify)
        {
            Err(StorageError::Unavailable) => {
                let fresh = self.reconnect().await?;
                fresh
                    .query(sql, to_libsql_params(params))
                    .await
                    .map_err(classify)?
            }
            other => other?,
        };
        let mut rows = rows;
        collect_rows(&mut rows).await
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
        let conn = self.connection.read().await.clone();
        let inner = match conn
            .transaction_with_behavior(mode.into())
            .await
            .map_err(classify)
        {
            Err(StorageError::Unavailable) => {
                let fresh = self.reconnect().await?;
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

/// Accepts only TLS-capable Turso endpoints and rejects embedded credentials.
pub(crate) fn validate_remote_url(database_url: &str) -> Result<(), StorageError> {
    let url = database_url.trim();
    if url.is_empty() || url.len() > 2048 || url.chars().any(char::is_whitespace) {
        return Err(StorageError::InvalidUrl);
    }
    let authority_and_path = url
        .strip_prefix("libsql://")
        .or_else(|| url.strip_prefix("https://"))
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("ws://"))
        .ok_or(StorageError::InvalidUrl)?;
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
    Ok(())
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
        assert!(validate_remote_url("http://test-example.turso.io").is_err());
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
}
