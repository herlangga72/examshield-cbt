//! SQL-backed portal settings repository.
//!
//! The `settings` table has at most one row, keyed by [`PORTAL_SETTINGS_ID`].
//! Updates are single-column writes so a teacher webhook change cannot clobber
//! the global form URL and vice versa. All values are bound parameters.
//!
//! A missing row is not an error: the legacy store returns defaults with
//! `initialized:true` and a fresh `updatedAt`. The timestamp is read from the
//! database itself so the local clock of the service instance does not leak into
//! the response shape.

use super::{
    validate_google_form_url, validate_webhook_url, Settings, SettingsError, PORTAL_SETTINGS_ID,
};
use crate::storage::{Row, SqlValue, StorageError, Store, TransactionMode};

const SELECT_SETTINGS_SQL: &str = "SELECT google_form_url, webhook_url, initialized, updated_at \
     FROM settings WHERE id = ?1";

const NOW_SQL: &str = "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now') AS now";

const ENSURE_ROW_SQL: &str = "INSERT INTO settings (id) VALUES (?1) ON CONFLICT(id) DO NOTHING";

const UPDATE_WEBHOOK_SQL: &str = "UPDATE settings SET webhook_url = ?2, \
     updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1";

const UPDATE_FORM_URL_SQL: &str = "UPDATE settings SET google_form_url = ?2, \
     updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1";

/// Settings persistence bound to one [`Store`].
///
/// Cheap to clone because [`Store`] is cheap to clone.
#[derive(Clone)]
pub struct SettingsRepository {
    store: Store,
}

impl SettingsRepository {
    pub fn new(store: Store) -> Self {
        Self { store }
    }

    /// Access to the underlying store for coordinator wiring and diagnostics.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Reads the full stored settings object.
    ///
    /// When the row has not been created yet, returns the legacy defaults and
    /// does not write a row as a side effect.
    pub async fn get(&self) -> Result<Settings, SettingsError> {
        if let Some(row) = self
            .store
            .query_one(
                SELECT_SETTINGS_SQL,
                &[SqlValue::Text(PORTAL_SETTINGS_ID.to_owned())],
            )
            .await
            .map_err(storage_error)?
        {
            return Settings::from_row(&row);
        }

        let now = self
            .store
            .query_one(NOW_SQL, &[])
            .await
            .map_err(storage_error)?
            .and_then(|row| row.text("now").map(str::to_owned))
            .ok_or(SettingsError::Corrupt)?;

        Ok(Settings {
            google_form_url: String::new(),
            webhook_url: String::new(),
            initialized: true,
            updated_at: now,
        })
    }

    /// Applies the teacher `{webhookUrl}` patch and returns the full stored
    /// object.
    pub async fn update_webhook_url(&self, raw: &str) -> Result<Settings, SettingsError> {
        let webhook_url = validate_webhook_url(raw)?;
        self.write_and_read(UPDATE_WEBHOOK_SQL, &webhook_url).await
    }

    /// Applies the superadmin `{googleFormUrl}` patch and returns the full
    /// stored object.
    pub async fn update_google_form_url(&self, raw: &str) -> Result<Settings, SettingsError> {
        let google_form_url = validate_google_form_url(raw)?;
        self.write_and_read(UPDATE_FORM_URL_SQL, &google_form_url)
            .await
    }

    async fn write_and_read(
        &self,
        update_sql: &'static str,
        value: &str,
    ) -> Result<Settings, SettingsError> {
        let transaction = self
            .store
            .begin(TransactionMode::Immediate)
            .await
            .map_err(storage_error)?;

        let result = async {
            transaction
                .execute(
                    ENSURE_ROW_SQL,
                    &[SqlValue::Text(PORTAL_SETTINGS_ID.to_owned())],
                )
                .await
                .map_err(storage_error)?;

            let affected = transaction
                .execute(
                    update_sql,
                    &[
                        SqlValue::Text(PORTAL_SETTINGS_ID.to_owned()),
                        SqlValue::Text(value.to_owned()),
                    ],
                )
                .await
                .map_err(storage_error)?;
            if affected != 1 {
                return Err(SettingsError::Corrupt);
            }

            let row = transaction
                .query_one(
                    SELECT_SETTINGS_SQL,
                    &[SqlValue::Text(PORTAL_SETTINGS_ID.to_owned())],
                )
                .await
                .map_err(storage_error)?
                .ok_or(SettingsError::Corrupt)?;
            Settings::from_row(&row)
        }
        .await;

        match result {
            Ok(settings) => {
                transaction.commit().await.map_err(storage_error)?;
                Ok(settings)
            }
            Err(error) => {
                // Preserve the domain error if rollback also fails.
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }
}

impl Settings {
    fn from_row(row: &Row) -> Result<Self, SettingsError> {
        let google_form_url = required_text(row, "google_form_url")?;
        let webhook_url = required_text(row, "webhook_url")?;
        let initialized = match row.integer("initialized") {
            Some(0) => false,
            Some(1) => true,
            _ => return Err(SettingsError::Corrupt),
        };
        let updated_at = required_text(row, "updated_at")?;
        Ok(Self {
            google_form_url,
            webhook_url,
            initialized,
            updated_at,
        })
    }
}

fn required_text(row: &Row, column: &str) -> Result<String, SettingsError> {
    row.text(column)
        .map(str::to_owned)
        .ok_or(SettingsError::Corrupt)
}

fn storage_error(_: StorageError) -> SettingsError {
    SettingsError::Storage
}
