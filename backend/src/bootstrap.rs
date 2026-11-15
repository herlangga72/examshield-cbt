//! One-time superadmin bootstrap (Task B3).
//!
//! This module provisions exactly one initial active superadmin against the
//! committed schema and the existing Argon2id password core. It deliberately
//! has no seeding behavior: exams, attempts, logs, and settings are never
//! inserted here.
//!
//! # Credential handling
//!
//! Credentials come from the process environment or a mounted secret file,
//! never from command-line arguments. There is no default username or password.
//! The password is wrapped in [`SecretString`], so `Debug` output is redacted;
//! the public helpers in this module never return the password in an error.
//!
//! # Idempotent and atomic
//!
//! The command is intended to be run once during deployment. If an active
//! superadmin already exists it is a successful no-op. Otherwise the check and
//! insert run inside one `BEGIN IMMEDIATE` transaction. SQLite/libSQL serializes
//! writers, so concurrent bootstrap processes cannot both observe "no active
//! superadmin" and insert two accounts.
//!
//! The module is not yet declared in `lib.rs`. The binary and integration test
//! include it directly with `#[path = "../bootstrap.rs"]`, which is why imports
//! use the external `examshield_backend` crate name.

use std::{
    collections::HashMap,
    fmt::{self, Write as _},
    path::Path,
};

use examshield_backend::{
    auth::password::{self, PasswordPolicyError},
    config::SecretString,
    storage::{
        migrate::{checksum_hex, embedded_migrations},
        SqlValue, StorageError, Store, TransactionMode,
    },
};
use rand_core::{OsRng, RngCore};
use thiserror::Error;

/// Environment variable holding the initial superadmin username.
pub const USERNAME_ENV: &str = "BOOTSTRAP_SUPERADMIN_USERNAME";
/// Environment variable holding the initial superadmin password.
pub const PASSWORD_ENV: &str = "BOOTSTRAP_SUPERADMIN_PASSWORD";
/// Environment variable holding a path to a mounted password secret file.
pub const PASSWORD_FILE_ENV: &str = "BOOTSTRAP_SUPERADMIN_PASSWORD_FILE";

/// Refuse to read unexpectedly large files as password secrets.
const MAX_SECRET_FILE_BYTES: u64 = 4 * 1024;
const MIN_USERNAME_BYTES: usize = 3;
const MAX_USERNAME_BYTES: usize = 32;
const ACCOUNT_ID_BYTES: usize = 16;

/// Sanitized bootstrap failure.
///
/// No variant stores or formats the username, password, password hash, SQL, or
/// database response.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BootstrapError {
    #[error("bootstrap username is required")]
    MissingUsername,
    #[error("bootstrap password is required")]
    MissingPassword,
    #[error("set only one of BOOTSTRAP_SUPERADMIN_PASSWORD or BOOTSTRAP_SUPERADMIN_PASSWORD_FILE")]
    AmbiguousPasswordSource,
    #[error("bootstrap username is invalid")]
    InvalidUsername,
    #[error("bootstrap password does not satisfy the account policy")]
    WeakPassword(PasswordPolicyError),
    #[error("bootstrap password file is unavailable")]
    PasswordFileUnavailable,
    #[error("bootstrap password could not be hashed")]
    PasswordHash,
    #[error("database schema is not ready for bootstrap")]
    SchemaNotReady,
    #[error("database schema does not match the committed migrations")]
    SchemaMismatch,
    #[error("username is already in use")]
    UsernameTaken,
    #[error("storage operation failed")]
    Storage(#[from] StorageError),
}

/// Validated bootstrap credentials.
///
/// The username is normalized (trimmed and lowercased) and validated against
/// the account contract. The password has not been hashed yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootstrapConfig {
    username: String,
    password: SecretString,
}

impl BootstrapConfig {
    /// Reads credentials from the real process environment.
    ///
    /// It never loads `.env` and never consults command-line arguments.
    ///
    /// `allow(dead_code)`: the `bootstrap` binary calls this, while the
    /// integration test includes the module directly and exercises
    /// `from_env_map` instead.
    #[allow(dead_code)]
    pub fn from_env() -> Result<Self, BootstrapError> {
        let vars: Vec<(String, String)> = std::env::vars().collect();
        Self::from_env_map(
            vars.iter()
                .map(|(key, value)| (key.as_str(), value.as_str())),
        )
    }

    /// Testable environment parsing.
    ///
    /// The password may be supplied inline or through a file, never both.
    pub fn from_env_map<'a, I>(vars: I) -> Result<Self, BootstrapError>
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let vars: HashMap<&str, &str> = vars.into_iter().collect();

        let username = vars
            .get(USERNAME_ENV)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .ok_or(BootstrapError::MissingUsername)?;

        let inline = vars
            .get(PASSWORD_ENV)
            .copied()
            .filter(|value| !value.trim().is_empty());
        let file = vars
            .get(PASSWORD_FILE_ENV)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());

        let password = match (inline, file) {
            (Some(_), Some(_)) => return Err(BootstrapError::AmbiguousPasswordSource),
            (Some(password), None) => password.to_owned(),
            (None, Some(path)) => read_password_file(Path::new(path))?,
            (None, None) => return Err(BootstrapError::MissingPassword),
        };

        Self::from_parts(username, password)
    }

    /// Builds a validated configuration from already-read values.
    pub fn from_parts(username: impl AsRef<str>, password: String) -> Result<Self, BootstrapError> {
        let username = normalize_username(username.as_ref())?;
        if password.trim().is_empty() {
            return Err(BootstrapError::MissingPassword);
        }
        password::validate_new_password(&password).map_err(BootstrapError::WeakPassword)?;
        Ok(Self {
            username,
            password: SecretString::new(password),
        })
    }

    /// Normalized, validated username.
    ///
    /// `allow(dead_code)`: used by the integration test; the binary only needs
    /// the internal field.
    #[allow(dead_code)]
    pub fn username(&self) -> &str {
        &self.username
    }

    /// Password secret, for the hashing step only.
    pub fn password_secret(&self) -> &SecretString {
        &self.password
    }
}

/// Result of a bootstrap attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BootstrapOutcome {
    /// One active superadmin was inserted by this call.
    Created {
        account_id: String,
        username: String,
    },
    /// An active superadmin already existed; nothing changed.
    AlreadyBootstrapped,
}

impl fmt::Display for BootstrapOutcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Created { .. } => formatter.write_str("created one active superadmin"),
            Self::AlreadyBootstrapped => formatter.write_str("an active superadmin already exists"),
        }
    }
}

/// Provisions the initial active superadmin if none exists.
///
/// Requires the committed migrations to be applied already. The schema is
/// validated before the write transaction, and the insert is committed only
/// after a fresh in-transaction check of the active-superadmin count.
pub async fn bootstrap_superadmin(
    store: &Store,
    config: &BootstrapConfig,
) -> Result<BootstrapOutcome, BootstrapError> {
    ensure_schema_ready(store).await?;

    // Hash outside the write lock. This is deliberately expensive so the
    // serialized section stays short. The password never leaves this scope.
    let password_hash = password::hash_password(config.password_secret().expose_secret())
        .map_err(|_| BootstrapError::PasswordHash)?;
    let account_id = new_account_id();

    let transaction = store.begin(TransactionMode::Immediate).await?;
    let result =
        insert_if_missing(&transaction, &config.username, &account_id, &password_hash).await;

    match result {
        Ok(outcome) => {
            transaction.commit().await?;
            Ok(outcome)
        }
        Err(error) => {
            // Preserve the original failure if rollback itself fails.
            let _ = transaction.rollback().await;
            Err(error)
        }
    }
}

async fn insert_if_missing(
    transaction: &examshield_backend::storage::Transaction,
    username: &str,
    account_id: &str,
    password_hash: &str,
) -> Result<BootstrapOutcome, BootstrapError> {
    let active = transaction
        .query_one(
            "SELECT count(*) AS total FROM accounts \
             WHERE role = 'superadmin' AND active = 1",
            &[],
        )
        .await?
        .ok_or(StorageError::Internal)?
        .integer("total")
        .ok_or(StorageError::Internal)?;

    if active > 0 {
        return Ok(BootstrapOutcome::AlreadyBootstrapped);
    }

    let existing = transaction
        .query_one(
            "SELECT id FROM accounts WHERE username = ?1",
            &[SqlValue::Text(username.to_owned())],
        )
        .await?;
    if existing.is_some() {
        // Never take over, reactivate, or overwrite an existing account.
        return Err(BootstrapError::UsernameTaken);
    }

    transaction
        .execute(
            "INSERT INTO accounts \
             (id, username, password_hash, role, active, session_version) \
             VALUES (?1, ?2, ?3, 'superadmin', 1, 0)",
            &[
                SqlValue::Text(account_id.to_owned()),
                SqlValue::Text(username.to_owned()),
                SqlValue::Text(password_hash.to_owned()),
            ],
        )
        .await?;

    Ok(BootstrapOutcome::Created {
        account_id: account_id.to_owned(),
        username: username.to_owned(),
    })
}

async fn ensure_schema_ready(store: &Store) -> Result<(), BootstrapError> {
    let tables = store
        .query_one(
            "SELECT count(*) AS total FROM sqlite_master \
             WHERE type = 'table' AND name IN ('accounts', 'schema_migrations')",
            &[],
        )
        .await?
        .ok_or(StorageError::Internal)?
        .integer("total")
        .ok_or(StorageError::Internal)?;
    if tables != 2 {
        return Err(BootstrapError::SchemaNotReady);
    }

    let applied = store
        .query(
            "SELECT version, checksum FROM schema_migrations ORDER BY version",
            &[],
        )
        .await?;
    let migrations = embedded_migrations();

    if applied.len() < migrations.len() {
        return Err(BootstrapError::SchemaNotReady);
    }
    if applied.len() > migrations.len() {
        return Err(BootstrapError::SchemaMismatch);
    }

    for (row, migration) in applied.iter().zip(migrations.iter()) {
        if row.text("version") != Some(migration.version) {
            return Err(BootstrapError::SchemaNotReady);
        }
        if row.text("checksum") != Some(checksum_hex(migration.sql).as_str()) {
            return Err(BootstrapError::SchemaMismatch);
        }
    }

    Ok(())
}

fn normalize_username(raw: &str) -> Result<String, BootstrapError> {
    let normalized = raw.trim().to_lowercase();
    let bytes = normalized.as_bytes();

    if bytes.len() < MIN_USERNAME_BYTES || bytes.len() > MAX_USERNAME_BYTES {
        return Err(BootstrapError::InvalidUsername);
    }
    if !matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9') {
        return Err(BootstrapError::InvalidUsername);
    }
    if !bytes
        .iter()
        .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
    {
        return Err(BootstrapError::InvalidUsername);
    }

    Ok(normalized)
}

fn read_password_file(path: &Path) -> Result<String, BootstrapError> {
    let metadata = std::fs::metadata(path).map_err(|_| BootstrapError::PasswordFileUnavailable)?;
    if !metadata.is_file() || metadata.len() > MAX_SECRET_FILE_BYTES {
        return Err(BootstrapError::PasswordFileUnavailable);
    }

    let mut secret =
        std::fs::read_to_string(path).map_err(|_| BootstrapError::PasswordFileUnavailable)?;

    // Secret Manager mounts commonly append one trailing newline. Strip only
    // trailing line endings so intentional leading/trailing spaces survive.
    while secret.ends_with('\n') || secret.ends_with('\r') {
        secret.pop();
    }

    if secret.trim().is_empty() {
        return Err(BootstrapError::MissingPassword);
    }

    Ok(secret)
}

fn new_account_id() -> String {
    let mut bytes = [0u8; ACCOUNT_ID_BYTES];
    OsRng.fill_bytes(&mut bytes);

    let mut id = String::with_capacity(ACCOUNT_ID_BYTES * 2);
    for byte in bytes {
        // Writing to a String cannot fail.
        let _ = write!(id, "{byte:02x}");
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_ids_are_unique_hex_and_do_not_expose_credentials() {
        let first = new_account_id();
        let second = new_account_id();
        assert_eq!(first.len(), ACCOUNT_ID_BYTES * 2);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn error_messages_are_stable_and_sanitized() {
        let error =
            BootstrapConfig::from_parts("admin", "short".to_owned()).expect_err("weak password");
        assert!(!error.to_string().contains("short"), "{error}");
        assert!(!format!("{error:?}").contains("short"), "{error:?}");
    }
}
