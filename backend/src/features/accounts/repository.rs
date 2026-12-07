//! SQL-backed account repository.
//!
//! All statements are parameterized. Mutations use `BEGIN IMMEDIATE` so the
//! final-active-superadmin check and the mutation are one serialized unit even
//! when two service instances use independent database connections.

use rand_core::{OsRng, RngCore};

use super::{
    validate_assigned_room, validate_username, Account, AccountError, AccountPatch, NewAccount,
};
use crate::auth::{password, AccountRecord, Role};
use crate::storage::{Row, SqlValue, StorageError, Store, Transaction, TransactionMode};

const SELECT_COLUMNS: &str = "SELECT id, username, password_hash, role, assigned_room, active, \
                              session_version, created_at, updated_at FROM accounts";

/// Outcome of a conditional password-hash upgrade.
///
/// The upgrade is a compare-and-swap on the stored hash and the account's
/// security state. It is deliberately not a credential change: a successful
/// parameter-only rehash leaves `session_version` untouched, while a
/// concurrent reset, revoke, or delete makes the swap lose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordUpgradeOutcome {
    /// The expected security state still held and the replacement hash was
    /// persisted.
    Applied,
    /// The account is missing, inactive, or its hash/session version changed
    /// after the caller read it. Nothing was written.
    SecurityStateChanged,
}

/// Async account repository over the existing storage adapter.
///
/// Cheap to clone because [`Store`] is cheap to clone.
#[derive(Clone)]
pub struct AccountRepository {
    store: Store,
}

impl AccountRepository {
    pub fn new(store: Store) -> Self {
        Self { store }
    }

    /// Access to the underlying store for coordinator wiring and diagnostics.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Returns all accounts in insertion order using the public projection.
    pub async fn list(&self) -> Result<Vec<Account>, AccountError> {
        let rows = self
            .store
            .query(&format!("{SELECT_COLUMNS} ORDER BY rowid"), &[])
            .await
            .map_err(storage_error)?;
        rows.iter()
            .map(|row| StoredAccount::from_row(row).map(|stored| stored.public))
            .collect()
    }

    /// Returns one public account, if present.
    pub async fn get(&self, id: &str) -> Result<Option<Account>, AccountError> {
        let row = self
            .store
            .query_one(
                &format!("{SELECT_COLUMNS} WHERE id = ?1"),
                &[SqlValue::Text(id.to_owned())],
            )
            .await
            .map_err(storage_error)?;
        row.as_ref()
            .map(StoredAccount::from_row)
            .transpose()
            .map(|stored| stored.map(|stored| stored.public))
    }

    /// Looks up the full internal record by normalized username.
    ///
    /// The auth core reloads this record on every session resolution so disable
    /// and session-version revocation take effect immediately.
    pub async fn find_account_by_username(
        &self,
        username: &str,
    ) -> Result<Option<AccountRecord>, AccountError> {
        let normalized = password::normalize_username(username);
        if normalized.is_empty() {
            return Ok(None);
        }
        let row = self
            .store
            .query_one(
                &format!("{SELECT_COLUMNS} WHERE username = ?1"),
                &[SqlValue::Text(normalized)],
            )
            .await
            .map_err(storage_error)?;
        row.as_ref()
            .map(StoredAccount::from_row)
            .transpose()
            .map(|stored| stored.map(StoredAccount::into_record))
    }

    /// Looks up the full internal record by id.
    pub async fn find_account_by_id(
        &self,
        id: &str,
    ) -> Result<Option<AccountRecord>, AccountError> {
        let row = self
            .store
            .query_one(
                &format!("{SELECT_COLUMNS} WHERE id = ?1"),
                &[SqlValue::Text(id.to_owned())],
            )
            .await
            .map_err(storage_error)?;
        row.as_ref()
            .map(StoredAccount::from_row)
            .transpose()
            .map(|stored| stored.map(StoredAccount::into_record))
    }

    /// Creates an account. The username is normalized and password-hashed
    /// before the transaction opens, so the write lock is held only for the
    /// uniqueness check and insert.
    pub async fn create(&self, new: NewAccount) -> Result<Account, AccountError> {
        let username = validate_username(&new.username)?;
        let assigned_room = validate_assigned_room(&new.assigned_room)?;
        validate_new_password(&new.password)?;
        // Argon2id is intentionally expensive; keep it off the async runtime.
        let password = new.password.clone();
        let password_hash = tokio::task::spawn_blocking(move || password::hash_password(&password))
            .await
            .map_err(|_| AccountError::Storage)?
            .map_err(|_| AccountError::Storage)?;
        let id = new_account_id()?;

        let transaction = self
            .store
            .begin(TransactionMode::Immediate)
            .await
            .map_err(storage_error)?;

        let result = create_in_transaction(
            &transaction,
            &id,
            &username,
            &password_hash,
            new.role,
            &assigned_room,
            new.active,
        )
        .await;

        commit_or_rollback(transaction, result).await
    }

    /// Applies a partial update atomically.
    ///
    /// Rules, in legacy order:
    /// 1. missing account -> `NotFound`;
    /// 2. duplicate normalized username -> `UsernameTaken`;
    /// 3. self demotion/disable -> `SelfProtected`;
    /// 4. removing the final active superadmin -> `LastSuperadmin`;
    /// 5. otherwise update and bump `session_version` for any material change.
    pub async fn update(
        &self,
        id: &str,
        patch: AccountPatch,
        actor_id: &str,
    ) -> Result<Account, AccountError> {
        let new_username = match patch.username.as_deref() {
            Some(username) => Some(validate_username(username)?),
            None => None,
        };
        let new_assigned_room = match patch.assigned_room.as_deref() {
            Some(room) => Some(validate_assigned_room(room)?),
            None => None,
        };
        let new_hash = match patch.password.as_deref() {
            Some(value) => {
                validate_new_password(value)?;
                let password = value.to_owned();
                Some(
                    tokio::task::spawn_blocking(move || password::hash_password(&password))
                        .await
                        .map_err(|_| AccountError::Storage)?
                        .map_err(|_| AccountError::Storage)?,
                )
            }
            None => None,
        };

        let transaction = self
            .store
            .begin(TransactionMode::Immediate)
            .await
            .map_err(storage_error)?;

        let result = update_in_transaction(
            &transaction,
            id,
            actor_id,
            &patch,
            new_username,
            new_assigned_room,
            new_hash,
        )
        .await;

        commit_or_rollback(transaction, result).await
    }

    /// Deletes an account atomically, protecting self-deletion and the final
    /// active superadmin.
    pub async fn delete(&self, id: &str, actor_id: &str) -> Result<(), AccountError> {
        let transaction = self
            .store
            .begin(TransactionMode::Immediate)
            .await
            .map_err(storage_error)?;

        let result = delete_in_transaction(&transaction, id, actor_id).await;
        commit_or_rollback(transaction, result).await
    }

    /// Replaces a stored password hash only when the caller's snapshot still
    /// matches the account's security state.
    ///
    /// The read, comparison, write, and commit run in one `BEGIN IMMEDIATE`
    /// transaction. Independent service instances therefore serialize, so a
    /// password reset, revocation, disable, role change, or concurrent upgrade
    /// that committed first makes this call return
    /// [`PasswordUpgradeOutcome::SecurityStateChanged`] without writing
    /// anything. A failed or losing upgrade can never overwrite another
    /// writer's hash.
    ///
    /// `session_version` is intentionally not bumped: rehashing the same
    /// verified password with stronger parameters is not a credential change.
    pub async fn upgrade_password_hash_if_current(
        &self,
        id: &str,
        expected_password_hash: &str,
        expected_session_version: i64,
        new_password_hash: &str,
    ) -> Result<PasswordUpgradeOutcome, AccountError> {
        let transaction = self
            .store
            .begin(TransactionMode::Immediate)
            .await
            .map_err(storage_error)?;

        let result = upgrade_password_in_transaction(
            &transaction,
            id,
            expected_password_hash,
            expected_session_version,
            new_password_hash,
        )
        .await;

        commit_or_rollback(transaction, result).await
    }
}

// ---------------------------------------------------------------------------
// Transaction bodies
// ---------------------------------------------------------------------------

async fn create_in_transaction(
    transaction: &Transaction,
    id: &str,
    username: &str,
    password_hash: &str,
    role: Role,
    assigned_room: &str,
    active: bool,
) -> Result<Account, AccountError> {
    let existing = transaction
        .query_one(
            "SELECT 1 AS present FROM accounts WHERE username = ?1",
            &[SqlValue::Text(username.to_owned())],
        )
        .await
        .map_err(storage_error)?;
    if existing.is_some() {
        return Err(AccountError::UsernameTaken);
    }

    let inserted = transaction
        .execute(
            "INSERT INTO accounts (id, username, password_hash, role, assigned_room, active) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            &[
                SqlValue::Text(id.to_owned()),
                SqlValue::Text(username.to_owned()),
                SqlValue::Text(password_hash.to_owned()),
                SqlValue::Text(role.as_str().to_owned()),
                SqlValue::Text(assigned_room.to_owned()),
                SqlValue::Integer(i64::from(active)),
            ],
        )
        .await;

    match inserted {
        Ok(_) => {}
        Err(StorageError::Conflict) => return Err(AccountError::UsernameTaken),
        Err(error) => return Err(storage_error(error)),
    }

    let row = transaction
        .query_one(
            &format!("{SELECT_COLUMNS} WHERE id = ?1"),
            &[SqlValue::Text(id.to_owned())],
        )
        .await
        .map_err(storage_error)?
        .ok_or(AccountError::Corrupt)?;

    StoredAccount::from_row(&row).map(|stored| stored.public)
}

async fn update_in_transaction(
    transaction: &Transaction,
    id: &str,
    actor_id: &str,
    patch: &AccountPatch,
    new_username: Option<String>,
    new_assigned_room: Option<String>,
    new_hash: Option<String>,
) -> Result<Account, AccountError> {
    let existing = load_stored(transaction, id)
        .await?
        .ok_or(AccountError::NotFound)?;

    if let Some(username) = new_username.as_deref() {
        if username != existing.public.username {
            let duplicate = transaction
                .query_one(
                    "SELECT id FROM accounts WHERE username = ?1 AND id <> ?2",
                    &[
                        SqlValue::Text(username.to_owned()),
                        SqlValue::Text(id.to_owned()),
                    ],
                )
                .await
                .map_err(storage_error)?;
            if duplicate.is_some() {
                return Err(AccountError::UsernameTaken);
            }
        }
    }

    if id == actor_id {
        if existing.public.role == Role::Superadmin
            && patch.role.is_some_and(|role| role != Role::Superadmin)
        {
            return Err(AccountError::SelfProtected);
        }
        if patch.active == Some(false) {
            return Err(AccountError::SelfProtected);
        }
    }

    let next_role = patch.role.unwrap_or(existing.public.role);
    let next_active = patch.active.unwrap_or(existing.public.active);

    let removing_active_superadmin = existing.public.role == Role::Superadmin
        && existing.public.active
        && (next_role != Role::Superadmin || !next_active);
    if removing_active_superadmin && count_active_superadmins(transaction).await? <= 1 {
        return Err(AccountError::LastSuperadmin);
    }

    let username_changed = new_username
        .as_deref()
        .is_some_and(|username| username != existing.public.username);
    let password_changed = new_hash.is_some();
    let role_changed = patch.role.is_some_and(|role| role != existing.public.role);
    let active_changed = patch
        .active
        .is_some_and(|active| active != existing.public.active);
    let bump_session_version =
        username_changed || password_changed || role_changed || active_changed;

    let username = new_username.unwrap_or_else(|| existing.public.username.clone());
    let assigned_room = new_assigned_room.unwrap_or_else(|| existing.public.assigned_room.clone());
    let password_hash = new_hash.unwrap_or_else(|| existing.password_hash.clone());
    let session_version = existing.session_version + i64::from(bump_session_version);

    let updated = transaction
        .execute(
            "UPDATE accounts SET username = ?1, password_hash = ?2, role = ?3, \
             assigned_room = ?4, active = ?5, session_version = ?6, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?7",
            &[
                SqlValue::Text(username),
                SqlValue::Text(password_hash),
                SqlValue::Text(next_role.as_str().to_owned()),
                SqlValue::Text(assigned_room),
                SqlValue::Integer(i64::from(next_active)),
                SqlValue::Integer(session_version),
                SqlValue::Text(id.to_owned()),
            ],
        )
        .await;

    match updated {
        Ok(_) => {}
        Err(StorageError::Conflict) if username_changed => return Err(AccountError::UsernameTaken),
        Err(error) => return Err(storage_error(error)),
    }

    let row = transaction
        .query_one(
            &format!("{SELECT_COLUMNS} WHERE id = ?1"),
            &[SqlValue::Text(id.to_owned())],
        )
        .await
        .map_err(storage_error)?
        .ok_or(AccountError::Corrupt)?;

    StoredAccount::from_row(&row).map(|stored| stored.public)
}

async fn delete_in_transaction(
    transaction: &Transaction,
    id: &str,
    actor_id: &str,
) -> Result<(), AccountError> {
    let existing = load_stored(transaction, id)
        .await?
        .ok_or(AccountError::NotFound)?;

    if id == actor_id {
        return Err(AccountError::SelfDelete);
    }

    if existing.public.role == Role::Superadmin
        && existing.public.active
        && count_active_superadmins(transaction).await? <= 1
    {
        return Err(AccountError::LastSuperadminDelete);
    }

    let deleted = transaction
        .execute(
            "DELETE FROM accounts WHERE id = ?1",
            &[SqlValue::Text(id.to_owned())],
        )
        .await
        .map_err(storage_error)?;
    if deleted == 0 {
        return Err(AccountError::NotFound);
    }
    Ok(())
}

async fn upgrade_password_in_transaction(
    transaction: &Transaction,
    id: &str,
    expected_password_hash: &str,
    expected_session_version: i64,
    new_password_hash: &str,
) -> Result<PasswordUpgradeOutcome, AccountError> {
    let Some(existing) = load_stored(transaction, id).await? else {
        return Ok(PasswordUpgradeOutcome::SecurityStateChanged);
    };

    if !existing.public.active
        || existing.session_version != expected_session_version
        || existing.password_hash != expected_password_hash
    {
        return Ok(PasswordUpgradeOutcome::SecurityStateChanged);
    }

    // The WHERE clause repeats the precondition so even a future caller that
    // forgets the transaction cannot turn this into an unconditional write.
    let updated = transaction
        .execute(
            "UPDATE accounts SET password_hash = ?1, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
             WHERE id = ?2 AND password_hash = ?3 AND session_version = ?4 AND active = 1",
            &[
                SqlValue::Text(new_password_hash.to_owned()),
                SqlValue::Text(id.to_owned()),
                SqlValue::Text(expected_password_hash.to_owned()),
                SqlValue::Integer(expected_session_version),
            ],
        )
        .await
        .map_err(storage_error)?;

    if updated == 0 {
        return Ok(PasswordUpgradeOutcome::SecurityStateChanged);
    }

    Ok(PasswordUpgradeOutcome::Applied)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn load_stored(
    transaction: &Transaction,
    id: &str,
) -> Result<Option<StoredAccount>, AccountError> {
    let row = transaction
        .query_one(
            &format!("{SELECT_COLUMNS} WHERE id = ?1"),
            &[SqlValue::Text(id.to_owned())],
        )
        .await
        .map_err(storage_error)?;
    row.as_ref().map(StoredAccount::from_row).transpose()
}

async fn count_active_superadmins(transaction: &Transaction) -> Result<i64, AccountError> {
    let row = transaction
        .query_one(
            "SELECT count(*) AS total FROM accounts WHERE role = 'superadmin' AND active = 1",
            &[],
        )
        .await
        .map_err(storage_error)?
        .ok_or(AccountError::Corrupt)?;
    row.integer("total").ok_or(AccountError::Corrupt)
}

async fn commit_or_rollback<T>(
    transaction: Transaction,
    result: Result<T, AccountError>,
) -> Result<T, AccountError> {
    match result {
        Ok(value) => {
            transaction.commit().await.map_err(storage_error)?;
            Ok(value)
        }
        Err(error) => {
            // Preserve the original domain error if rollback also fails.
            let _ = transaction.rollback().await;
            Err(error)
        }
    }
}

fn validate_new_password(password: &str) -> Result<(), AccountError> {
    password::validate_new_password(password).map_err(|error| match error {
        password::PasswordPolicyError::TooShort => AccountError::PasswordTooShort,
        password::PasswordPolicyError::TooLong => AccountError::PasswordTooLong,
    })
}

fn storage_error(_: StorageError) -> AccountError {
    AccountError::Storage
}

/// Full stored row used internally. Never serialized.
struct StoredAccount {
    public: Account,
    password_hash: String,
    session_version: i64,
}

impl StoredAccount {
    fn from_row(row: &Row) -> Result<Self, AccountError> {
        let role = row
            .text("role")
            .and_then(Role::parse)
            .ok_or(AccountError::Corrupt)?;
        let active = match row.integer("active") {
            Some(0) => false,
            Some(1) => true,
            _ => return Err(AccountError::Corrupt),
        };
        let session_version = row
            .integer("session_version")
            .filter(|value| *value >= 0)
            .ok_or(AccountError::Corrupt)?;
        let password_hash = row
            .text("password_hash")
            .filter(|value| !value.is_empty())
            .ok_or(AccountError::Corrupt)?
            .to_owned();

        Ok(Self {
            public: Account {
                id: text(row, "id")?,
                username: text(row, "username")?,
                role,
                assigned_room: row.text("assigned_room").unwrap_or("").to_owned(),
                active,
                created_at: text(row, "created_at")?,
                updated_at: text(row, "updated_at")?,
            },
            password_hash,
            session_version,
        })
    }

    fn into_record(self) -> AccountRecord {
        AccountRecord {
            id: self.public.id,
            username: self.public.username,
            role: self.public.role,
            assigned_room: self.public.assigned_room,
            active: self.public.active,
            session_version: self.session_version,
            password_hash: self.password_hash,
        }
    }
}

fn text(row: &Row, column: &str) -> Result<String, AccountError> {
    row.text(column)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or(AccountError::Corrupt)
}

/// Generates the legacy-format random UUID account id.
fn new_account_id() -> Result<String, AccountError> {
    use std::fmt::Write as _;

    let mut rng = OsRng;
    let mut bytes = [0u8; 16];
    rng.try_fill_bytes(&mut bytes)
        .map_err(|_| AccountError::Storage)?;
    // RFC 4122 version 4 and variant bits.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    let mut output = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            output.push('-');
        }
        let _ = write!(output, "{byte:02x}");
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::new_account_id;

    #[test]
    fn generated_ids_are_uuid_version_four_shaped() {
        let first = new_account_id().expect("id");
        let second = new_account_id().expect("id");
        assert_ne!(first, second);
        assert_eq!(first.len(), 36);
        let groups: Vec<&str> = first.split('-').collect();
        assert_eq!(
            groups.iter().map(|group| group.len()).collect::<Vec<_>>(),
            vec![8, 4, 4, 4, 12]
        );
        assert!(groups[2].starts_with('4'));
        assert!(matches!(
            groups[3].chars().next(),
            Some('8' | '9' | 'a' | 'b')
        ));
        assert!(first
            .chars()
            .all(|character| character.is_ascii_hexdigit() || character == '-'));
    }
}
