//! Monitoring and dashboard SQL reads.
//!
//! This module is deliberately transport-free. It returns typed results that a
//! future HTTP handler can serialize; it does not register routes, read
//! environment variables, or perform authorization.
//!
//! # Guarantees
//!
//! * All values are bound parameters. No caller value is concatenated into SQL.
//! * Rows are never logged. Student names, NISNs, unlock codes and attempt
//!   identifiers appear only in returned data.
//! * Dashboard counts use `COUNT(*)` over the whole table range, never a capped
//!   page, so a day with more than 500 or 1,000 rows is counted exactly.
//! * A Jakarta day is converted to a half-open UTC range with a fixed UTC+7
//!   offset, matching the legacy `Asia/Jakarta` behavior.
//! * Keyset pagination uses `(timestamp, id)` or `(deadline, id)`. Rows with
//!   identical timestamps are ordered by primary-key `id`, so a page drain does
//!   not skip or duplicate a row inside the captured snapshot.
//! * The snapshot upper watermark is captured once and carried in the cursor.
//!   A truncated page never advances the delta watermark: `next_since` is only
//!   produced after every row through the captured bound has been consumed.
//!
//! # Explicit consistency limit
//!
//! The committed schema stores only the application-supplied `updated_at`
//! string. It has no monotonic row version and no commit sequence visible to a
//! reader. A row updated after the watermark was captured with a clock value
//! *below* that watermark cannot be distinguished by this layer. The reader
//! detects the cases it can prove (a future watermark and a newly inserted row
//! below the watermark) and returns [`PageCompletion::Gap`] without advancing
//! the watermark. The remaining clock-regression case is documented here rather
//! than hidden. Closing it requires an additive schema column such as a
//! monotonically assigned revision or a durable change ledger.
//!
//! The first delta page uses an inclusive lower timestamp (`>= since`) and the
//! completed watermark is reported as the captured timestamp. Re-delivering
//! the rows at that exact millisecond is intentional: it prevents a write that
//! shares the watermark millisecond from being silently dropped. Clients merge
//! by attempt id, matching the legacy overlap semantics.

use serde::Serialize;

use crate::attempts::model::AttemptStatus;
use crate::monitoring::cursor::{clamp_page_size, CursorError, CursorKey, Listing, SnapshotCursor};
use crate::monitoring::time::{format_utc_iso, jakarta_day, normalise_since, parse_utc_iso};
use crate::settings::PolicyCache;
use crate::storage::{Row, SqlValue, StorageError, Store};

const MILLIS_PER_HOUR: i64 = 60 * 60 * 1_000;
/// Expired attempts stay visible to teachers for twelve hours.
const OPEN_WINDOW_MS: i64 = 12 * MILLIS_PER_HOUR;
/// Attention threshold from `src/lib/exam-policy.js`.
const ATTENTION_REMAINING_MS: i64 = 300 * 1_000;
const ATTENTION_STRIKES: i64 = 2;
const ATTENTION_VIOLATIONS: i64 = 3;
/// Clock-skew tolerance before a watermark is treated as unsafe.
const WATERMARK_FUTURE_TOLERANCE_MS: i64 = 2_000;

const ATTEMPT_COLUMNS: &str = "id, exam_id, subject, student_name, nisn, exam_room, status, \
     started_at, deadline, violations, strikes, unlock_count, unlock_code, resume_count, \
     extension_count, extended_ms, last_extended_at, last_extension_reason, \
     last_violation_at, last_violation_reason, ended_at, exit_reason, created_at, updated_at";

/// Read failure. Database messages, SQL text and row values never escape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitoringError {
    Storage(StorageError),
    Cursor(CursorError),
    Corrupt,
}

impl From<StorageError> for MonitoringError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

impl From<CursorError> for MonitoringError {
    fn from(error: CursorError) -> Self {
        Self::Cursor(error)
    }
}

impl std::fmt::Display for MonitoringError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(error) => error.fmt(formatter),
            Self::Cursor(error) => error.fmt(formatter),
            Self::Corrupt => formatter.write_str("monitoring row is corrupt"),
        }
    }
}

impl std::error::Error for MonitoringError {}

/// Which stable ordering a result used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PageMode {
    Full,
    Open,
    Delta,
}

impl From<Listing> for PageMode {
    fn from(listing: Listing) -> Self {
        match listing {
            Listing::Full => Self::Full,
            Listing::Open => Self::Open,
            Listing::Delta => Self::Delta,
        }
    }
}

/// How a page ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageCompletion {
    /// More rows remain inside the captured snapshot. `next_cursor` is set and
    /// `next_since` is deliberately absent.
    More,
    /// Every row through the captured bound has been consumed. `next_since` is
    /// set for delta pages.
    Complete,
    /// A consistency check failed. The caller must not advance its permanent
    /// watermark and should re-establish a fresh snapshot after the cause is
    /// addressed.
    Gap(GapReason),
}

/// Provable snapshot-boundary failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapReason {
    /// The captured watermark is in the future beyond the tolerated skew.
    WatermarkInFuture,
    /// A row was inserted during the drain with a timestamp below the
    /// watermark, so a strict `>` watermark would miss it.
    InsertBelowWatermark,
}

impl GapReason {
    pub fn message(self) -> &'static str {
        match self {
            Self::WatermarkInFuture => {
                "Batas waktu data monitoring tidak konsisten (watermark di masa depan)."
            }
            Self::InsertBelowWatermark => {
                "Batas waktu data monitoring tidak konsisten (perubahan lebih lama masuk saat membaca)."
            }
        }
    }
}

impl std::fmt::Display for GapReason {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

/// Closed teacher-facing attempt projection.
///
/// Field names and timestamp shapes match the legacy `GET /api/attempts`
/// response. `clientId`, session material and PINs are absent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitoringAttempt {
    pub id: String,
    pub exam_id: String,
    pub subject: String,
    pub student_name: String,
    pub nisn: String,
    pub exam_room: String,
    pub status: AttemptStatus,
    pub deadline: i64,
    pub remaining_seconds: i64,
    pub violations: u32,
    pub strikes: u32,
    pub unlock_count: u32,
    pub extension_count: u32,
    pub ended_at: Option<String>,
    pub exit_reason: Option<String>,
    pub started_at: String,
    pub created_at: String,
    pub updated_at: String,
    pub resume_count: u32,
    pub extended_ms: i64,
    pub last_extended_at: Option<String>,
    pub last_extension_reason: Option<String>,
    pub locked: bool,
    pub unlock_code: Option<String>,
    pub last_violation_at: Option<String>,
    pub last_violation_reason: Option<String>,
}

/// Input for one page of `GET /api/attempts`-style data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeacherAttemptsRequest {
    /// Exact legacy status filter. `open` selects the monitoring open listing
    /// when this is a fresh full request.
    pub status: Option<String>,
    /// Caller delta watermark. Invalid, non-positive or future values fall
    /// back to a full listing, matching the legacy route.
    pub since: Option<String>,
    /// Page size. Clamped to 1..=500; defaults to 200.
    pub limit: Option<usize>,
    /// Opaque continuation token from a previous page.
    pub cursor: Option<String>,
    /// Server clock for effective status and `remainingSeconds`.
    pub now_ms: i64,
}

impl TeacherAttemptsRequest {
    pub fn full(now_ms: i64) -> Self {
        Self {
            status: None,
            since: None,
            limit: None,
            cursor: None,
            now_ms,
        }
    }

    pub fn open(now_ms: i64) -> Self {
        Self {
            status: Some("open".to_owned()),
            since: None,
            limit: None,
            cursor: None,
            now_ms,
        }
    }

    pub fn delta(since: impl Into<String>, now_ms: i64) -> Self {
        Self {
            status: None,
            since: Some(since.into()),
            limit: None,
            cursor: None,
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

/// One page of attempts plus cursor state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptsPage {
    pub attempts: Vec<MonitoringAttempt>,
    pub server_now: i64,
    pub mode: PageMode,
    /// Set only when more rows remain in the captured snapshot.
    pub next_cursor: Option<String>,
    /// Set only after the captured bound was completely drained and no gap was
    /// detected. This is the value a client may persist as its delta watermark.
    pub next_since: Option<String>,
    pub completion: PageCompletion,
}

impl AttemptsPage {
    pub fn is_truncated(&self) -> bool {
        matches!(self.completion, PageCompletion::More)
    }
}

/// Exact dashboard counts, computed with `COUNT(*)` and no row cap.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardCounts {
    pub active_count: i64,
    pub finished_today: i64,
    pub expired_count: i64,
    pub violations_today: i64,
    pub attempts_created_today: i64,
    pub finished_created_today: i64,
    pub completion_rate: i64,
    pub today: String,
}

/// One append-only audit row in the legacy log shape.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitoringLog {
    pub id: String,
    pub created_at: String,
    pub timestamp: String,
    pub student_name: String,
    pub nisn: String,
    pub subject: String,
    pub violation_type: String,
    pub total_violations: i64,
    /// Absent for legacy audit rows that predate the `kind` field.
    pub kind: Option<String>,
    /// Absent for legacy audit rows that predate the `attemptId` field.
    pub attempt_id: Option<String>,
}

/// SQL-backed monitoring reader. Cheap to clone because [`Store`] is cheap.
#[derive(Clone)]
pub struct MonitoringRepository {
    store: Store,
    policy: PolicyCache,
}

impl MonitoringRepository {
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

    /// Reads one page of the teacher attempt listing, open monitoring listing,
    /// or delta stream. See [`TeacherAttemptsRequest`] for selection rules.
    pub async fn teacher_attempts_page(
        &self,
        request: TeacherAttemptsRequest,
    ) -> Result<AttemptsPage, MonitoringError> {
        let policy = self.policy.get(&self.store).await;
        let (cursor, page_size) = match request.cursor.as_deref() {
            Some(token) => {
                let cursor = SnapshotCursor::decode(token)?;
                let page_size = cursor.page_size;
                (cursor, page_size)
            }
            None => {
                let page_size = clamp_page_size(request.limit);

                let since = request
                    .since
                    .as_deref()
                    .and_then(|value| normalise_since(value, request.now_ms));

                let listing = match since.as_ref() {
                    Some(_) => Listing::Delta,
                    None => {
                        if request.status.as_deref().map(str::trim) == Some("open") {
                            Listing::Open
                        } else {
                            Listing::Full
                        }
                    }
                };

                let status = normalise_status(request.status.as_deref(), listing);
                let captured = self.capture_bound(listing).await?;
                let mut bound = match captured {
                    Some(bound) => bound,
                    None => return Ok(empty_page(listing, request.now_ms)),
                };

                // A caller may already hold a watermark newer than the newest
                // stored row. The snapshot bound must not move that watermark
                // backwards, so clamp the bound up to `since`.
                if let (Listing::Delta, Some(since)) = (listing, since.as_ref()) {
                    if let CursorKey::Iso(bound_value) = &bound.key {
                        if bound_value.as_str() < since.as_str() {
                            bound.key = CursorKey::Iso(since.clone());
                            bound.id = "~".to_owned();
                        }
                    }
                }

                let (after_key, after_id) = match (&since, listing) {
                    (Some(since), Listing::Delta) => (Some(CursorKey::Iso(since.clone())), None),
                    _ => (None, None),
                };

                let cursor = SnapshotCursor::initial(
                    listing,
                    bound.key,
                    bound.id,
                    Some(bound.rowid),
                    after_key,
                    after_id,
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

        if let Some(status) = cursor.status.as_deref() {
            attempts.retain(|attempt| attempt.status.as_str() == status);
        }

        let server_now = request.now_ms;

        if has_more {
            let last = visible_rows.last().ok_or(MonitoringError::Corrupt)?;
            let listing = cursor.listing;
            let key = row_key(last, listing)?;
            let id = row_id(last)?;
            let advanced = cursor.advance(key, id)?;
            return Ok(AttemptsPage {
                attempts,
                server_now,
                mode: listing.into(),
                next_cursor: Some(advanced.encode()?),
                next_since: None,
                completion: PageCompletion::More,
            });
        }

        // The captured bound is fully drained. Only a delta page exposes a
        // durable watermark, and only after the gap checks pass.
        let mut completion = PageCompletion::Complete;
        let mut next_since = None;
        if cursor.listing == Listing::Delta {
            if let Some(reason) = self.detect_delta_gap(&cursor, request.now_ms).await? {
                completion = PageCompletion::Gap(reason);
            } else {
                next_since = match &cursor.bound_key {
                    CursorKey::Iso(value) => Some(value.clone()),
                    CursorKey::Integer(_) => None,
                };
            }
        }

        Ok(AttemptsPage {
            attempts,
            server_now,
            mode: cursor.listing.into(),
            next_cursor: None,
            next_since,
            completion,
        })
    }

    /// Exact dashboard statistics for the Jakarta day containing `now_ms`.
    ///
    /// Each field is a whole-table count over a defined UTC range or effective
    /// status. No capped row list participates in these numbers.
    pub async fn dashboard_counts(&self, now_ms: i64) -> Result<DashboardCounts, MonitoringError> {
        self.dashboard_counts_in_room(now_ms, None).await
    }

    /// Dashboard statistics restricted to one exam room.
    ///
    /// A room-scoped teacher must not see another room's totals, exam progress,
    /// or violation count. Logs without an `attempt_id` cannot be attributed to
    /// any room and are therefore excluded from a scoped count.
    pub async fn dashboard_counts_in_room(
        &self,
        now_ms: i64,
        exam_room: Option<&str>,
    ) -> Result<DashboardCounts, MonitoringError> {
        let day = jakarta_day(now_ms);
        let cutoff_ms = now_ms.saturating_sub(OPEN_WINDOW_MS);
        let cutoff_iso = format_utc_iso(cutoff_ms);
        let room = exam_room
            .map(|room| SqlValue::Text(room.to_owned()))
            .unwrap_or(SqlValue::Null);

        let row = self
            .store
            .query_one(
                "SELECT \
                   (SELECT count(*) FROM attempts \
                      WHERE (?1 IS NULL OR exam_room = ?1 \
                             OR (exam_room <> '' \
                                 AND CAST(exam_room AS INTEGER) = CAST(?1 AS INTEGER))) \
                        AND status = 'active' AND deadline > ?2) AS active_count, \
                   (SELECT count(*) FROM attempts \
                      WHERE (?1 IS NULL OR exam_room = ?1 \
                             OR (exam_room <> '' \
                                 AND CAST(exam_room AS INTEGER) = CAST(?1 AS INTEGER))) \
                        AND (status = 'expired' OR (status = 'active' AND deadline <= ?3)) \
                        AND ((ended_at IS NOT NULL AND ended_at <> '' AND ended_at >= ?4) \
                             OR ((ended_at IS NULL OR ended_at = '') AND deadline >= ?5))) \
                      AS expired_count, \
                   (SELECT count(*) FROM attempts \
                      WHERE (?1 IS NULL OR exam_room = ?1 \
                             OR (exam_room <> '' \
                                 AND CAST(exam_room AS INTEGER) = CAST(?1 AS INTEGER))) \
                        AND status = 'finished' AND ended_at IS NOT NULL \
                        AND ended_at >= ?6 AND ended_at < ?7) AS finished_today, \
                   (SELECT count(*) FROM logs l \
                      WHERE l.kind = 'violation' AND l.created_at >= ?8 AND l.created_at < ?9 \
                        AND (?1 IS NULL OR EXISTS ( \
                              SELECT 1 FROM attempts a WHERE a.id = l.attempt_id \
                                AND (a.exam_room = ?1 \
                                     OR (a.exam_room <> '' \
                                         AND CAST(a.exam_room AS INTEGER) = CAST(?1 AS INTEGER)))))) \
                      AS violations_today, \
                   (SELECT count(*) FROM attempts \
                      WHERE (?1 IS NULL OR exam_room = ?1 \
                             OR (exam_room <> '' \
                                 AND CAST(exam_room AS INTEGER) = CAST(?1 AS INTEGER))) \
                        AND created_at >= ?10 AND created_at < ?11) AS attempts_created_today, \
                   (SELECT count(*) FROM attempts \
                      WHERE (?1 IS NULL OR exam_room = ?1 \
                             OR (exam_room <> '' \
                                 AND CAST(exam_room AS INTEGER) = CAST(?1 AS INTEGER))) \
                        AND created_at >= ?12 AND created_at < ?13 AND status = 'finished') \
                      AS finished_created_today",
                &[
                    room,
                    SqlValue::Integer(now_ms),
                    SqlValue::Integer(now_ms),
                    SqlValue::Text(cutoff_iso),
                    SqlValue::Integer(cutoff_ms),
                    SqlValue::Text(day.start_iso.clone()),
                    SqlValue::Text(day.end_iso.clone()),
                    SqlValue::Text(day.start_iso.clone()),
                    SqlValue::Text(day.end_iso.clone()),
                    SqlValue::Text(day.start_iso.clone()),
                    SqlValue::Text(day.end_iso.clone()),
                    SqlValue::Text(day.start_iso),
                    SqlValue::Text(day.end_iso),
                ],
            )
            .await?
            .ok_or(MonitoringError::Corrupt)?;

        let active_count = count(&row, "active_count")?;
        let expired_count = count(&row, "expired_count")?;
        let finished_today = count(&row, "finished_today")?;
        let violations_today = count(&row, "violations_today")?;
        let attempts_created_today = count(&row, "attempts_created_today")?;
        let finished_created_today = count(&row, "finished_created_today")?;

        Ok(DashboardCounts {
            active_count,
            finished_today,
            expired_count,
            violations_today,
            attempts_created_today,
            finished_created_today,
            completion_rate: rounded_rate(finished_created_today, attempts_created_today),
            today: day.today,
        })
    }

    /// Effective active attempts ordered by shortest remaining time.
    pub async fn dashboard_active_attempts(
        &self,
        now_ms: i64,
        limit: usize,
    ) -> Result<Vec<MonitoringAttempt>, MonitoringError> {
        self.dashboard_active_attempts_in_room(now_ms, limit, None)
            .await
    }

    /// Effective active attempts for one exam room, ordered by shortest
    /// remaining time.
    ///
    /// The room predicate is applied before `LIMIT`, so a room-scoped teacher
    /// is never starved by attempts in other rooms.
    pub async fn dashboard_active_attempts_in_room(
        &self,
        now_ms: i64,
        limit: usize,
        exam_room: Option<&str>,
    ) -> Result<Vec<MonitoringAttempt>, MonitoringError> {
        let policy = self.policy.get(&self.store).await;
        let limit = limit.clamp(1, 500) as i64;
        let rows = match exam_room {
            Some(room) => {
                self.store
                    .query(
                        &format!(
                            "SELECT {ATTEMPT_COLUMNS} FROM attempts \
                             WHERE (exam_room = ? \
                                    OR (exam_room <> '' AND CAST(exam_room AS INTEGER) = CAST(? AS INTEGER))) \
                               AND status = 'active' AND deadline > ? \
                             ORDER BY deadline ASC, id ASC LIMIT ?"
                        ),
                        &[
                            SqlValue::Text(room.to_owned()),
                            SqlValue::Text(room.to_owned()),
                            SqlValue::Integer(now_ms),
                            SqlValue::Integer(limit),
                        ],
                    )
                    .await?
            }
            None => {
                self.store
                    .query(
                        &format!(
                            "SELECT {ATTEMPT_COLUMNS} FROM attempts \
                             WHERE status = 'active' AND deadline > ? \
                             ORDER BY deadline ASC, id ASC LIMIT ?"
                        ),
                        &[SqlValue::Integer(now_ms), SqlValue::Integer(limit)],
                    )
                    .await?
            }
        };
        rows.iter()
            .map(|row| parse_attempt(row, now_ms, policy.strikes_before_lockdown))
            .collect()
    }

    /// Effective active attempts that need attention, ordered by risk.
    pub async fn dashboard_attention_attempts(
        &self,
        now_ms: i64,
        limit: usize,
    ) -> Result<Vec<MonitoringAttempt>, MonitoringError> {
        self.dashboard_attention_attempts_in_room(now_ms, limit, None)
            .await
    }

    /// Effective active attempts that need attention within one exam room.
    ///
    /// The room predicate is applied before `LIMIT`, so the room-scoped
    /// dashboard is not dominated by other rooms.
    pub async fn dashboard_attention_attempts_in_room(
        &self,
        now_ms: i64,
        limit: usize,
        exam_room: Option<&str>,
    ) -> Result<Vec<MonitoringAttempt>, MonitoringError> {
        let policy = self.policy.get(&self.store).await;
        let limit = limit.clamp(1, 500) as i64;
        let attention_deadline = now_ms.saturating_add(ATTENTION_REMAINING_MS);
        let rows = match exam_room {
            Some(room) => {
                self.store
                    .query(
                        &format!(
                            "SELECT {ATTEMPT_COLUMNS} FROM attempts \
                             WHERE (exam_room = ? \
                                    OR (exam_room <> '' AND CAST(exam_room AS INTEGER) = CAST(? AS INTEGER))) \
                               AND status = 'active' AND deadline > ? \
                               AND (strikes >= ? OR violations >= ? OR deadline <= ?) \
                             ORDER BY strikes DESC, violations DESC, deadline ASC, id ASC LIMIT ?"
                        ),
                        &[
                            SqlValue::Text(room.to_owned()),
                            SqlValue::Text(room.to_owned()),
                            SqlValue::Integer(now_ms),
                            SqlValue::Integer(ATTENTION_STRIKES),
                            SqlValue::Integer(ATTENTION_VIOLATIONS),
                            SqlValue::Integer(attention_deadline),
                            SqlValue::Integer(limit),
                        ],
                    )
                    .await?
            }
            None => {
                self.store
                    .query(
                        &format!(
                            "SELECT {ATTEMPT_COLUMNS} FROM attempts \
                             WHERE status = 'active' AND deadline > ? \
                               AND (strikes >= ? OR violations >= ? OR deadline <= ?) \
                             ORDER BY strikes DESC, violations DESC, deadline ASC, id ASC LIMIT ?"
                        ),
                        &[
                            SqlValue::Integer(now_ms),
                            SqlValue::Integer(ATTENTION_STRIKES),
                            SqlValue::Integer(ATTENTION_VIOLATIONS),
                            SqlValue::Integer(attention_deadline),
                            SqlValue::Integer(limit),
                        ],
                    )
                    .await?
            }
        };
        rows.iter()
            .map(|row| parse_attempt(row, now_ms, policy.strikes_before_lockdown))
            .collect()
    }

    /// Open monitoring list: active attempts plus expired attempts ended in the
    /// last twelve hours, ordered by ascending deadline.
    pub async fn open_attempts(
        &self,
        now_ms: i64,
        limit: usize,
    ) -> Result<Vec<MonitoringAttempt>, MonitoringError> {
        self.open_attempts_in_room(now_ms, limit, None).await
    }

    /// Open monitoring list optionally scoped to a single exam room.
    pub async fn open_attempts_in_room(
        &self,
        now_ms: i64,
        limit: usize,
        exam_room: Option<&str>,
    ) -> Result<Vec<MonitoringAttempt>, MonitoringError> {
        let policy = self.policy.get(&self.store).await;
        let limit = limit.clamp(1, 500) as i64;
        let cutoff_ms = now_ms.saturating_sub(OPEN_WINDOW_MS);
        let cutoff_iso = format_utc_iso(cutoff_ms);
        let rows = match exam_room {
            Some(room) => {
                self.store
                    .query(
                        &format!(
                            "SELECT {ATTEMPT_COLUMNS} FROM attempts \
                             WHERE (exam_room = ? \
                                    OR (exam_room <> '' AND CAST(exam_room AS INTEGER) = CAST(? AS INTEGER))) \
                               AND (status = 'active' \
                                    OR (status = 'expired' \
                                        AND ((ended_at IS NOT NULL AND ended_at <> '' AND ended_at >= ?) \
                                             OR ((ended_at IS NULL OR ended_at = '') AND deadline >= ?)))) \
                             ORDER BY deadline ASC, id ASC LIMIT ?"
                        ),
                        &[
                            SqlValue::Text(room.to_owned()),
                            SqlValue::Text(room.to_owned()),
                            SqlValue::Text(cutoff_iso),
                            SqlValue::Integer(cutoff_ms),
                            SqlValue::Integer(limit),
                        ],
                    )
                    .await?
            }
            None => {
                self.store
                    .query(
                        &format!(
                            "SELECT {ATTEMPT_COLUMNS} FROM attempts \
                             WHERE status = 'active' \
                                OR (status = 'expired' \
                                    AND ((ended_at IS NOT NULL AND ended_at <> '' AND ended_at >= ?) \
                                         OR ((ended_at IS NULL OR ended_at = '') AND deadline >= ?))) \
                             ORDER BY deadline ASC, id ASC LIMIT ?"
                        ),
                        &[
                            SqlValue::Text(cutoff_iso),
                            SqlValue::Integer(cutoff_ms),
                            SqlValue::Integer(limit),
                        ],
                    )
                    .await?
            }
        };
        rows.iter()
            .map(|row| parse_attempt(row, now_ms, policy.strikes_before_lockdown))
            .collect()
    }

    /// Newest audit rows in the legacy log shape.
    pub async fn recent_logs(&self, limit: usize) -> Result<Vec<MonitoringLog>, MonitoringError> {
        self.recent_logs_in_room(limit, None).await
    }

    /// Newest audit rows for one exam room.
    ///
    /// Logs without an attempt keep an empty room and are excluded from a
    /// scoped dashboard. The room is denormalized onto `logs`, so this is one
    /// index range scan instead of a primary-key probe per scanned log row.
    pub async fn recent_logs_in_room(
        &self,
        limit: usize,
        exam_room: Option<&str>,
    ) -> Result<Vec<MonitoringLog>, MonitoringError> {
        let limit = limit.clamp(1, 1_000) as i64;
        let rows = match exam_room {
            Some(room) => {
                self.store
                    .query(
                        "SELECT l.id, l.created_at, l.\"timestamp\", l.student_name, l.nisn, \
                                l.subject, l.reason, l.total_violations, l.kind, l.attempt_id \
                         FROM logs l WHERE l.exam_room = ?1 \
                         ORDER BY l.created_at DESC, l.id DESC LIMIT ?2",
                        &[SqlValue::Text(room.to_owned()), SqlValue::Integer(limit)],
                    )
                    .await?
            }
            None => {
                self.store
                    .query(
                        "SELECT id, created_at, \"timestamp\", student_name, nisn, subject, \
                                reason, total_violations, kind, attempt_id \
                         FROM logs ORDER BY created_at DESC, id DESC LIMIT ?",
                        &[SqlValue::Integer(limit)],
                    )
                    .await?
            }
        };
        rows.iter().map(parse_log).collect()
    }

    /// Newest audit rows inside one UTC range, optionally scoped to a room.
    ///
    /// The dashboard only needs today's newest rows. Filtering in SQL uses the
    /// `created_at` index and reads `limit` rows instead of loading a
    /// thousand-row page and discarding almost all of it in memory.
    pub async fn recent_logs_in_range_in_room(
        &self,
        start_iso: &str,
        end_iso: &str,
        limit: usize,
        exam_room: Option<&str>,
    ) -> Result<Vec<MonitoringLog>, MonitoringError> {
        let limit = limit.clamp(1, 1_000) as i64;
        let rows = match exam_room {
            Some(room) => {
                self.store
                    .query(
                        "SELECT l.id, l.created_at, l.\"timestamp\", l.student_name, l.nisn, \
                                l.subject, l.reason, l.total_violations, l.kind, l.attempt_id \
                         FROM logs l \
                         WHERE l.exam_room = ?3 \
                           AND l.created_at >= ?1 AND l.created_at < ?2 \
                         ORDER BY l.created_at DESC, l.id DESC LIMIT ?4",
                        &[
                            SqlValue::Text(start_iso.to_owned()),
                            SqlValue::Text(end_iso.to_owned()),
                            SqlValue::Text(room.to_owned()),
                            SqlValue::Integer(limit),
                        ],
                    )
                    .await?
            }
            None => {
                self.store
                    .query(
                        "SELECT id, created_at, \"timestamp\", student_name, nisn, subject, \
                                reason, total_violations, kind, attempt_id \
                         FROM logs WHERE created_at >= ?1 AND created_at < ?2 \
                         ORDER BY created_at DESC, id DESC LIMIT ?3",
                        &[
                            SqlValue::Text(start_iso.to_owned()),
                            SqlValue::Text(end_iso.to_owned()),
                            SqlValue::Integer(limit),
                        ],
                    )
                    .await?
            }
        };
        rows.iter().map(parse_log).collect()
    }

    async fn capture_bound(&self, listing: Listing) -> Result<Option<BoundRow>, MonitoringError> {
        let column = match listing {
            Listing::Full => "created_at",
            Listing::Open => "deadline",
            Listing::Delta => "updated_at",
        };
        let row = self
            .store
            .query_one(
                &format!(
                    "SELECT {column} AS bound_key, id AS bound_id, rowid AS bound_rowid \
                     FROM attempts ORDER BY {column} DESC, id DESC LIMIT 1"
                ),
                &[],
            )
            .await?;
        let row = match row {
            Some(row) => row,
            None => return Ok(None),
        };

        let key = match listing {
            Listing::Open => {
                CursorKey::Integer(row.integer("bound_key").ok_or(MonitoringError::Corrupt)?)
            }
            _ => CursorKey::Iso(
                row.text("bound_key")
                    .ok_or(MonitoringError::Corrupt)?
                    .to_owned(),
            ),
        };
        let id = row
            .text("bound_id")
            .ok_or(MonitoringError::Corrupt)?
            .to_owned();
        let rowid = row.integer("bound_rowid").ok_or(MonitoringError::Corrupt)?;

        Ok(Some(BoundRow { key, id, rowid }))
    }

    async fn read_attempt_rows(
        &self,
        cursor: &SnapshotCursor,
        limit: usize,
    ) -> Result<Vec<Row>, MonitoringError> {
        let column = match cursor.listing {
            Listing::Full => "created_at",
            Listing::Open => "deadline",
            Listing::Delta => "updated_at",
        };

        let mut params = Vec::new();
        let mut predicates = Vec::new();

        if let Some(after_key) = &cursor.after_key {
            match &cursor.after_id {
                // Inclusive key: first delta page, so rows sharing `since`
                // are not lost.
                None => {
                    predicates.push(format!("{column} >= ?"));
                    params.push(key_value(after_key));
                }
                Some(after_id) => {
                    predicates.push(format!("({column} > ? OR ({column} = ? AND id > ?))"));
                    params.push(key_value(after_key));
                    params.push(key_value(after_key));
                    params.push(SqlValue::Text(after_id.clone()));
                }
            }
        }

        // Inclusive upper watermark captured at snapshot start.
        predicates.push(format!("({column} < ? OR ({column} = ? AND id <= ?))"));
        params.push(key_value(&cursor.bound_key));
        params.push(key_value(&cursor.bound_key));
        params.push(SqlValue::Text(cursor.bound_id.clone()));

        params.push(SqlValue::Integer(limit as i64));

        let sql = format!(
            "SELECT {ATTEMPT_COLUMNS} FROM attempts WHERE {} \
             ORDER BY {column} ASC, id ASC LIMIT ?",
            predicates.join(" AND ")
        );

        Ok(self.store.query(&sql, &params).await?)
    }

    async fn detect_delta_gap(
        &self,
        cursor: &SnapshotCursor,
        now_ms: i64,
    ) -> Result<Option<GapReason>, MonitoringError> {
        let bound_iso = match &cursor.bound_key {
            CursorKey::Iso(value) => value,
            CursorKey::Integer(_) => return Ok(None),
        };

        let bound_ms = parse_utc_iso(bound_iso).ok_or(MonitoringError::Corrupt)?;
        if bound_ms > now_ms.saturating_add(WATERMARK_FUTURE_TOLERANCE_MS) {
            return Ok(Some(GapReason::WatermarkInFuture));
        }

        if let Some(max_rowid) = cursor.bound_rowid {
            let regressed = self
                .store
                .query_one(
                    "SELECT id FROM attempts \
                     WHERE rowid > ? AND updated_at < ? LIMIT 1",
                    &[
                        SqlValue::Integer(max_rowid),
                        SqlValue::Text(bound_iso.clone()),
                    ],
                )
                .await?;
            if regressed.is_some() {
                return Ok(Some(GapReason::InsertBelowWatermark));
            }
        }

        Ok(None)
    }
}

struct BoundRow {
    key: CursorKey,
    id: String,
    rowid: i64,
}

fn key_value(key: &CursorKey) -> SqlValue {
    match key {
        CursorKey::Iso(value) => SqlValue::Text(value.clone()),
        CursorKey::Integer(value) => SqlValue::Integer(*value),
    }
}

fn empty_page(listing: Listing, now_ms: i64) -> AttemptsPage {
    AttemptsPage {
        attempts: Vec::new(),
        server_now: now_ms,
        mode: listing.into(),
        next_cursor: None,
        next_since: match listing {
            Listing::Delta => Some(format_utc_iso(now_ms)),
            Listing::Full | Listing::Open => None,
        },
        completion: PageCompletion::Complete,
    }
}

fn normalise_status(status: Option<&str>, listing: Listing) -> Option<String> {
    let value = status?.trim();
    if value.is_empty() || listing == Listing::Open || value == "open" {
        return None;
    }
    Some(value.to_owned())
}

fn row_key(row: &Row, listing: Listing) -> Result<CursorKey, MonitoringError> {
    match listing {
        Listing::Open => Ok(CursorKey::Integer(
            row.integer("deadline").ok_or(MonitoringError::Corrupt)?,
        )),
        Listing::Full => Ok(CursorKey::Iso(
            row.text("created_at")
                .ok_or(MonitoringError::Corrupt)?
                .to_owned(),
        )),
        Listing::Delta => Ok(CursorKey::Iso(
            row.text("updated_at")
                .ok_or(MonitoringError::Corrupt)?
                .to_owned(),
        )),
    }
}

fn row_id(row: &Row) -> Result<String, MonitoringError> {
    Ok(row.text("id").ok_or(MonitoringError::Corrupt)?.to_owned())
}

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

    // Effective status and remaining seconds need a full Attempt; the small
    // subset is enough here and avoids parsing every timestamp.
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

fn parse_log(row: &Row) -> Result<MonitoringLog, MonitoringError> {
    Ok(MonitoringLog {
        id: required_text(row, "id")?,
        created_at: required_text(row, "created_at")?,
        timestamp: required_text(row, "timestamp")?,
        student_name: required_text(row, "student_name")?,
        nisn: required_text(row, "nisn")?,
        subject: required_text(row, "subject")?,
        violation_type: required_text(row, "reason")?,
        total_violations: row
            .integer("total_violations")
            .ok_or(MonitoringError::Corrupt)?,
        kind: optional_text(row, "kind"),
        attempt_id: optional_text(row, "attempt_id"),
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

fn count(row: &Row, column: &str) -> Result<i64, MonitoringError> {
    row.integer(column).ok_or(MonitoringError::Corrupt)
}

fn rounded_rate(finished: i64, total: i64) -> i64 {
    if total <= 0 {
        return 0;
    }
    // Math.round(100 * finished / total), without floating point.
    let numerator = finished.saturating_mul(100);
    (numerator + total / 2) / total
}
