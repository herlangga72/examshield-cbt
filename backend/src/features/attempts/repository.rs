//! Transactional attempt repository.
//!
//! This layer connects the pure state machine in [`super::lifecycle`] to the
//! `attempts` and append-only `logs` tables. Every accepted transition writes
//! the attempt row and its audit entries inside one `BEGIN IMMEDIATE`
//! transaction, so a counter change can never commit without its audit row and
//! an audit row can never outlive a rolled-back attempt change.
//!
//! # Invariants enforced here
//!
//! * **At most one live attempt per NISN.** `start` reads the newest
//!   non-finished attempt and creates the next row under the same serialized
//!   write transaction. Two independent connections therefore cannot both
//!   observe "no live attempt" and both insert one.
//! * **Conditional writes.** Every update carries the snapshot values the
//!   decision was made from (`status`, `deadline`, counters, `updated_at`).
//!   If another writer changed the row, the update affects zero rows and the
//!   whole decision is retried against fresh state instead of overwriting it.
//! * **Expiry cannot erase an extension.** A heartbeat that expires a row is
//!   guarded by the deadline and `updated_at` it read. If a teacher extension
//!   commits first, the heartbeat retries and sees the extended deadline.
//! * **Domain errors that carry a mutation are committed.** The legacy API
//!   still adds a strike when another device opens a live attempt and still
//!   marks a stale same-exam attempt expired before returning 409. Those
//!   `AttemptError::persisted` changes and their events commit before the
//!   error is returned.
//!
//! Timestamps are converted at this boundary: attempt instants are Unix
//! milliseconds in the domain model and UTC ISO-8601 strings with millisecond
//! precision in SQL. Deadlines stay Unix milliseconds. The legacy `logs`
//! `timestamp` column receives the `id-ID` display shape while `created_at`
//! keeps the machine-readable UTC instant.
//!
//! HTTP routing, request validation beyond the domain layer, UUID/unlock-code
//! generation, and remote Turso race verification are intentionally out of
//! scope for this module. Callers supply identifiers and codes.

use rand_core::{OsRng, RngCore};

use super::cache::AttemptCache;
use super::lifecycle::{
    self, AttemptError, AttemptEvent, EndResult, ExtendResult, HeartbeatResult, ResumeResult,
    StartResult, UnlockResult, ViolationResult,
};
use super::model::{trim_truncate, Attempt, AttemptStatus};
use crate::settings::{PolicyCache, SupervisionPolicy};
use crate::storage::{Row, SqlValue, StorageError, Store, Transaction, TransactionMode};

const MILLIS_PER_SECOND: i64 = 1_000;
const MILLIS_PER_MINUTE: i64 = 60 * MILLIS_PER_SECOND;
const MILLIS_PER_HOUR: i64 = 60 * MILLIS_PER_MINUTE;
const MILLIS_PER_DAY: i64 = 24 * MILLIS_PER_HOUR;
const PORTAL_OFFSET_HOURS: i64 = 7;

/// How many times a guarded decision is recomputed after losing a race.
///
/// `BEGIN IMMEDIATE` already serializes writers for the local SQLite backend.
/// The retry exists for clients whose transaction does not hold a write lock
/// while reading, and for a row changed by an administrative write between the
/// snapshot read and the guarded update.
const MAX_TRANSITION_RETRIES: usize = 8;

const SELECT_COLUMNS: &str =
    "SELECT id, exam_id, subject, student_name, nisn, exam_room, client_id, \
     status, started_at, deadline, violations, strikes, unlock_count, unlock_code, \
     unlock_code_updated_at, last_unlock_at, resume_count, last_resume_at, \
     last_violation_at, last_violation_reason, ended_at, exit_reason, extension_count, \
     extended_ms, last_extended_at, last_extension_reason, resume_after_extension, \
     created_at, updated_at FROM attempts";

/// Builds the conditional-attempt insert with an explicit "no live row"
/// predicate. The transaction path and the single-statement fast path use
/// different predicates, so the shared column/parameter shape lives here once.
macro_rules! insert_attempt_sql {
    ($open:literal) => {
        concat!(
            "INSERT INTO attempts (\
                 id, exam_id, subject, student_name, nisn, client_id, status, \
                 started_at, deadline, violations, strikes, unlock_count, unlock_code, \
                 unlock_code_updated_at, last_unlock_at, resume_count, last_resume_at, \
                 last_violation_at, last_violation_reason, ended_at, exit_reason, \
                 extension_count, extended_ms, last_extended_at, last_extension_reason, \
                 resume_after_extension, created_at, updated_at, exam_room\
             ) SELECT \
                 ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, \
                 ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29\
             WHERE NOT EXISTS (",
            $open,
            ")"
        )
    };
}

/// Insert used by the transactional transition. It only blocks when a
/// same-NISN row is still `active`; an already-expired row for another exam
/// must not stop a fresh start.
const INSERT_ATTEMPT_IF_NO_ACTIVE_SQL: &str =
    insert_attempt_sql!("SELECT 1 FROM attempts WHERE nisn = ?5 AND status = 'active'");

/// Insert used by the single-statement fast path. It blocks on any
/// non-finished row. If one exists the caller falls back to the full
/// transition, which owns resume, prior-expiry, and 409 behavior.
const INSERT_ATTEMPT_IF_NO_OPEN_SQL: &str =
    insert_attempt_sql!("SELECT 1 FROM attempts WHERE nisn = ?5 AND status <> 'finished'");

/// One-statement student start for the hot unlock path.
///
/// The exam row supplies `subject` and `duration`, the `WHERE` clause enforces
/// the exam id and PIN, and the `NOT EXISTS` guard preserves the single live
/// attempt rule. `RETURNING` carries the inserted attempt plus the exam fields
/// and global form URL the response needs, so a successful start is one
/// database round trip instead of a read followed by an insert.
///
/// A zero-row result is ambiguous by design (missing exam, wrong PIN, or an
/// existing open attempt). The handler falls back to the explicit read and
/// transition path to return the correct 404/403/409/resume outcome.
const START_NEW_WITH_EXAM_SQL: &str = "INSERT INTO attempts (\
         id, exam_id, subject, student_name, nisn, client_id, status, \
         started_at, deadline, violations, strikes, unlock_count, unlock_code, \
         unlock_code_updated_at, last_unlock_at, resume_count, last_resume_at, \
         last_violation_at, last_violation_reason, ended_at, exit_reason, \
         extension_count, extended_ms, last_extended_at, last_extension_reason, \
         resume_after_extension, created_at, updated_at, exam_room\
     ) SELECT \
         ?1, e.id, e.subject, ?2, ?3, ?4, 'active', \
         ?10, ?5 + (CASE WHEN e.duration < 1 THEN 1 ELSE e.duration END) * 60000, \
         0, 0, 0, ?6, NULL, NULL, 0, ?12, NULL, NULL, NULL, NULL, \
         0, 0, NULL, NULL, 0, ?10, ?11, ?7 \
     FROM exams e \
     WHERE e.id = ?8 AND e.pin = ?9 \
       AND NOT EXISTS (SELECT 1 FROM attempts WHERE nisn = ?3 AND status <> 'finished') \
     RETURNING *, \
         (SELECT date FROM exams WHERE id = exam_id) AS exam_date, \
         (SELECT start_time FROM exams WHERE id = exam_id) AS exam_start_time, \
         (SELECT end_time FROM exams WHERE id = exam_id) AS exam_end_time, \
         (SELECT duration FROM exams WHERE id = exam_id) AS exam_duration, \
         (SELECT url FROM exams WHERE id = exam_id) AS exam_url, \
         (SELECT uses_global_url FROM exams WHERE id = exam_id) AS exam_uses_global_url, \
         (SELECT google_form_url FROM settings WHERE id = 'portal') AS global_form_url";

/// Repository failure. Domain failures always come from the pure lifecycle;
/// storage failures are sanitized and never include SQL or driver text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptRepositoryError {
    /// The state machine rejected the request. When the error carries a
    /// persisted mutation, it has already been committed.
    Domain(AttemptError),
    /// A database read or write failed. Nothing from the failed transaction
    /// committed.
    Storage(StorageError),
    /// A row was malformed or a guarded decision lost its row.
    Corrupt,
    /// The guarded transition kept losing to concurrent writers. Callers may
    /// retry the whole request.
    Conflict,
}

impl AttemptRepositoryError {
    pub fn domain(&self) -> Option<&AttemptError> {
        match self {
            Self::Domain(error) => Some(error),
            _ => None,
        }
    }

    pub fn into_domain(self) -> Option<AttemptError> {
        match self {
            Self::Domain(error) => Some(error),
            _ => None,
        }
    }
}

impl From<StorageError> for AttemptRepositoryError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

impl std::fmt::Display for AttemptRepositoryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Domain(error) => error.fmt(formatter),
            Self::Storage(error) => error.fmt(formatter),
            Self::Corrupt => formatter.write_str("attempt row is corrupt"),
            Self::Conflict => formatter.write_str("attempt transition conflict"),
        }
    }
}

impl std::error::Error for AttemptRepositoryError {}

/// Inputs for the one-statement student start.
///
/// The exam subject and duration come from the database, so callers provide
/// only the id and PIN they were given.
#[derive(Clone, Copy, Debug)]
pub struct NewStartInput<'a> {
    pub exam_id: &'a str,
    pub pin: &'a str,
    pub student_name: &'a str,
    pub nisn: &'a str,
    pub exam_room: &'a str,
    pub client_id: &'a str,
    pub now: i64,
    pub new_id: &'a str,
    pub unlock_code: &'a str,
}

/// Exam fields returned alongside the inserted attempt.
///
/// The public projection only needs these values; PIN and timestamps are not
/// included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewStartExam {
    pub id: String,
    pub subject: String,
    pub date: String,
    pub start_time: String,
    pub end_time: String,
    pub duration: u16,
    pub url: String,
    pub uses_global_url: bool,
    pub global_form_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewStartResult {
    pub attempt: Attempt,
    pub exam: NewStartExam,
}

/// SQL-backed attempt repository.
///
/// Cheap to clone because [`Store`] is cheap to clone.
#[derive(Clone)]
pub struct AttemptRepository {
    store: Store,
    policy: PolicyCache,
    cache: AttemptCache,
}

impl AttemptRepository {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            policy: PolicyCache::new(),
            cache: AttemptCache::new(),
        }
    }

    /// Shares the process policy cache with this repository.
    pub fn with_policy(mut self, policy: PolicyCache) -> Self {
        self.policy = policy;
        self
    }

    /// Shares the process heartbeat snapshot cache.
    pub fn with_attempt_cache(mut self, cache: AttemptCache) -> Self {
        self.cache = cache;
        self
    }

    /// Access to the underlying store for coordinator wiring and diagnostics.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Reads one attempt by id.
    pub async fn get(&self, id: &str) -> Result<Option<Attempt>, AttemptRepositoryError> {
        let row = self
            .store
            .query_one(
                &format!("{SELECT_COLUMNS} WHERE id = ?1"),
                &[SqlValue::Text(id.to_owned())],
            )
            .await?;
        row.as_ref().map(AttemptRow::from_row).transpose()
    }

    /// Reads many attempts in one statement.
    ///
    /// The heartbeat snapshot refresher uses this so a batch of active students
    /// costs one round trip instead of one read per student. Callers should keep
    /// `ids` at or below [`super::cache::SNAPSHOT_BATCH`] so the statement stays
    /// inside the SQLite parameter limit.
    pub async fn find_many(&self, ids: &[String]) -> Result<Vec<Attempt>, AttemptRepositoryError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = (1..=ids.len())
            .map(|index| format!("?{index}"))
            .collect::<Vec<_>>()
            .join(",");
        let params: Vec<SqlValue> = ids.iter().cloned().map(SqlValue::Text).collect();
        let rows = self
            .store
            .query(
                &format!("{SELECT_COLUMNS} WHERE id IN ({placeholders})"),
                &params,
            )
            .await?;
        rows.iter().map(AttemptRow::from_row).collect()
    }

    /// Newest non-finished attempt for a NISN.
    ///
    /// Matches the legacy `findAttemptsByNisn` selection: descending
    /// `created_at`, ties keep the earliest inserted row.
    pub async fn find_newest_open(
        &self,
        nisn: &str,
    ) -> Result<Option<Attempt>, AttemptRepositoryError> {
        let row = self
            .store
            .query_one(
                &format!(
                    "{SELECT_COLUMNS} WHERE nisn = ?1 AND status <> 'finished' \
                     ORDER BY created_at DESC, rowid ASC LIMIT 1"
                ),
                &[SqlValue::Text(nisn.to_owned())],
            )
            .await?;
        row.as_ref().map(AttemptRow::from_row).transpose()
    }

    /// Attempts a brand-new start as one conditional `INSERT`.
    ///
    /// The exam-start burst is dominated by first-time students. The general
    /// transition needs `BEGIN IMMEDIATE` + `SELECT` + `INSERT` + `COMMIT`,
    /// four serialized round trips against the single writer. For a student
    /// with no non-finished row the decision is exactly "insert if absent",
    /// so one atomic statement is equivalent and much shorter.
    ///
    /// Returns `Ok(None)` when a non-finished row already exists. The caller
    /// then runs the full transition, which owns resume, prior expiry, and
    /// the 409 other-device/other-exam semantics.
    async fn try_insert_new_attempt(
        &self,
        request: &lifecycle::StartRequest<'_>,
    ) -> Result<Option<StartResult>, AttemptRepositoryError> {
        let attempt = lifecycle::new_attempt(request);
        let inserted = self
            .store
            .execute(INSERT_ATTEMPT_IF_NO_OPEN_SQL, &attempt_params(&attempt))
            .await?;
        if inserted == 1 {
            self.cache.store(&attempt).await;
            Ok(Some(StartResult {
                attempt,
                resumed: false,
                prior: None,
                events: Vec::new(),
            }))
        } else {
            Ok(None)
        }
    }

    /// Starts a new attempt and returns the exam projection in one statement.
    ///
    /// This is the hot student unlock path: the exam id and PIN are validated
    /// by the same `INSERT ... SELECT` that creates the row, and `RETURNING`
    /// supplies the exam fields the response needs. `Ok(None)` means the
    /// statement matched no exam, no PIN, or an existing open attempt; the
    /// caller runs the explicit path to produce the correct error or resume.
    pub async fn start_new_with_exam(
        &self,
        input: &NewStartInput<'_>,
    ) -> Result<Option<NewStartResult>, AttemptRepositoryError> {
        let timestamp = format_utc_iso(input.now);
        let rows = self
            .store
            .query(
                START_NEW_WITH_EXAM_SQL,
                &[
                    SqlValue::Text(input.new_id.to_owned()),
                    SqlValue::Text(input.student_name.to_owned()),
                    SqlValue::Text(input.nisn.to_owned()),
                    SqlValue::Text(input.client_id.to_owned()),
                    SqlValue::Integer(input.now),
                    SqlValue::Text(input.unlock_code.to_owned()),
                    SqlValue::Text(input.exam_room.to_owned()),
                    SqlValue::Text(input.exam_id.to_owned()),
                    SqlValue::Text(input.pin.to_owned()),
                    SqlValue::Text(timestamp.clone()),
                    SqlValue::Text(timestamp.clone()),
                    SqlValue::Text(timestamp),
                ],
            )
            .await?;
        let Some(row) = rows.into_iter().next() else {
            return Ok(None);
        };

        let attempt = AttemptRow::from_row(&row)?;
        let duration = row
            .integer("exam_duration")
            .and_then(|value| u16::try_from(value).ok())
            .ok_or(AttemptRepositoryError::Corrupt)?;
        let exam = NewStartExam {
            id: row
                .text("exam_id")
                .ok_or(AttemptRepositoryError::Corrupt)?
                .to_owned(),
            subject: row
                .text("subject")
                .ok_or(AttemptRepositoryError::Corrupt)?
                .to_owned(),
            date: row
                .text("exam_date")
                .ok_or(AttemptRepositoryError::Corrupt)?
                .to_owned(),
            start_time: row
                .text("exam_start_time")
                .ok_or(AttemptRepositoryError::Corrupt)?
                .to_owned(),
            end_time: row
                .text("exam_end_time")
                .ok_or(AttemptRepositoryError::Corrupt)?
                .to_owned(),
            duration,
            url: row.text("exam_url").unwrap_or_default().to_owned(),
            uses_global_url: row.integer("exam_uses_global_url").unwrap_or(0) != 0,
            global_form_url: row.text("global_form_url").unwrap_or_default().to_owned(),
        };
        self.cache.store(&attempt).await;
        Ok(Some(NewStartResult { attempt, exam }))
    }

    /// Starts or resumes an attempt after a verified exam PIN.
    ///
    /// A student with no open attempt is served by one conditional INSERT.
    /// Otherwise the newest non-finished row is read inside the write
    /// transaction, so exactly one concurrent start can create a live row. A
    /// second same-device start resumes that row; a second different-device
    /// start records the legacy strike and returns 409 without creating
    /// another live attempt.
    pub async fn start(
        &self,
        request: lifecycle::StartRequest<'_>,
    ) -> Result<StartResult, AttemptRepositoryError> {
        // New students dominate the exam-start burst and need no settings
        // read: the policy only affects decisions about an existing attempt.
        if let Some(result) = self.try_insert_new_attempt(&request).await? {
            return Ok(result);
        }
        let policy = self.policy.get(&self.store).await;
        for _ in 0..MAX_TRANSITION_RETRIES {
            let transaction = self.store.begin(TransactionMode::Immediate).await?;

            let existing = load_newest_open(&transaction, request.nisn).await;
            let existing = match existing {
                Ok(value) => value,
                Err(error) => {
                    rollback(transaction).await;
                    return Err(error);
                }
            };
            if let Some(existing) = existing.as_ref() {
                self.cache.invalidate(&existing.id).await;
            }

            let outcome =
                lifecycle::start_attempt_with_policy(existing.as_ref(), request.clone(), &policy);
            match outcome {
                Ok(result) => {
                    if let Some(prior) = result.prior.as_ref() {
                        let expected = match existing.as_ref() {
                            Some(expected) => expected,
                            None => {
                                rollback(transaction).await;
                                return Err(AttemptRepositoryError::Corrupt);
                            }
                        };
                        let updated = update_attempt_guarded(&transaction, expected, prior).await;
                        match updated {
                            Ok(true) => {}
                            Ok(false) => {
                                rollback(transaction).await;
                                continue;
                            }
                            Err(error) => {
                                rollback(transaction).await;
                                return Err(error);
                            }
                        }
                    }

                    let write = if result.resumed {
                        match existing.as_ref() {
                            Some(expected) => {
                                update_attempt_guarded(&transaction, expected, &result.attempt)
                                    .await
                            }
                            None => Err(AttemptRepositoryError::Corrupt),
                        }
                    } else {
                        insert_attempt(&transaction, &result.attempt).await
                    };

                    match write {
                        Ok(true) => {}
                        Ok(false) => {
                            rollback(transaction).await;
                            continue;
                        }
                        Err(error) => {
                            rollback(transaction).await;
                            return Err(error);
                        }
                    }

                    if let Err(error) = insert_events(&transaction, &result.events).await {
                        rollback(transaction).await;
                        return Err(error);
                    }

                    if let Err(error) = transaction.commit().await {
                        return Err(error.into());
                    }
                    self.cache.store(&result.attempt).await;
                    return Ok(result);
                }
                Err(error) => {
                    if let Some(persisted) = error.persisted.as_ref() {
                        let expected = match existing.as_ref() {
                            Some(expected) => expected,
                            None => {
                                rollback(transaction).await;
                                return Err(AttemptRepositoryError::Corrupt);
                            }
                        };
                        let updated =
                            update_attempt_guarded(&transaction, expected, persisted).await;
                        match updated {
                            Ok(true) => {}
                            Ok(false) => {
                                rollback(transaction).await;
                                continue;
                            }
                            Err(storage) => {
                                rollback(transaction).await;
                                return Err(storage);
                            }
                        }

                        if let Err(storage) = insert_events(&transaction, &error.events).await {
                            rollback(transaction).await;
                            return Err(storage);
                        }
                    }

                    if error.persisted.is_some() {
                        if let Err(storage) = transaction.commit().await {
                            return Err(storage.into());
                        }
                    } else {
                        rollback(transaction).await;
                    }
                    return Err(AttemptRepositoryError::Domain(error));
                }
            }
        }

        Err(AttemptRepositoryError::Conflict)
    }

    /// Resumes an attempt after a page reload.
    pub async fn resume(
        &self,
        id: &str,
        client_id: &str,
        now: i64,
    ) -> Result<ResumeResult, AttemptRepositoryError> {
        self.run_transition(id, |current, policy| {
            lifecycle::resume_attempt_with_policy(current, client_id, now, policy)
                .map(|result| (result.clone(), result.attempt, result.events))
        })
        .await
    }

    /// Five-second heartbeat; expires an active attempt at its deadline.
    pub async fn heartbeat(
        &self,
        id: &str,
        client_id: &str,
        now: i64,
    ) -> Result<HeartbeatResult, AttemptRepositoryError> {
        if let Some(attempt) = self.cache.heartbeat(id, client_id, now).await {
            return Ok(HeartbeatResult {
                attempt,
                events: Vec::new(),
            });
        }

        // Heartbeats are the hottest write path: every student polls this while
        // the exam is active. A plain read avoids an immediate transaction and
        // a no-op row update for the common case where nothing changed.
        let current = self.get(id).await?;
        let result = lifecycle::heartbeat_attempt(current.as_ref(), client_id, now)
            .map_err(AttemptRepositoryError::Domain)?;
        if result.events.is_empty() {
            self.cache.store(&result.attempt).await;
            return Ok(result);
        }

        // Only deadline expiry mutates state, so it keeps the guarded
        // transaction that persists the status and writes one audit event.
        self.run_transition(id, |current, _policy| {
            lifecycle::heartbeat_attempt(current, client_id, now)
                .map(|result| (result.clone(), result.attempt, result.events))
        })
        .await
    }

    /// Records a proctoring violation.
    ///
    /// The deadline check is repeated inside the transaction. A racing active
    /// attempt that is already at its deadline is marked `expired` with only
    /// `updated_at`, matching the legacy store. That expiry path writes no
    /// audit entry; the request returns the legacy 409 `expired` error.
    pub async fn record_violation(
        &self,
        id: &str,
        client_id: &str,
        reason: &str,
        now: i64,
    ) -> Result<ViolationResult, AttemptRepositoryError> {
        self.run_transition(id, |current, policy| {
            // Validation order matches the legacy handler: an invalid reason
            // is rejected before device ownership or the deadline race can
            // mutate the row.
            let clean_reason = trim_truncate(reason, policy.max_violation_reason_length as usize);
            if clean_reason.is_empty() {
                return Err(AttemptError::new(
                    400,
                    "invalid-reason",
                    lifecycle::INVALID_VIOLATION_REASON_MESSAGE,
                ));
            }

            if let Some(attempt) = current {
                if attempt.client_id == client_id
                    && attempt.status == AttemptStatus::Active
                    && now >= attempt.deadline
                {
                    // `expire_without_audit` preserves the documented legacy
                    // race shape: status and updated_at change, ended_at and
                    // exit_reason stay absent, and no log row is appended.
                    return Err(
                        AttemptError::new(409, "expired", lifecycle::FINISHED_MESSAGE)
                            .with_persisted(expire_without_audit(attempt, now), Vec::new()),
                    );
                }
            }
            lifecycle::record_violation_with_policy(current, client_id, reason, now, policy)
                .map(|result| (result.clone(), result.attempt, result.events))
        })
        .await
    }

    /// Teacher extension.
    pub async fn extend(
        &self,
        id: &str,
        minutes: i64,
        reason: &str,
        now: i64,
    ) -> Result<ExtendResult, AttemptRepositoryError> {
        self.run_transition(id, |current, policy| {
            lifecycle::extend_attempt_with_policy(current, minutes, reason, now, policy)
                .map(|result| (result.clone(), result.attempt, result.events))
        })
        .await
    }

    /// Student unlock with the current six-digit code.
    pub async fn unlock(
        &self,
        id: &str,
        client_id: &str,
        code: &str,
        new_code: &str,
        now: i64,
    ) -> Result<UnlockResult, AttemptRepositoryError> {
        self.run_transition(id, |current, _policy| {
            lifecycle::unlock_attempt(current, client_id, code, new_code, now)
                .map(|result| (result.clone(), result.attempt, result.events))
        })
        .await
    }

    /// Teacher unlock; rotates the code and clears strikes.
    pub async fn teacher_unlock(
        &self,
        id: &str,
        new_code: &str,
        now: i64,
    ) -> Result<UnlockResult, AttemptRepositoryError> {
        self.run_transition(id, |current, _policy| {
            lifecycle::teacher_unlock_attempt(current, new_code, now)
                .map(|result| (result.clone(), result.attempt, result.events))
        })
        .await
    }

    /// Teacher code refresh without clearing strikes.
    pub async fn refresh_unlock_code(
        &self,
        id: &str,
        new_code: &str,
        now: i64,
    ) -> Result<UnlockResult, AttemptRepositoryError> {
        self.run_transition(id, |current, _policy| {
            lifecycle::refresh_unlock_code(current, new_code, now)
                .map(|result| (result.clone(), result.attempt, result.events))
        })
        .await
    }

    /// Ends an attempt. `client_id` is `Some` for a student and `None` for a
    /// teacher force-end.
    pub async fn end(
        &self,
        id: &str,
        client_id: Option<&str>,
        reason: Option<&str>,
        now: i64,
    ) -> Result<EndResult, AttemptRepositoryError> {
        self.run_transition(id, |current, policy| {
            lifecycle::end_attempt_with_policy(current, client_id, reason, now, policy)
                .map(|result| (result.clone(), result.attempt, result.events))
        })
        .await
    }

    /// Teacher force-end convenience wrapper.
    pub async fn force_end(&self, id: &str, now: i64) -> Result<EndResult, AttemptRepositoryError> {
        self.run_transition(id, |current, policy| {
            lifecycle::end_attempt_with_policy(
                current,
                None,
                Some(lifecycle::FORCE_END_REASON),
                now,
                policy,
            )
            .map(|result| (result.clone(), result.attempt, result.events))
        })
        .await
    }

    /// Applies a precomputed transition only if the row still matches
    /// `expected`.
    ///
    /// Returns `false` without writing anything when the snapshot is stale.
    /// Events are inserted in the same transaction as the update; an event
    /// failure rolls the update back.
    pub async fn persist_transition(
        &self,
        expected: &Attempt,
        next: &Attempt,
        events: &[AttemptEvent],
    ) -> Result<bool, AttemptRepositoryError> {
        self.cache.invalidate(&expected.id).await;
        let transaction = self.store.begin(TransactionMode::Immediate).await?;
        let result = async {
            let updated = update_attempt_guarded(&transaction, expected, next).await?;
            if !updated {
                return Ok(false);
            }
            insert_events(&transaction, events).await?;
            Ok(true)
        }
        .await;

        match result {
            Ok(true) => {
                transaction.commit().await?;
                Ok(true)
            }
            Ok(false) => {
                rollback(transaction).await;
                Ok(false)
            }
            Err(error) => {
                rollback(transaction).await;
                Err(error)
            }
        }
    }

    async fn run_transition<T, F>(
        &self,
        id: &str,
        mut operation: F,
    ) -> Result<T, AttemptRepositoryError>
    where
        F: FnMut(
            Option<&Attempt>,
            &SupervisionPolicy,
        ) -> Result<(T, Attempt, Vec<AttemptEvent>), AttemptError>,
    {
        self.cache.invalidate(id).await;
        let policy = self.policy.get(&self.store).await;
        for _ in 0..MAX_TRANSITION_RETRIES {
            let transaction = self.store.begin(TransactionMode::Immediate).await?;

            let current = match load_attempt(&transaction, id).await {
                Ok(value) => value,
                Err(error) => {
                    rollback(transaction).await;
                    return Err(error);
                }
            };

            match operation(current.as_ref(), &policy) {
                Ok((value, next, events)) => {
                    let expected = match current.as_ref() {
                        Some(expected) => expected,
                        None => {
                            rollback(transaction).await;
                            return Err(AttemptRepositoryError::Corrupt);
                        }
                    };
                    match update_attempt_guarded(&transaction, expected, &next).await {
                        Ok(true) => {}
                        Ok(false) => {
                            rollback(transaction).await;
                            continue;
                        }
                        Err(error) => {
                            rollback(transaction).await;
                            return Err(error);
                        }
                    }

                    if let Err(error) = insert_events(&transaction, &events).await {
                        rollback(transaction).await;
                        return Err(error);
                    }

                    if let Err(error) = transaction.commit().await {
                        return Err(error.into());
                    }
                    return Ok(value);
                }
                Err(error) => {
                    if let Some(persisted) = error.persisted.as_ref() {
                        let expected = match current.as_ref() {
                            Some(expected) => expected,
                            None => {
                                rollback(transaction).await;
                                return Err(AttemptRepositoryError::Corrupt);
                            }
                        };
                        match update_attempt_guarded(&transaction, expected, persisted).await {
                            Ok(true) => {}
                            Ok(false) => {
                                rollback(transaction).await;
                                continue;
                            }
                            Err(storage) => {
                                rollback(transaction).await;
                                return Err(storage);
                            }
                        }

                        if let Err(storage) = insert_events(&transaction, &error.events).await {
                            rollback(transaction).await;
                            return Err(storage);
                        }
                        if let Err(storage) = transaction.commit().await {
                            return Err(storage.into());
                        }
                    } else {
                        rollback(transaction).await;
                    }
                    return Err(AttemptRepositoryError::Domain(error));
                }
            }
        }

        Err(AttemptRepositoryError::Conflict)
    }
}

// ---------------------------------------------------------------------------
// Transaction helpers
// ---------------------------------------------------------------------------

async fn load_attempt(
    transaction: &Transaction,
    id: &str,
) -> Result<Option<Attempt>, AttemptRepositoryError> {
    let row = transaction
        .query_one(
            &format!("{SELECT_COLUMNS} WHERE id = ?1"),
            &[SqlValue::Text(id.to_owned())],
        )
        .await?;
    row.as_ref().map(AttemptRow::from_row).transpose()
}

async fn load_newest_open(
    transaction: &Transaction,
    nisn: &str,
) -> Result<Option<Attempt>, AttemptRepositoryError> {
    let row = transaction
        .query_one(
            &format!(
                "{SELECT_COLUMNS} WHERE nisn = ?1 AND status <> 'finished' \
                 ORDER BY created_at DESC, rowid ASC LIMIT 1"
            ),
            &[SqlValue::Text(nisn.to_owned())],
        )
        .await?;
    row.as_ref().map(AttemptRow::from_row).transpose()
}

async fn insert_attempt(
    transaction: &Transaction,
    attempt: &Attempt,
) -> Result<bool, AttemptRepositoryError> {
    let inserted = transaction
        .execute(INSERT_ATTEMPT_IF_NO_ACTIVE_SQL, &attempt_params(attempt))
        .await?;
    Ok(inserted == 1)
}

async fn update_attempt_guarded(
    transaction: &Transaction,
    expected: &Attempt,
    next: &Attempt,
) -> Result<bool, AttemptRepositoryError> {
    if next.id != expected.id {
        return Err(AttemptRepositoryError::Corrupt);
    }

    let mut params = attempt_params(next);
    // attempt_params supplies ?1..?29 with next's id first. The update targets
    // the snapshot row, never a caller-supplied replacement id.
    params[0] = SqlValue::Text(expected.id.clone());
    // The SET clause reuses ?2 onwards. The WHERE guard receives the snapshot
    // values appended here.
    params.push(SqlValue::Text(expected.status.as_str().to_owned())); // ?30
    params.push(SqlValue::Integer(expected.deadline)); // ?31
    params.push(SqlValue::Integer(i64::from(expected.violations))); // ?32
    params.push(SqlValue::Integer(i64::from(expected.strikes))); // ?33
    params.push(SqlValue::Integer(i64::from(expected.unlock_count))); // ?34
    params.push(SqlValue::Integer(i64::from(expected.extension_count))); // ?35
    params.push(SqlValue::Integer(i64::from(expected.resume_count))); // ?36
    params.push(SqlValue::Text(format_utc_iso(expected.updated_at))); // ?37
    params.push(optional_text(expected.unlock_code.as_deref())); // ?38
    params.push(optional_time(expected.last_unlock_at)); // ?39
    params.push(optional_time(expected.unlock_code_updated_at)); // ?40
    params.push(optional_time(expected.last_violation_at)); // ?41
    params.push(optional_text(expected.last_violation_reason.as_deref())); // ?42
    params.push(optional_time(expected.ended_at)); // ?43
    params.push(optional_text(expected.exit_reason.as_deref())); // ?44
    params.push(SqlValue::Integer(expected.extended_ms)); // ?45
    params.push(optional_time(expected.last_extended_at)); // ?46
    params.push(optional_text(expected.last_extension_reason.as_deref())); // ?47
    params.push(SqlValue::Integer(i64::from(
        expected.resume_after_extension,
    ))); // ?48

    let updated = transaction
        .execute(
            "UPDATE attempts SET \
                 exam_id = ?2, subject = ?3, student_name = ?4, nisn = ?5, \
                 client_id = ?6, status = ?7, started_at = ?8, deadline = ?9, \
                 violations = ?10, strikes = ?11, unlock_count = ?12, \
                 unlock_code = ?13, unlock_code_updated_at = ?14, \
                 last_unlock_at = ?15, resume_count = ?16, last_resume_at = ?17, \
                 last_violation_at = ?18, last_violation_reason = ?19, \
                 ended_at = ?20, exit_reason = ?21, extension_count = ?22, \
                 extended_ms = ?23, last_extended_at = ?24, \
                 last_extension_reason = ?25, resume_after_extension = ?26, \
                 updated_at = ?28, exam_room = ?29 \
             WHERE id = ?1 \
               AND status = ?30 AND deadline = ?31 AND violations = ?32 \
               AND strikes = ?33 AND unlock_count = ?34 \
               AND extension_count = ?35 AND resume_count = ?36 \
               AND updated_at = ?37 \
               AND unlock_code IS ?38 AND last_unlock_at IS ?39 \
               AND unlock_code_updated_at IS ?40 \
               AND last_violation_at IS ?41 \
               AND last_violation_reason IS ?42 \
               AND ended_at IS ?43 AND exit_reason IS ?44 \
               AND extended_ms = ?45 AND last_extended_at IS ?46 \
               AND last_extension_reason IS ?47 \
               AND resume_after_extension = ?48",
            &params,
        )
        .await?;
    Ok(updated == 1)
}

async fn insert_events(
    transaction: &Transaction,
    events: &[AttemptEvent],
) -> Result<(), AttemptRepositoryError> {
    for event in events {
        transaction
            .execute(
                "INSERT INTO logs (\
                     id, attempt_id, kind, reason, total_violations, student_name, \
                     nisn, subject, \"timestamp\", created_at, exam_room\
                 ) VALUES (\
                     ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, \
                     COALESCE((\
                         SELECT CASE WHEN a.exam_room = '' THEN '' \
                                     ELSE CAST(CAST(a.exam_room AS INTEGER) AS TEXT) END \
                           FROM attempts a WHERE a.id = ?2\
                     ), '')\
                 )",
                &[
                    SqlValue::Text(new_event_id()?),
                    SqlValue::Text(event.attempt_id.clone()),
                    SqlValue::Text(event.kind.as_str().to_owned()),
                    SqlValue::Text(truncate_chars(&event.reason, 512)),
                    SqlValue::Integer(i64::from(event.total_violations)),
                    SqlValue::Text(event.student_name.clone()),
                    SqlValue::Text(event.nisn.clone()),
                    SqlValue::Text(event.subject.clone()),
                    SqlValue::Text(legacy_timestamp(event.at)),
                    SqlValue::Text(format_utc_iso(event.at)),
                ],
            )
            .await?;
    }
    Ok(())
}

fn attempt_params(attempt: &Attempt) -> Vec<SqlValue> {
    vec![
        SqlValue::Text(attempt.id.clone()),
        SqlValue::Text(attempt.exam_id.clone()),
        SqlValue::Text(attempt.subject.clone()),
        SqlValue::Text(attempt.student_name.clone()),
        SqlValue::Text(attempt.nisn.clone()),
        SqlValue::Text(attempt.client_id.clone()),
        SqlValue::Text(attempt.status.as_str().to_owned()),
        SqlValue::Text(format_utc_iso(attempt.started_at)),
        SqlValue::Integer(attempt.deadline),
        SqlValue::Integer(i64::from(attempt.violations)),
        SqlValue::Integer(i64::from(attempt.strikes)),
        SqlValue::Integer(i64::from(attempt.unlock_count)),
        optional_text(attempt.unlock_code.as_deref()),
        optional_time(attempt.unlock_code_updated_at),
        optional_time(attempt.last_unlock_at),
        SqlValue::Integer(i64::from(attempt.resume_count)),
        SqlValue::Text(format_utc_iso(
            attempt.last_resume_at.unwrap_or(attempt.started_at),
        )),
        optional_time(attempt.last_violation_at),
        optional_text(attempt.last_violation_reason.as_deref()),
        optional_time(attempt.ended_at),
        optional_text(attempt.exit_reason.as_deref()),
        SqlValue::Integer(i64::from(attempt.extension_count)),
        SqlValue::Integer(attempt.extended_ms),
        optional_time(attempt.last_extended_at),
        optional_text(attempt.last_extension_reason.as_deref()),
        SqlValue::Integer(i64::from(attempt.resume_after_extension)),
        SqlValue::Text(format_utc_iso(attempt.created_at)),
        SqlValue::Text(format_utc_iso(attempt.updated_at)),
        SqlValue::Text(attempt.exam_room.clone()),
    ]
}

fn optional_text(value: Option<&str>) -> SqlValue {
    match value {
        Some(value) => SqlValue::Text(value.to_owned()),
        None => SqlValue::Null,
    }
}

fn optional_time(value: Option<i64>) -> SqlValue {
    match value {
        Some(value) => SqlValue::Text(format_utc_iso(value)),
        None => SqlValue::Null,
    }
}

async fn rollback(transaction: Transaction) {
    let _ = transaction.rollback().await;
}

/// Legacy violation-race expiry: only `status` and `updated_at` change.
fn expire_without_audit(attempt: &Attempt, now: i64) -> Attempt {
    let mut expired = attempt.clone();
    expired.status = AttemptStatus::Expired;
    expired.updated_at = now;
    expired
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

// ---------------------------------------------------------------------------
// Row mapping
// ---------------------------------------------------------------------------

struct AttemptRow;

impl AttemptRow {
    fn from_row(row: &Row) -> Result<Attempt, AttemptRepositoryError> {
        let status = match row.text("status") {
            Some("active") => AttemptStatus::Active,
            Some("expired") => AttemptStatus::Expired,
            Some("finished") => AttemptStatus::Finished,
            _ => return Err(AttemptRepositoryError::Corrupt),
        };

        Ok(Attempt {
            id: text(row, "id")?,
            exam_id: text(row, "exam_id")?,
            subject: text(row, "subject")?,
            student_name: text(row, "student_name")?,
            nisn: text(row, "nisn")?,
            exam_room: row.text("exam_room").unwrap_or("").to_owned(),
            client_id: text(row, "client_id")?,
            status,
            started_at: time(row, "started_at")?,
            deadline: row
                .integer("deadline")
                .filter(|value| *value > 0)
                .ok_or(AttemptRepositoryError::Corrupt)?,
            violations: count(row, "violations")?,
            strikes: count(row, "strikes")?,
            unlock_count: count(row, "unlock_count")?,
            unlock_code: optional_string(row, "unlock_code"),
            resume_count: count(row, "resume_count")?,
            extension_count: count(row, "extension_count")?,
            extended_ms: row
                .integer("extended_ms")
                .filter(|value| *value >= 0)
                .ok_or(AttemptRepositoryError::Corrupt)?,
            last_extended_at: optional_time_column(row, "last_extended_at")?,
            last_extension_reason: optional_string(row, "last_extension_reason"),
            resume_after_extension: match row.integer("resume_after_extension") {
                Some(0) => false,
                Some(1) => true,
                _ => return Err(AttemptRepositoryError::Corrupt),
            },
            last_resume_at: optional_time_column(row, "last_resume_at")?,
            last_violation_at: optional_time_column(row, "last_violation_at")?,
            last_violation_reason: optional_string(row, "last_violation_reason"),
            unlock_code_updated_at: optional_time_column(row, "unlock_code_updated_at")?,
            last_unlock_at: optional_time_column(row, "last_unlock_at")?,
            ended_at: optional_time_column(row, "ended_at")?,
            exit_reason: optional_string(row, "exit_reason"),
            created_at: time(row, "created_at")?,
            updated_at: time(row, "updated_at")?,
        })
    }
}

fn text(row: &Row, column: &str) -> Result<String, AttemptRepositoryError> {
    row.text(column)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or(AttemptRepositoryError::Corrupt)
}

fn optional_string(row: &Row, column: &str) -> Option<String> {
    row.text(column).map(str::to_owned)
}

fn count(row: &Row, column: &str) -> Result<u32, AttemptRepositoryError> {
    row.integer(column)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or(AttemptRepositoryError::Corrupt)
}

fn time(row: &Row, column: &str) -> Result<i64, AttemptRepositoryError> {
    row.text(column)
        .and_then(parse_utc_iso)
        .ok_or(AttemptRepositoryError::Corrupt)
}

fn optional_time_column(row: &Row, column: &str) -> Result<Option<i64>, AttemptRepositoryError> {
    match row.text(column) {
        Some(value) => parse_utc_iso(value)
            .map(Some)
            .ok_or(AttemptRepositoryError::Corrupt),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------------
// Time conversion
// ---------------------------------------------------------------------------

/// Format Unix milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn format_utc_iso(ms: i64) -> String {
    let days = ms.div_euclid(MILLIS_PER_DAY);
    let in_day = ms.rem_euclid(MILLIS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let hour = in_day / MILLIS_PER_HOUR;
    let minute = (in_day % MILLIS_PER_HOUR) / MILLIS_PER_MINUTE;
    let second = (in_day % MILLIS_PER_MINUTE) / MILLIS_PER_SECOND;
    let millis = in_day % MILLIS_PER_SECOND;
    format!(
        "{}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z",
        format_year(year)
    )
}

/// Parse the UTC ISO timestamps this repository writes. Millisecond precision
/// is accepted but not required.
fn parse_utc_iso(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year = parse_digits(&bytes[0..4])?;
    let month = parse_digits(&bytes[5..7])?;
    let day = parse_digits(&bytes[8..10])?;
    let hour = parse_digits(&bytes[11..13])?;
    let minute = parse_digits(&bytes[14..16])?;
    let second = parse_digits(&bytes[17..19])?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }

    let millis = if bytes.len() >= 24 && bytes[19] == b'.' {
        parse_digits(&bytes[20..23])?
    } else {
        0
    };

    days_from_civil(year, month as u32, day as u32)
        .checked_mul(MILLIS_PER_DAY)?
        .checked_add(hour * MILLIS_PER_HOUR)?
        .checked_add(minute * MILLIS_PER_MINUTE)?
        .checked_add(second * MILLIS_PER_SECOND)?
        .checked_add(millis)
}

fn parse_digits(bytes: &[u8]) -> Option<i64> {
    let mut value = 0_i64;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(i64::from(byte - b'0'))?;
    }
    Some(value)
}

fn format_year(year: i64) -> String {
    if year < 0 {
        format!("-{:04}", -year)
    } else {
        format!("{year:04}")
    }
}

/// Legacy `toLocaleString('id-ID')` shape used by the `logs.timestamp` column.
/// Fixed WIB (UTC+7) because Jakarta has no daylight saving time.
fn legacy_timestamp(ms: i64) -> String {
    let shifted = ms.saturating_add(PORTAL_OFFSET_HOURS * MILLIS_PER_HOUR);
    let days = shifted.div_euclid(MILLIS_PER_DAY);
    let in_day = shifted.rem_euclid(MILLIS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let hour = in_day / MILLIS_PER_HOUR;
    let minute = (in_day % MILLIS_PER_HOUR) / MILLIS_PER_MINUTE;
    let second = (in_day % MILLIS_PER_MINUTE) / MILLIS_PER_SECOND;
    format!("{day}/{month}/{year}, {hour:02}.{minute:02}.{second:02}")
}

// Howard Hinnant's civil calendar algorithms, shifted to the Unix epoch.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month as u32, day as u32)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month = i64::from(month);
    let day = i64::from(day);
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

// ---------------------------------------------------------------------------
// Identifiers
// ---------------------------------------------------------------------------

/// Generates the legacy-format random UUID log id.
fn new_event_id() -> Result<String, AttemptRepositoryError> {
    use std::fmt::Write as _;

    let mut rng = OsRng;
    let mut bytes = [0u8; 16];
    rng.try_fill_bytes(&mut bytes)
        .map_err(|_| AttemptRepositoryError::Storage(StorageError::Internal))?;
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
