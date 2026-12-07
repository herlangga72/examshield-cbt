//! Monotonic-revision monitoring reads.
//!
//! The committed [`crate::monitoring::repository`] delta feed keys on the
//! application supplied `updated_at` wall clock. A row updated after a
//! watermark was captured with an equal or earlier clock is therefore
//! invisible to that feed. This module is the additive replacement:
//!
//! * `0003_monitoring_revision.sql` adds `attempts.revision` and assigns it
//!   from a single counter row in the same SQLite write transaction as the row
//!   mutation.
//! * A snapshot captures `MAX(revision)` as an inclusive upper bound.
//! * A delta reads `revision > after_revision` ordered by `(revision, id)`.
//!
//! Because the revision never depends on a host clock, equal and regressed
//! `updated_at` writes are delivered by the next delta. A truncated page never
//! exposes [`RevisionPage::next_revision`]; the caller persists it only after
//! the captured bound is fully drained.
//!
//! # Guarantee
//!
//! Under SQLite's serialized write transactions, every accepted insert or
//! update commits with a strictly larger revision than every write committed
//! before it. A reader that persists `next_revision` after a complete drain
//! observes every later committed change on a subsequent delta, regardless of
//! its `updated_at` value.
//!
//! The guarantee is about changes to rows that still exist. Attempts are
//! retained as audit context and the migration rejects hard deletes; if
//! retention policy changes, add a durable tombstone ledger before allowing a
//! delete, otherwise a removed row cannot be signalled by a revision.
//!
//! # API integration
//!
//! These reads are transport-free. The monitoring handler should accept an
//! additive `revision` query parameter, use [`RevisionRequest::full`] when it
//! is absent (a fresh full snapshot), and expose the additive
//! `nextRevision` response field. It must keep the existing wall-clock response
//! fields for clients that have not adopted the revision watermark. A client
//! only switches to [`RevisionRequest::delta`] after it has persisted a
//! `next_revision` from a complete snapshot.
//!
//! This module is not registered in `monitoring/mod.rs` by this change because
//! module wiring is owned by a separate integration step.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};

use crate::attempts::model::AttemptStatus;
use crate::monitoring::cursor::{clamp_page_size, CursorError, Listing};
use crate::monitoring::repository::{MonitoringAttempt, MonitoringError, PageCompletion, PageMode};
use crate::settings::PolicyCache;
use crate::storage::{Row, SqlValue, Store};

/// Migration version that creates the revision column and triggers.
pub const SCHEMA_VERSION: &str = "0003_monitoring_revision";
/// Reviewed SQL applied by the migration runner after `0002_rate_limits`.
pub const SCHEMA_SQL: &str = include_str!("../../../migrations/0003_monitoring_revision.sql");

/// Returns whether an opaque `cursor` token belongs to the revision feed.
///
/// The legacy [`crate::monitoring::cursor::SnapshotCursor`] and revision cursor
/// have different JSON shapes, so the monitoring handler can route an additive
/// `cursor` continuation without adding a second cursor parameter. A malformed
/// token returns `false` and is rejected by whichever decoder the handler
/// chooses.
pub fn is_revision_cursor(token: &str) -> bool {
    RevisionCursor::decode(token).is_ok()
}

const CURSOR_VERSION: u8 = 1;
const MAX_TOKEN_LENGTH: usize = 4_096;
const MAX_ID_LENGTH: usize = 128;
const MAX_STATUS_LENGTH: usize = 20;

const ATTEMPT_COLUMNS: &str = "id, exam_id, subject, student_name, nisn, exam_room, status, \
     started_at, deadline, violations, strikes, unlock_count, unlock_code, resume_count, \
     extension_count, extended_ms, last_extended_at, last_extension_reason, \
     last_violation_at, last_violation_reason, ended_at, exit_reason, created_at, updated_at";

/// Input for one revision snapshot or delta page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevisionRequest {
    /// Persisted delta watermark. `None` starts a full snapshot.
    pub after_revision: Option<i64>,
    /// Opaque continuation token from a previous page.
    pub cursor: Option<String>,
    /// Page size. Clamped to 1..=500; defaults to 200.
    pub limit: Option<usize>,
    /// Exact stored-status filter, applied after the effective-status
    /// projection to preserve the legacy `GET /api/attempts` behavior. The
    /// legacy `open` deadline-ordered listing is not a revision mode; callers
    /// keep using the existing open query for it.
    pub status: Option<String>,
    /// Server clock for effective status and `remainingSeconds`.
    pub now_ms: i64,
}

impl RevisionRequest {
    /// Starts a fresh full snapshot. The returned `next_revision` becomes the
    /// delta watermark once every page is drained.
    pub fn full(now_ms: i64) -> Self {
        Self {
            after_revision: None,
            cursor: None,
            limit: None,
            status: None,
            now_ms,
        }
    }

    /// Starts a delta after a previously persisted revision watermark.
    pub fn delta(after_revision: i64, now_ms: i64) -> Self {
        Self {
            after_revision: Some(after_revision),
            cursor: None,
            limit: None,
            status: None,
            now_ms,
        }
    }

    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn with_cursor(mut self, cursor: impl Into<String>) -> Self {
        self.cursor = Some(cursor.into());
        self
    }

    pub fn with_status(mut self, status: impl Into<String>) -> Self {
        self.status = Some(status.into());
        self
    }
}

/// One page of revision-based attempts plus the snapshot watermark.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevisionPage {
    pub attempts: Vec<MonitoringAttempt>,
    pub server_now: i64,
    pub mode: PageMode,
    /// Set only while more rows remain inside the captured bound.
    pub next_cursor: Option<String>,
    /// Set only after the captured bound was drained. Persist this value as
    /// the next delta's `after_revision`.
    pub next_revision: Option<i64>,
    pub completion: PageCompletion,
}

/// SQL-backed revision reader. Cheap to clone because [`Store`] is cheap.
#[derive(Clone)]
pub struct RevisionRepository {
    store: Store,
    policy: PolicyCache,
}

impl RevisionRepository {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            policy: PolicyCache::new(),
        }
    }

    /// Shares the process policy cache with this repository.
    pub fn with_policy(mut self, policy: PolicyCache) -> Self {
        self.policy = policy;
        self
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Reads one full snapshot or revision delta page.
    pub async fn revision_page(
        &self,
        request: RevisionRequest,
    ) -> Result<RevisionPage, MonitoringError> {
        let policy = self.policy.get(&self.store).await;
        let (cursor, page_size) = match request.cursor.as_deref() {
            Some(token) => {
                let cursor = RevisionCursor::decode(token)?;
                let page_size = cursor.page_size;
                (cursor, page_size)
            }
            None => {
                let page_size = clamp_page_size(request.limit);
                let status = normalise_status(request.status.as_deref())?;
                let listing = if request.after_revision.is_some() {
                    Listing::Delta
                } else {
                    Listing::Full
                };
                let after_revision = request.after_revision.unwrap_or(-1);
                if after_revision < -1 {
                    return Err(CursorError::InvalidLowerBound.into());
                }

                let (mut bound_revision, mut bound_id) = self.capture_bound().await?;
                // A caller may already hold a watermark newer than the newest
                // stored revision. Never move the persisted watermark
                // backwards.
                if listing == Listing::Delta && bound_revision < after_revision {
                    bound_revision = after_revision;
                    bound_id = "~".to_owned();
                }

                let cursor = RevisionCursor::initial(
                    listing,
                    bound_revision,
                    bound_id,
                    after_revision,
                    None,
                    page_size,
                    status,
                )?;
                (cursor, page_size)
            }
        };

        let rows = self
            .read_attempt_rows(&cursor, page_size.saturating_add(1))
            .await?;
        let has_more = rows.len() > page_size;
        let visible_rows: Vec<&Row> = rows.iter().take(page_size).collect();

        let mut attempts = Vec::with_capacity(visible_rows.len());
        for row in &visible_rows {
            attempts.push(parse_attempt(
                row,
                request.now_ms,
                policy.strikes_before_lockdown,
            )?);
        }

        // The legacy filter is applied after the effective-status projection.
        // Paging still advances over the raw rows, matching the committed
        // repository so a filtered page never skips a later row.
        if let Some(status) = cursor.status.as_deref() {
            attempts.retain(|attempt| attempt.status.as_str() == status);
        }

        let mode = PageMode::from(cursor.listing);
        if has_more {
            let last = visible_rows.last().ok_or(MonitoringError::Corrupt)?;
            let revision = row_revision(last)?;
            let id = row_id(last)?;
            let advanced = cursor.advance(revision, id)?;
            return Ok(RevisionPage {
                attempts,
                server_now: request.now_ms,
                mode,
                next_cursor: Some(advanced.encode()?),
                next_revision: None,
                completion: PageCompletion::More,
            });
        }

        Ok(RevisionPage {
            attempts,
            server_now: request.now_ms,
            mode,
            next_cursor: None,
            next_revision: Some(cursor.bound_revision),
            completion: PageCompletion::Complete,
        })
    }

    async fn capture_bound(&self) -> Result<(i64, String), MonitoringError> {
        let row = self
            .store
            .query_one(
                "SELECT revision AS bound_revision, id AS bound_id \
                 FROM attempts ORDER BY revision DESC, id DESC LIMIT 1",
                &[],
            )
            .await?;
        match row {
            Some(row) => Ok((
                row.integer("bound_revision")
                    .ok_or(MonitoringError::Corrupt)?,
                row.text("bound_id")
                    .ok_or(MonitoringError::Corrupt)?
                    .to_owned(),
            )),
            None => Ok((0, "~".to_owned())),
        }
    }

    async fn read_attempt_rows(
        &self,
        cursor: &RevisionCursor,
        limit: usize,
    ) -> Result<Vec<Row>, MonitoringError> {
        let mut predicates = Vec::new();
        let mut params = Vec::new();

        if let Some(after_id) = &cursor.after_id {
            predicates.push("(revision > ? OR (revision = ? AND id > ?))".to_owned());
            params.push(SqlValue::Integer(cursor.after_revision));
            params.push(SqlValue::Integer(cursor.after_revision));
            params.push(SqlValue::Text(after_id.clone()));
        } else if cursor.after_revision >= 0 {
            predicates.push("revision > ?".to_owned());
            params.push(SqlValue::Integer(cursor.after_revision));
        }

        // Inclusive upper watermark captured at snapshot start.
        predicates.push("(revision < ? OR (revision = ? AND id <= ?))".to_owned());
        params.push(SqlValue::Integer(cursor.bound_revision));
        params.push(SqlValue::Integer(cursor.bound_revision));
        params.push(SqlValue::Text(cursor.bound_id.clone()));
        params.push(SqlValue::Integer(limit as i64));

        let sql = format!(
            "SELECT revision, {ATTEMPT_COLUMNS} FROM attempts WHERE {} \
             ORDER BY revision ASC, id ASC LIMIT ?",
            predicates.join(" AND ")
        );

        Ok(self.store.query(&sql, &params).await?)
    }
}

/// Validated opaque revision cursor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RevisionCursor {
    version: u8,
    listing: Listing,
    bound_revision: i64,
    bound_id: String,
    after_revision: i64,
    after_id: Option<String>,
    page_size: usize,
    status: Option<String>,
}

impl RevisionCursor {
    #[allow(clippy::too_many_arguments)]
    fn initial(
        listing: Listing,
        bound_revision: i64,
        bound_id: String,
        after_revision: i64,
        after_id: Option<String>,
        page_size: usize,
        status: Option<String>,
    ) -> Result<Self, CursorError> {
        let cursor = Self {
            version: CURSOR_VERSION,
            listing,
            bound_revision,
            bound_id,
            after_revision,
            after_id,
            page_size,
            status,
        };
        cursor.validate()?;
        Ok(cursor)
    }

    fn decode(token: &str) -> Result<Self, CursorError> {
        let token = token.trim();
        if token.is_empty() || token.len() > MAX_TOKEN_LENGTH {
            return Err(CursorError::Malformed);
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(token)
            .map_err(|_| CursorError::Malformed)?;
        let cursor: Self = serde_json::from_slice(&bytes).map_err(|_| CursorError::Malformed)?;
        cursor.validate()?;
        Ok(cursor)
    }

    fn encode(&self) -> Result<String, CursorError> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|_| CursorError::Malformed)?;
        Ok(URL_SAFE_NO_PAD.encode(bytes))
    }

    fn advance(mut self, revision: i64, id: String) -> Result<Self, CursorError> {
        if revision < 0 || revision > self.bound_revision {
            return Err(CursorError::InvalidLowerBound);
        }
        if let Some(current_id) = &self.after_id {
            if revision < self.after_revision
                || (revision == self.after_revision && id.as_str() <= current_id.as_str())
            {
                return Err(CursorError::InvalidLowerBound);
            }
        }
        if revision == self.bound_revision && id.as_str() > self.bound_id.as_str() {
            return Err(CursorError::InvalidLowerBound);
        }
        self.after_revision = revision;
        self.after_id = Some(id);
        self.validate()?;
        Ok(self)
    }

    fn validate(&self) -> Result<(), CursorError> {
        if self.version != CURSOR_VERSION {
            return Err(CursorError::UnsupportedVersion);
        }
        if !(1..=crate::monitoring::cursor::MAX_PAGE_SIZE).contains(&self.page_size) {
            return Err(CursorError::InvalidPageSize);
        }
        if !matches!(self.listing, Listing::Full | Listing::Delta) {
            return Err(CursorError::ListingKeyMismatch);
        }
        if self.bound_revision < 0
            || self.after_revision < -1
            || self.after_revision > self.bound_revision
        {
            return Err(CursorError::InvalidLowerBound);
        }
        if self.bound_id.is_empty() || self.bound_id.len() > MAX_ID_LENGTH {
            return Err(CursorError::InvalidId);
        }
        match (&self.after_id, self.listing) {
            (None, Listing::Full) => {
                if self.after_revision != -1 {
                    return Err(CursorError::InvalidLowerBound);
                }
            }
            (None, Listing::Delta) => {
                if self.after_revision < 0 {
                    return Err(CursorError::InvalidLowerBound);
                }
            }
            (Some(id), Listing::Full | Listing::Delta) => {
                if id.is_empty() || id.len() > MAX_ID_LENGTH {
                    return Err(CursorError::InvalidId);
                }
                if self.after_revision < 0 {
                    return Err(CursorError::InvalidLowerBound);
                }
                if self.after_revision == self.bound_revision
                    && id.as_str() > self.bound_id.as_str()
                {
                    return Err(CursorError::InvalidLowerBound);
                }
            }
            (None, Listing::Open) | (Some(_), Listing::Open) => {
                return Err(CursorError::ListingKeyMismatch);
            }
        }
        if let Some(status) = &self.status {
            if status.is_empty()
                || status.len() > MAX_STATUS_LENGTH
                || !status
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            {
                return Err(CursorError::InvalidStatus);
            }
        }
        Ok(())
    }
}

fn normalise_status(status: Option<&str>) -> Result<Option<String>, CursorError> {
    let value = match status {
        Some(value) => value.trim(),
        None => return Ok(None),
    };
    if value.is_empty() {
        return Ok(None);
    }
    if value == "open" {
        return Err(CursorError::InvalidStatus);
    }
    if value.len() > MAX_STATUS_LENGTH
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(CursorError::InvalidStatus);
    }
    Ok(Some(value.to_owned()))
}

fn row_revision(row: &Row) -> Result<i64, MonitoringError> {
    row.integer("revision").ok_or(MonitoringError::Corrupt)
}

fn row_id(row: &Row) -> Result<String, MonitoringError> {
    Ok(row.text("id").ok_or(MonitoringError::Corrupt)?.to_owned())
}

/// Parses the closed teacher projection. Kept identical to the committed
/// repository projection so both feeds return the same response shape.
fn parse_attempt(
    row: &Row,
    now_ms: i64,
    strikes_before_lockdown: u32,
) -> Result<MonitoringAttempt, MonitoringError> {
    let status = match row.text("status").ok_or(MonitoringError::Corrupt)? {
        "active" => AttemptStatus::Active,
        "expired" => AttemptStatus::Expired,
        "finished" => AttemptStatus::Finished,
        _ => return Err(MonitoringError::Corrupt),
    };
    let deadline = row.integer("deadline").ok_or(MonitoringError::Corrupt)?;
    let strikes = to_u32(row.integer("strikes").ok_or(MonitoringError::Corrupt)?)?;
    let violations = to_u32(row.integer("violations").ok_or(MonitoringError::Corrupt)?)?;

    let effective = if status == AttemptStatus::Active && deadline <= now_ms {
        AttemptStatus::Expired
    } else {
        status
    };
    let remaining = if deadline <= now_ms {
        0
    } else {
        (deadline.saturating_sub(now_ms) + 999) / 1_000
    };

    Ok(MonitoringAttempt {
        id: required_text(row, "id")?,
        exam_id: required_text(row, "exam_id")?,
        subject: required_text(row, "subject")?,
        student_name: required_text(row, "student_name")?,
        nisn: required_text(row, "nisn")?,
        exam_room: row.text("exam_room").unwrap_or("").to_owned(),
        status: effective,
        deadline,
        remaining_seconds: remaining,
        violations,
        strikes,
        unlock_count: to_u32(
            row.integer("unlock_count")
                .ok_or(MonitoringError::Corrupt)?,
        )?,
        extension_count: to_u32(
            row.integer("extension_count")
                .ok_or(MonitoringError::Corrupt)?,
        )?,
        ended_at: optional_text(row, "ended_at"),
        exit_reason: optional_text(row, "exit_reason"),
        started_at: required_text(row, "started_at")?,
        created_at: required_text(row, "created_at")?,
        updated_at: required_text(row, "updated_at")?,
        resume_count: to_u32(
            row.integer("resume_count")
                .ok_or(MonitoringError::Corrupt)?,
        )?,
        extended_ms: row.integer("extended_ms").ok_or(MonitoringError::Corrupt)?,
        last_extended_at: optional_text(row, "last_extended_at"),
        last_extension_reason: optional_text(row, "last_extension_reason"),
        locked: strikes >= strikes_before_lockdown,
        unlock_code: optional_text(row, "unlock_code"),
        last_violation_at: optional_text(row, "last_violation_at"),
        last_violation_reason: optional_text(row, "last_violation_reason"),
    })
}

fn required_text(row: &Row, column: &str) -> Result<String, MonitoringError> {
    Ok(row.text(column).ok_or(MonitoringError::Corrupt)?.to_owned())
}

fn optional_text(row: &Row, column: &str) -> Option<String> {
    row.text(column).map(str::to_owned)
}

fn to_u32(value: i64) -> Result<u32, MonitoringError> {
    u32::try_from(value).map_err(|_| MonitoringError::Corrupt)
}
