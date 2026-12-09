//! Exam persistence and response projections (Task D1 repository portion).
//!
//! This module owns the database-facing side of the legacy `/api/exams`
//! contract. It is deliberately limited to storage, validation helpers, and
//! safe response shapes; HTTP routing, authentication, and the student unlock
//! lifecycle live in their own modules.
//!
//! # Safety rules
//!
//! * Every statement uses bound parameters. Caller values never become SQL.
//! * [`PublicExam`] is a separate struct with only the documented public
//!   fields, so a PIN, per-exam URL, or the global form URL cannot leak through
//!   serialization. [`TeacherExam`] opts into the teacher-only fields.
//! * [`Exam`] intentionally does not implement `Serialize`: handlers must pick
//!   a projection.
//! * Form URL resolution follows the legacy precedence: a per-exam URL wins;
//!   otherwise the global URL applies only while `uses_global_url` is enabled.
//!
//! # Legacy behavior preserved
//!
//! * Creation validation order and messages come from [`NewExam::from_request`]:
//!   subject, date, time, duration (delegated to [`crate::exams::time`]), PIN,
//!   then optional URL. Text fields are trimmed.
//! * Textual schedules such as `2026-02-31` and `25:99` remain accepted
//!   because legacy creation only checks the `YYYY-MM-DD` / `HH:MM` shape.
//! * An empty URL stores `url = ''` with `uses_global_url = true`; a non-empty
//!   URL stores the value with `uses_global_url = false`.
//! * PIN shuffle preserves a current length of 4-6 characters, otherwise it
//!   falls back to four digits, matching the legacy handler.
//! * Lists preserve stored insertion order and have no pagination or sort, as
//!   documented in `docs/contracts/api-inventory.md`.

use rand_core::{OsRng, RngCore};
use serde::Serialize;
use thiserror::Error;

use crate::exams::time::{validate_exam_schedule, ExamSchedule, ExamScheduleError};
use crate::storage::{Row, SqlValue, StorageError, Store, Transaction, TransactionMode};

const SELECT_EXAMS_SQL: &str = concat!(
    "SELECT ",
    "id, subject, date, start_time, end_time, duration, pin, url, uses_global_url, created_at, updated_at",
    " FROM exams ORDER BY rowid ASC"
);

const SELECT_EXAM_SQL: &str = concat!(
    "SELECT ",
    "id, subject, date, start_time, end_time, duration, pin, url, uses_global_url, created_at, updated_at",
    " FROM exams WHERE id = ?1"
);

/// Reads the exam row and the portal global form URL in one statement.
///
/// The student unlock and resume paths need both values. A scalar subquery
/// keeps the pair consistent and removes one cross-region round trip.
const SELECT_EXAM_WITH_GLOBAL_URL_SQL: &str = concat!(
    "SELECT e.id, e.subject, e.date, e.start_time, e.end_time, e.duration, e.pin, ",
    "e.url, e.uses_global_url, e.created_at, e.updated_at, ",
    "COALESCE(s.google_form_url, '') AS global_form_url ",
    "FROM exams e LEFT JOIN settings s ON s.id = 'portal' WHERE e.id = ?1"
);

const SELECT_EXAMS_WITH_GLOBAL_URL_SQL: &str = concat!(
    "SELECT e.id, e.subject, e.date, e.start_time, e.end_time, e.duration, e.pin, ",
    "e.url, e.uses_global_url, e.created_at, e.updated_at, ",
    "COALESCE(s.google_form_url, '') AS global_form_url ",
    "FROM exams e LEFT JOIN settings s ON s.id = 'portal' ORDER BY e.rowid ASC"
);

const INSERT_EXAM_SQL: &str = "INSERT INTO exams \
     (id, subject, date, start_time, end_time, duration, pin, url, uses_global_url) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";

const SELECT_EXAM_PIN_SQL: &str = "SELECT pin FROM exams WHERE id = ?1";

const UPDATE_EXAM_PIN_SQL: &str = "UPDATE exams \
     SET pin = ?1, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
     WHERE id = ?2";

const DELETE_EXAM_SQL: &str = "DELETE FROM exams WHERE id = ?1";

const SELECT_GLOBAL_FORM_URL_SQL: &str = "SELECT google_form_url FROM settings WHERE id = ?1";

/// A stored exam row.
///
/// This type is the persistence shape, not an API payload. In particular it
/// does not implement `Serialize`; use [`PublicExam`] or [`TeacherExam`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exam {
    pub id: String,
    pub subject: String,
    pub date: String,
    pub start_time: String,
    pub end_time: String,
    pub duration: u16,
    pub pin: String,
    pub url: String,
    pub uses_global_url: bool,
    pub created_at: String,
    pub updated_at: String,
}

impl Exam {
    /// Public projection: no PIN, no per-exam URL, no `usesGlobalUrl`.
    pub fn public(&self, global_form_url: &str) -> PublicExam {
        PublicExam::from_exam(self, global_form_url)
    }

    /// Teacher projection: public fields plus PIN, stored URL, and the global
    /// URL flag.
    pub fn teacher(&self, global_form_url: &str) -> TeacherExam {
        TeacherExam::from_exam(self, global_form_url)
    }
}

/// Exam fields safe for unauthenticated callers.
///
/// The field list is intentionally closed. Adding a field here is the only way
/// it can appear in a public response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicExam {
    pub id: String,
    pub subject: String,
    pub date: String,
    pub start_time: String,
    pub end_time: String,
    pub duration: u16,
    pub has_form: bool,
}

impl PublicExam {
    pub fn from_exam(exam: &Exam, global_form_url: &str) -> Self {
        Self {
            id: exam.id.clone(),
            subject: exam.subject.clone(),
            date: exam.date.clone(),
            start_time: exam.start_time.clone(),
            end_time: exam.end_time.clone(),
            duration: exam.duration,
            has_form: !resolve_form_url(exam, global_form_url).is_empty(),
        }
    }
}

/// Teacher-only exam projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeacherExam {
    #[serde(flatten)]
    pub public: PublicExam,
    pub pin: String,
    pub url: String,
    pub uses_global_url: bool,
}

impl TeacherExam {
    pub fn from_exam(exam: &Exam, global_form_url: &str) -> Self {
        Self {
            public: PublicExam::from_exam(exam, global_form_url),
            pin: exam.pin.clone(),
            url: exam.url.clone(),
            uses_global_url: exam.uses_global_url,
        }
    }
}

/// Resolve the form URL exactly like the legacy `resolveExamUrl`.
///
/// A per-exam URL always wins. An empty URL falls back to the global URL only
/// when the row allows global use.
pub fn resolve_form_url<'a>(exam: &'a Exam, global_form_url: &'a str) -> &'a str {
    if !exam.url.is_empty() {
        &exam.url
    } else if exam.uses_global_url {
        global_form_url
    } else {
        ""
    }
}

/// Validation failure for a new exam.
///
/// Variants carry the exact legacy Indonesian messages and request field names
/// so the HTTP layer can return `{message}` without re-deriving text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ExamValidationError {
    #[error("{0}")]
    Schedule(#[from] ExamScheduleError),
    #[error("PIN ujian harus 4-6 digit angka.")]
    Pin,
    #[error("Link Google Form tidak valid.")]
    FormUrl,
}

impl ExamValidationError {
    /// Exact legacy response message.
    pub const fn message(self) -> &'static str {
        match self {
            Self::Schedule(error) => error.message(),
            Self::Pin => "PIN ujian harus 4-6 digit angka.",
            Self::FormUrl => "Link Google Form tidak valid.",
        }
    }

    /// Request field or fields responsible for the failure.
    pub const fn field(self) -> &'static str {
        match self {
            Self::Schedule(error) => error.field(),
            Self::Pin => "pin",
            Self::FormUrl => "url",
        }
    }
}

/// Validated input for creating an exam.
///
/// Build it with [`NewExam::from_request`] to reproduce the legacy validation
/// pipeline and trimming. [`ExamRepository::create`] validates again so a
/// directly constructed value cannot bypass the checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewExam {
    pub id: String,
    pub subject: String,
    pub date: String,
    pub start_time: String,
    pub end_time: String,
    pub duration: u16,
    pub pin: String,
    pub url: String,
}

impl NewExam {
    /// Validate request fields in the legacy order and build a new exam.
    ///
    /// `duration` is an `f64` because the legacy handler uses `Number(value)`;
    /// only finite integral values from 1 through 600 pass. An empty URL is
    /// valid and means "use the global form URL".
    pub fn from_request(
        subject: &str,
        date: &str,
        start_time: &str,
        end_time: &str,
        duration: f64,
        pin: &str,
        url: &str,
    ) -> Result<Self, ExamValidationError> {
        let schedule = validate_exam_schedule(subject, date, start_time, end_time, duration)?;
        let pin = pin.trim();
        validate_new_pin(pin)?;
        let url = url.trim();
        if !url.is_empty() && !is_valid_form_url(url) {
            return Err(ExamValidationError::FormUrl);
        }

        Ok(Self {
            id: new_exam_id(),
            subject: schedule.subject,
            date: schedule.date,
            start_time: schedule.start_time,
            end_time: schedule.end_time,
            duration: schedule.duration_minutes,
            pin: pin.to_owned(),
            url: url.to_owned(),
        })
    }

    /// Revalidate the stored fields and return the normalized schedule.
    ///
    /// Direct construction is allowed for handlers that already own parsed
    /// values, but persistence still refuses invalid PINs, schedules, and URLs.
    fn validated_schedule(&self) -> Result<ExamSchedule, ExamValidationError> {
        let schedule = validate_exam_schedule(
            &self.subject,
            &self.date,
            &self.start_time,
            &self.end_time,
            self.duration as f64,
        )?;
        validate_new_pin(self.pin.trim())?;
        let url = self.url.trim();
        if !url.is_empty() && !is_valid_form_url(url) {
            return Err(ExamValidationError::FormUrl);
        }
        Ok(schedule)
    }
}

/// Sanitized repository failure. Database messages never reach callers.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExamRepositoryError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Validation(#[from] ExamValidationError),
    /// A stored row violated the repository's invariants.
    #[error("stored exam row is invalid")]
    CorruptRow,
}

/// Exam persistence bound to one [`Store`].
pub struct ExamRepository<'a> {
    store: &'a Store,
}

impl<'a> ExamRepository<'a> {
    pub fn new(store: &'a Store) -> Self {
        Self { store }
    }

    /// List stored exams in insertion order.
    pub async fn list(&self) -> Result<Vec<Exam>, ExamRepositoryError> {
        let rows = self.store.query(SELECT_EXAMS_SQL, &[]).await?;
        rows.iter().map(exam_from_row).collect()
    }

    /// List public projections. `global_form_url` is the already resolved
    /// settings/environment fallback; its value is only used to compute
    /// `hasForm` and is never serialized.
    pub async fn list_public(
        &self,
        global_form_url: &str,
    ) -> Result<Vec<PublicExam>, ExamRepositoryError> {
        Ok(self
            .list()
            .await?
            .iter()
            .map(|exam| exam.public(global_form_url))
            .collect())
    }

    /// List teacher projections.
    pub async fn list_teacher(
        &self,
        global_form_url: &str,
    ) -> Result<Vec<TeacherExam>, ExamRepositoryError> {
        Ok(self
            .list()
            .await?
            .iter()
            .map(|exam| exam.teacher(global_form_url))
            .collect())
    }

    /// Find one exam by ID.
    pub async fn find(&self, id: &str) -> Result<Option<Exam>, ExamRepositoryError> {
        let row = self
            .store
            .query_one(SELECT_EXAM_SQL, &[SqlValue::Text(id.to_owned())])
            .await?;
        row.as_ref().map(exam_from_row).transpose()
    }

    /// Reads one exam together with the portal global form URL.
    ///
    /// The raw settings value is returned. Callers apply the environment
    /// fallback when it is empty, matching [`Self::load_global_form_url`].
    pub async fn find_with_global_form_url(
        &self,
        id: &str,
    ) -> Result<Option<(Exam, String)>, ExamRepositoryError> {
        let row = self
            .store
            .query_one(
                SELECT_EXAM_WITH_GLOBAL_URL_SQL,
                &[SqlValue::Text(id.to_owned())],
            )
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let exam = exam_from_row(&row)?;
        let global_form_url = row.text("global_form_url").unwrap_or_default().to_owned();
        Ok(Some((exam, global_form_url)))
    }

    /// Lists exams together with the portal global form URL in one statement.
    ///
    /// The URL is identical on every row because the subquery targets the
    /// singleton settings row. An empty list returns an empty URL; callers
    /// apply the environment fallback if they need one.
    pub async fn list_with_global_form_url(
        &self,
    ) -> Result<(Vec<Exam>, String), ExamRepositoryError> {
        let rows = self
            .store
            .query(SELECT_EXAMS_WITH_GLOBAL_URL_SQL, &[])
            .await?;
        let global_form_url = rows
            .first()
            .and_then(|row| row.text("global_form_url"))
            .unwrap_or_default()
            .to_owned();
        let exams = rows.iter().map(exam_from_row).collect::<Result<_, _>>()?;
        Ok((exams, global_form_url))
    }

    /// Insert a validated exam and return the stored row.
    ///
    /// The database's default UTC timestamps are used, so the returned row
    /// carries exactly what another reader will see. A duplicate ID surfaces
    /// as [`StorageError::Conflict`].
    pub async fn create(&self, input: &NewExam) -> Result<Exam, ExamRepositoryError> {
        let schedule = input.validated_schedule()?;
        let id = input.id.trim();
        let pin = input.pin.trim();
        let url = input.url.trim();
        let uses_global_url = if url.is_empty() { 1 } else { 0 };

        self.store
            .execute(
                INSERT_EXAM_SQL,
                &[
                    SqlValue::Text(id.to_owned()),
                    SqlValue::Text(schedule.subject),
                    SqlValue::Text(schedule.date),
                    SqlValue::Text(schedule.start_time),
                    SqlValue::Text(schedule.end_time),
                    SqlValue::Integer(i64::from(schedule.duration_minutes)),
                    SqlValue::Text(pin.to_owned()),
                    SqlValue::Text(url.to_owned()),
                    SqlValue::Integer(uses_global_url),
                ],
            )
            .await?;

        self.find(id).await?.ok_or(ExamRepositoryError::CorruptRow)
    }

    /// Delete an exam. Returns `false` when no row matched.
    ///
    /// Attempts and logs are intentionally left untouched; their snapshot
    /// fields preserve audit context after the exam is gone.
    pub async fn delete(&self, id: &str) -> Result<bool, ExamRepositoryError> {
        let affected = self
            .store
            .execute(DELETE_EXAM_SQL, &[SqlValue::Text(id.to_owned())])
            .await?;
        Ok(affected > 0)
    }

    /// Rotate an exam PIN and return the updated row.
    ///
    /// The read, generated PIN, and update share one immediate transaction so
    /// two concurrent shuffles cannot interleave their reads and writes. The
    /// generated length preserves the current 4-6 character length, falling
    /// back to four, matching the legacy handler.
    pub async fn shuffle_pin(&self, id: &str) -> Result<Option<Exam>, ExamRepositoryError> {
        let transaction = self.store.begin(TransactionMode::Immediate).await?;
        match shuffle_pin_in_transaction(&transaction, id).await {
            Ok(value) => {
                transaction.commit().await?;
                Ok(value)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Read the global Google Form URL from the `settings` row.
    ///
    /// The legacy fallback chain continues with `GOOGLE_FORM_URL` at the HTTP
    /// layer. An absent row or empty value returns an empty string.
    pub async fn load_global_form_url(&self) -> Result<String, ExamRepositoryError> {
        let row = self
            .store
            .query_one(
                SELECT_GLOBAL_FORM_URL_SQL,
                &[SqlValue::Text("portal".to_owned())],
            )
            .await?;
        Ok(row
            .and_then(|row| row.text("google_form_url").map(str::to_owned))
            .unwrap_or_default())
    }
}

async fn shuffle_pin_in_transaction(
    transaction: &Transaction,
    id: &str,
) -> Result<Option<Exam>, ExamRepositoryError> {
    let existing = transaction
        .query_one(SELECT_EXAM_PIN_SQL, &[SqlValue::Text(id.to_owned())])
        .await?;
    let Some(existing) = existing else {
        return Ok(None);
    };
    let current_pin = existing
        .text("pin")
        .ok_or(ExamRepositoryError::CorruptRow)?;
    let pin = generate_pin(current_pin);

    transaction
        .execute(
            UPDATE_EXAM_PIN_SQL,
            &[SqlValue::Text(pin), SqlValue::Text(id.to_owned())],
        )
        .await?;

    let updated = transaction
        .query_one(SELECT_EXAM_SQL, &[SqlValue::Text(id.to_owned())])
        .await?;
    updated.as_ref().map(exam_from_row).transpose()
}

fn exam_from_row(row: &Row) -> Result<Exam, ExamRepositoryError> {
    let text = |column: &str| {
        row.text(column)
            .map(str::to_owned)
            .ok_or(ExamRepositoryError::CorruptRow)
    };
    let duration = u16::try_from(
        row.integer("duration")
            .ok_or(ExamRepositoryError::CorruptRow)?,
    )
    .map_err(|_| ExamRepositoryError::CorruptRow)?;
    let uses_global_url = match row.integer("uses_global_url") {
        Some(0) => false,
        Some(1) => true,
        _ => return Err(ExamRepositoryError::CorruptRow),
    };

    Ok(Exam {
        id: text("id")?,
        subject: text("subject")?,
        date: text("date")?,
        start_time: text("start_time")?,
        end_time: text("end_time")?,
        duration,
        pin: text("pin")?,
        url: text("url")?,
        uses_global_url,
        created_at: text("created_at")?,
        updated_at: text("updated_at")?,
    })
}

fn validate_new_pin(pin: &str) -> Result<(), ExamValidationError> {
    let bytes = pin.as_bytes();
    if (4..=6).contains(&bytes.len()) && bytes.iter().all(u8::is_ascii_digit) {
        Ok(())
    } else {
        Err(ExamValidationError::Pin)
    }
}

/// Accept absolute `http:` or `https:` URLs, matching the legacy `new URL`
/// protocol check closely enough for form links.
///
/// Empty strings are handled by the caller as "no per-exam URL". Whitespace
/// and control characters are rejected so a value cannot split a header or
/// profile as two URLs later.
pub fn is_valid_form_url(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty()
        || value.contains('\\')
        || value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return false;
    }

    let Some((scheme, remainder)) = value.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }

    let authority = remainder.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return false;
    }

    // Credentials are allowed by WHATWG URLs, so only the host and port are
    // validated here.
    let host_and_port = authority.rsplit('@').next().unwrap_or(authority);
    if host_and_port.starts_with('[') {
        let Some(end) = host_and_port.find(']') else {
            return false;
        };
        if end == 1 {
            return false;
        }
        return match &host_and_port[end + 1..] {
            "" => true,
            rest => match rest.strip_prefix(':') {
                Some(port) => is_valid_port(port),
                None => false,
            },
        };
    }

    let (host, port) = match host_and_port.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (host_and_port, None),
    };
    if host.is_empty() {
        return false;
    }
    match port {
        Some(port) => is_valid_port(port),
        None => true,
    }
}

fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port
            .parse::<u32>()
            .map(|value| value <= 65_535)
            .unwrap_or(false)
}

/// Legacy PIN length rule: preserve 4-6, otherwise generate four digits.
pub fn pin_length(current_pin: &str) -> usize {
    match current_pin.len() {
        4..=6 => current_pin.len(),
        _ => 4,
    }
}

/// Generate a cryptographically random numeric PIN.
///
/// Rejection sampling keeps every value in range equally likely even though
/// 2^32 is not a multiple of 10^length.
pub fn generate_pin(current_pin: &str) -> String {
    let length = pin_length(current_pin);
    let limit = 10u32.pow(length as u32);
    let zone = u32::MAX - (u32::MAX % limit);
    let mut rng = OsRng;
    loop {
        let value = rng.next_u32();
        if value < zone {
            return format!("{:0width$}", value % limit, width = length);
        }
    }
}

/// Legacy exam ID shape: `exam_` followed by a random UUID v4.
pub fn new_exam_id() -> String {
    format!("exam_{}", uuid_v4())
}

/// RFC 4122 version 4 UUID in lowercase hexadecimal.
pub fn uuid_v4() -> String {
    use std::fmt::Write;

    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    let mut value = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            value.push('-');
        }
        write!(value, "{byte:02x}").expect("writing to a String cannot fail");
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_url_accepts_only_absolute_http_schemes() {
        for value in [
            "https://docs.google.com/forms/d/e/example/viewform",
            "http://example.test/form",
            "HTTPS://Example.test/form",
            "https://example.test:8443/form",
            "https://user:pass@example.test/form",
            "https://[::1]/form",
        ] {
            assert!(is_valid_form_url(value), "{value} should be accepted");
        }

        for value in [
            "",
            " ",
            "ftp://example.test/form",
            "javascript:alert(1)",
            "https://",
            "https:///path",
            "https://example.test:notaport/form",
            "https://example.test:70000/form",
            "https://exa mple.test/form",
            "//example.test/form",
            "https://example.test\\@attacker.test/form",
        ] {
            assert!(!is_valid_form_url(value), "{value} should be rejected");
        }
    }

    #[test]
    fn pin_validation_is_ascii_only() {
        for pin in ["1234", "12345", "123456"] {
            assert!(validate_new_pin(pin).is_ok());
        }
        for pin in ["123", "1234567", "12a4", "", "１２３４"] {
            assert!(validate_new_pin(pin).is_err());
        }
    }

    #[test]
    fn generated_pins_keep_the_expected_length_and_digits() {
        for (current, expected) in [("1234", 4), ("12345", 5), ("123456", 6), ("1", 4)] {
            let pin = generate_pin(current);
            assert_eq!(pin.len(), expected);
            assert!(pin.bytes().all(|byte| byte.is_ascii_digit()));
        }
    }

    #[test]
    fn uuid_has_version_and_variant_bits() {
        let value = uuid_v4();
        assert_eq!(value.len(), 36);
        assert_eq!(&value[14..15], "4");
        assert!(matches!(&value[19..20], "8" | "9" | "a" | "b"));
    }
}
