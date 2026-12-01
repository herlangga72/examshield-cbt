//! SQL-backed audit log reads.
//!
//! All statements are parameterized. The repository is read-only: audit rows
//! are appended by the attempt lifecycle inside the same transaction as the
//! state transition they describe, and the committed schema rejects updates and
//! deletes.

use super::{
    clamp_log_limit, AuditError, AuditLog, AuditLogPage, ViolationsLogPage,
    VIOLATIONS_PAGE_LOG_LIMIT,
};
use crate::storage::{Row, SqlValue, StorageError, Store};

const SELECT_LOGS_SQL: &str = "SELECT id, created_at, \"timestamp\", student_name, nisn, subject, \
     reason AS violation_type, total_violations, kind, attempt_id \
     FROM logs ORDER BY created_at DESC, rowid DESC LIMIT ?1";
const SELECT_LOGS_IN_ROOM_SQL: &str =
    "SELECT l.id, l.created_at, l.\"timestamp\", l.student_name, l.nisn, l.subject, \
            l.reason AS violation_type, l.total_violations, l.kind, l.attempt_id \
     FROM logs l JOIN attempts a ON a.id = l.attempt_id \
     WHERE (a.exam_room = ?1 \
            OR (a.exam_room <> '' AND CAST(a.exam_room AS INTEGER) = CAST(?1 AS INTEGER))) \
     ORDER BY l.created_at DESC, l.rowid DESC LIMIT ?2";

/// Audit log persistence bound to one [`Store`].
///
/// Cheap to clone because [`Store`] is cheap to clone.
#[derive(Clone)]
pub struct AuditRepository {
    store: Store,
}

impl AuditRepository {
    pub fn new(store: Store) -> Self {
        Self { store }
    }

    /// Access to the underlying store for coordinator wiring and diagnostics.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Returns up to `limit` rows, newest first.
    ///
    /// The route layer is responsible for the documented 1..=1000 clamp. This
    /// method still applies the legacy `Math.max(1, limit)` floor so a direct
    /// caller cannot accidentally request zero rows.
    pub async fn list_recent(&self, limit: u32) -> Result<Vec<AuditLog>, AuditError> {
        self.list_recent_in_room(limit, None).await
    }

    /// Returns up to `limit` rows for one exam room, newest first.
    ///
    /// Logs without an attempt cannot be attributed to a room, so a scoped
    /// teacher never sees them.
    pub async fn list_recent_in_room(
        &self,
        limit: u32,
        exam_room: Option<&str>,
    ) -> Result<Vec<AuditLog>, AuditError> {
        let limit = limit.max(1);
        let rows = match exam_room {
            Some(room) => self
                .store
                .query(
                    SELECT_LOGS_IN_ROOM_SQL,
                    &[
                        SqlValue::Text(room.to_owned()),
                        SqlValue::Integer(i64::from(limit)),
                    ],
                )
                .await
                .map_err(storage_error)?,
            None => self
                .store
                .query(SELECT_LOGS_SQL, &[SqlValue::Integer(i64::from(limit))])
                .await
                .map_err(storage_error)?,
        };
        rows.iter().map(AuditLog::from_row).collect()
    }

    /// `GET /api/logs`: parses and clamps `limit`, then returns `{logs,limit}`.
    pub async fn list_page(
        &self,
        requested_limit: Option<&str>,
    ) -> Result<AuditLogPage, AuditError> {
        self.list_page_in_room(requested_limit, None).await
    }

    /// `GET /api/logs` restricted to one exam room.
    pub async fn list_page_in_room(
        &self,
        requested_limit: Option<&str>,
        exam_room: Option<&str>,
    ) -> Result<AuditLogPage, AuditError> {
        let limit = clamp_log_limit(requested_limit);
        Ok(AuditLogPage {
            logs: self.list_recent_in_room(limit, exam_room).await?,
            limit,
        })
    }

    /// `/teacher/violations`: newest 500 rows plus the legacy truncation flag.
    ///
    /// `truncated` is true when the returned count equals the limit, matching
    /// the legacy page load even when exactly that many rows exist.
    pub async fn violations_page(&self) -> Result<ViolationsLogPage, AuditError> {
        self.violations_page_in_room(None).await
    }

    /// `/teacher/violations` restricted to one exam room.
    pub async fn violations_page_in_room(
        &self,
        exam_room: Option<&str>,
    ) -> Result<ViolationsLogPage, AuditError> {
        self.violations_page_with_limit_in_room(VIOLATIONS_PAGE_LOG_LIMIT, exam_room)
            .await
    }

    /// Testable variant of [`Self::violations_page`] with an explicit limit.
    pub async fn violations_page_with_limit(
        &self,
        limit: u32,
    ) -> Result<ViolationsLogPage, AuditError> {
        self.violations_page_with_limit_in_room(limit, None).await
    }

    /// Testable room-scoped variant of [`Self::violations_page`].
    pub async fn violations_page_with_limit_in_room(
        &self,
        limit: u32,
        exam_room: Option<&str>,
    ) -> Result<ViolationsLogPage, AuditError> {
        let limit = limit.max(1);
        let logs = self.list_recent_in_room(limit, exam_room).await?;
        let truncated = logs.len() as u32 == limit;
        Ok(ViolationsLogPage {
            logs,
            log_limit: limit,
            truncated,
        })
    }
}

impl AuditLog {
    fn from_row(row: &Row) -> Result<Self, AuditError> {
        Ok(Self {
            id: required_text(row, "id")?,
            created_at: required_text(row, "created_at")?,
            timestamp: required_text(row, "timestamp")?,
            student_name: required_text(row, "student_name")?,
            nisn: required_text(row, "nisn")?,
            subject: required_text(row, "subject")?,
            violation_type: required_text(row, "violation_type")?,
            total_violations: row
                .integer("total_violations")
                .filter(|value| *value >= 0)
                .ok_or(AuditError::Corrupt)?,
            kind: optional_text(row, "kind"),
            attempt_id: optional_text(row, "attempt_id"),
        })
    }
}

fn required_text(row: &Row, column: &str) -> Result<String, AuditError> {
    row.text(column)
        .map(str::to_owned)
        .ok_or(AuditError::Corrupt)
}

fn optional_text(row: &Row, column: &str) -> Option<String> {
    row.text(column).map(str::to_owned)
}

fn storage_error(_: StorageError) -> AuditError {
    AuditError::Storage
}
