//! Pure attempt lifecycle transitions.
//!
//! Each operation takes the current [`Attempt`] snapshot plus an explicit
//! `now` (Unix milliseconds), and returns the next state to persist together
//! with audit events. Nothing here touches a database, reads the clock, writes
//! HTTP responses, or generates random identifiers. This keeps the rules that
//! decide whether a student may start, resume, be locked out, or finish
//! testable without a running service.
//!
//! # Persistence and atomicity are deliberately out of scope
//!
//! These functions implement the state machine only. The repository layer must
//! still:
//!
//! - read the attempt and execute the returned write in one transaction,
//! - ensure the row still matches the supplied snapshot (status, deadline,
//!   counters) before committing, and retry otherwise,
//! - write [`AttemptEvent`] rows in the same transaction as the attempt update
//!   so an audit entry and its counter change cannot diverge,
//! - re-check `now >= deadline` inside the violation transaction. The legacy
//!   store marks a racing active attempt `expired` with only `updated_at` and
//!   no `ended_at`/`exit_reason`; that race behavior is documented but not
//!   reachable from a single-threaded pure call.
//!
//! Errors that occur *after* a required mutation (for example, a second device
//! opening a live attempt must still add a strike, or an expired same-exam
//! restart must still mark the old row expired before returning 409) carry the
//! mutated attempt and its event in [`AttemptError::persisted`] and
//! [`AttemptError::events`]. Callers must commit those before responding.
//!
//! HTTP handlers, JSON shapes, and DB atomicity are intentionally not
//! implemented in this module.

use std::fmt;

use super::model::{
    effective_status, is_locked_with, normalise_unlock_code, trim_truncate, truncate,
    verify_unlock_code, Attempt, AttemptStatus, ClientAttempt, ClientStatus, ExamSnapshot,
    TeacherAttempt,
};
use crate::settings::SupervisionPolicy;

pub const TIME_UP_REASON: &str = "Waktu ujian habis";
pub const RELOAD_REASON: &str = "Memuat ulang halaman ujian";
pub const OTHER_DEVICE_REASON: &str = "Membuka ujian dari perangkat lain";
pub const OTHER_DEVICE_MESSAGE: &str =
    "Sesi ujian ini sedang aktif di perangkat lain. Minta guru mengakhiri sesi lama sebelum mencoba lagi.";
pub const OTHER_EXAM_MESSAGE: &str =
    "Siswa ini masih memiliki sesi ujian aktif pada mata pelajaran lain. Minta guru mengakhiri sesi lama terlebih dahulu.";
pub const SAME_EXAM_EXPIRED_MESSAGE: &str = "Waktu ujian untuk mata pelajaran ini sudah habis.";
pub const NOT_FOUND_MESSAGE: &str = "Sesi ujian tidak ditemukan.";
pub const WRONG_DEVICE_MESSAGE: &str = "Sesi ujian ini bukan milik perangkat Anda.";
pub const FINISHED_MESSAGE: &str = "Sesi ujian sudah berakhir.";
pub const TIME_UP_MESSAGE: &str = "Waktu ujian sudah habis.";
pub const EXTEND_FINISHED_MESSAGE: &str =
    "Sesi ujian sudah diakhiri dan tidak bisa ditambah waktu.";
pub const INVALID_MINUTES_MESSAGE: &str = "Tambahan waktu harus antara 1 dan 120 menit.";
pub const REASON_REQUIRED_MESSAGE: &str = "Alasan penambahan waktu wajib diisi minimal 5 karakter.";
pub const INVALID_VIOLATION_REASON_MESSAGE: &str = "Jenis pelanggaran tidak valid.";
pub const CODE_MISSING_MESSAGE: &str =
    "Kode kunci belum dibuat. Minta guru membuka kunci dari panel pengawasan.";
pub const WRONG_CODE_MESSAGE: &str = "Kode kunci salah. Minta kode terbaru kepada guru.";
pub const DEFAULT_END_REASON: &str = "Selesai";
pub const FORCE_END_REASON: &str = "Diakhiri oleh guru melalui panel";
pub const STUDENT_UNLOCK_REASON: &str = "Layar ujian dibuka dengan kode kunci guru";
pub const TEACHER_UNLOCK_REASON: &str = "Kunci layar dibuka oleh guru";
pub const UNLOCK_CODE_REFRESH_REASON: &str = "Kode kunci layar diperbarui oleh guru";
pub const MAX_EXTENSION_MINUTES: i64 = 120;
pub const MIN_EXTENSION_MINUTES: i64 = 1;
const MIN_EXTENSION_REASON_CHARS: usize = 5;

/// Audit event kinds written to the attempt log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AttemptEventKind {
    Expired,
    Violation,
    Reload,
    Extend,
    Unlock,
    UnlockCode,
    Exit,
}

impl AttemptEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Violation => "violation",
            Self::Reload => "reload",
            Self::Extend => "extend",
            Self::Unlock => "unlock",
            Self::UnlockCode => "unlock-code",
            Self::Exit => "exit",
        }
    }
}

/// One append-only audit entry. Snapshot fields preserve the student/subject as
/// they were at the moment of the transition, matching the legacy log record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptEvent {
    pub kind: AttemptEventKind,
    pub reason: String,
    pub total_violations: u32,
    pub at: i64,
    pub attempt_id: String,
    pub student_name: String,
    pub nisn: String,
    pub subject: String,
}

impl AttemptEvent {
    pub fn new(
        attempt: &Attempt,
        kind: AttemptEventKind,
        reason: impl Into<String>,
        at: i64,
    ) -> Self {
        Self {
            kind,
            reason: reason.into(),
            total_violations: attempt.violations,
            at,
            attempt_id: attempt.id.clone(),
            student_name: attempt.student_name.clone(),
            nisn: attempt.nisn.clone(),
            subject: attempt.subject.clone(),
        }
    }
}

/// A domain failure with the HTTP status/code the legacy API used.
///
/// `persisted` and `events` hold a mutation that must be committed even though
/// the request fails. They are empty for ordinary validation failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptError {
    pub status: u16,
    pub code: &'static str,
    pub message: &'static str,
    /// Mutated attempt to commit before returning the error, if any.
    ///
    /// Boxed so the `Err` side of every `Result` stays small
    /// (`clippy::result_large_err`); use [`Self::persisted`] or
    /// [`Self::into_persisted`] for access.
    pub persisted: Option<Box<Attempt>>,
    pub events: Vec<AttemptEvent>,
}

impl AttemptError {
    pub fn new(status: u16, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
            persisted: None,
            events: Vec::new(),
        }
    }

    /// Attaches a state change that must be committed before the error is
    /// returned to the client.
    pub fn with_persisted(mut self, attempt: Attempt, events: Vec<AttemptEvent>) -> Self {
        self.persisted = Some(Box::new(attempt));
        self.events = events;
        self
    }

    /// Borrows the mutation that must be committed, if any.
    pub fn persisted(&self) -> Option<&Attempt> {
        self.persisted.as_deref()
    }

    /// Takes ownership of the mutation that must be committed, if any.
    pub fn into_persisted(self) -> Option<Attempt> {
        self.persisted.map(|attempt| *attempt)
    }

    pub fn not_found() -> Self {
        Self::new(404, "not-found", NOT_FOUND_MESSAGE)
    }

    pub fn wrong_device() -> Self {
        Self::new(403, "wrong-device", WRONG_DEVICE_MESSAGE)
    }

    pub fn finished() -> Self {
        Self::new(409, "finished", FINISHED_MESSAGE)
    }
}

impl fmt::Display for AttemptError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for AttemptError {}

/// Result of starting or resuming through the exam PIN flow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartResult {
    pub attempt: Attempt,
    pub resumed: bool,
    /// Update to a different, already-expired attempt that must be committed
    /// alongside the newly created attempt (or before returning a 409).
    pub prior: Option<Attempt>,
    pub events: Vec<AttemptEvent>,
}

/// Inputs required to create a brand-new attempt.
#[derive(Clone, Debug)]
pub struct StartRequest<'a> {
    pub exam: &'a ExamSnapshot,
    pub student_name: &'a str,
    pub nisn: &'a str,
    pub exam_room: &'a str,
    /// Already trimmed and length-capped by the HTTP layer.
    pub client_id: &'a str,
    pub now: i64,
    /// Identifier supplied by the persistence layer (UUID in production).
    pub new_id: &'a str,
    /// First unlock code generated by the caller; six digits.
    pub unlock_code: &'a str,
}

/// Decides whether the student gets a new attempt, resumes an existing one, or
/// is rejected.
///
/// `existing` is the newest non-finished attempt for the NISN, or `None`. The
/// legacy store selects that candidate by descending `createdAt`; a finished
/// row is therefore never a candidate even if callers pass it.
pub fn start_attempt(
    existing: Option<&Attempt>,
    request: StartRequest<'_>,
) -> Result<StartResult, AttemptError> {
    start_attempt_with_policy(existing, request, &SupervisionPolicy::default())
}

/// Policy-aware [`start_attempt`].
pub fn start_attempt_with_policy(
    existing: Option<&Attempt>,
    request: StartRequest<'_>,
    policy: &SupervisionPolicy,
) -> Result<StartResult, AttemptError> {
    let mut events = Vec::new();
    let mut prior = None;
    let mut candidate = existing.filter(|attempt| attempt.status != AttemptStatus::Finished);

    if let Some(attempt) = candidate {
        if effective_status(attempt, request.now) == AttemptStatus::Expired {
            let mut expired_update = None;
            if attempt.status == AttemptStatus::Active {
                let expired = expire_now(attempt, request.now);
                events.push(AttemptEvent::new(
                    &expired,
                    AttemptEventKind::Expired,
                    TIME_UP_REASON,
                    request.now,
                ));
                prior = Some(expired.clone());
                expired_update = Some(expired);
            }

            if attempt.exam_id == request.exam.id {
                let error = AttemptError::new(409, "expired", SAME_EXAM_EXPIRED_MESSAGE);
                return Err(match expired_update {
                    Some(expired) => error.with_persisted(expired, events),
                    None => error,
                });
            }

            // A stale attempt for another exam must not block a fresh exam.
            candidate = None;
        }
    }

    if let Some(attempt) = candidate {
        if attempt.exam_id != request.exam.id {
            return Err(AttemptError::new(409, "other-exam", OTHER_EXAM_MESSAGE));
        }

        if attempt.client_id != request.client_id {
            let mut updated = attempt.clone();
            updated.violations = updated.violations.saturating_add(1);
            updated.strikes = updated.strikes.saturating_add(1);
            updated.last_violation_at = Some(request.now);
            updated.last_violation_reason = Some(OTHER_DEVICE_REASON.to_owned());
            updated.updated_at = request.now;
            let event = AttemptEvent::new(
                &updated,
                AttemptEventKind::Violation,
                OTHER_DEVICE_REASON,
                request.now,
            );
            return Err(AttemptError::new(409, "other-device", OTHER_DEVICE_MESSAGE)
                .with_persisted(updated, vec![event]));
        }

        let resumed =
            resume_attempt_with_policy(Some(attempt), request.client_id, request.now, policy)?;
        return Ok(StartResult {
            attempt: resumed.attempt,
            resumed: true,
            prior: None,
            events: resumed.events,
        });
    }

    let attempt = new_attempt(&request);

    Ok(StartResult {
        attempt,
        resumed: false,
        prior,
        events,
    })
}

/// Builds a fresh active attempt from a start request.
///
/// This is the `existing == None` branch of [`start_attempt_with_policy`]
/// without the policy parameter. The fast repository path uses it to insert a
/// brand-new attempt with one round trip and no settings read.
pub fn new_attempt(request: &StartRequest<'_>) -> Attempt {
    let duration = request.exam.duration_minutes.max(1);
    Attempt {
        id: request.new_id.to_owned(),
        exam_id: request.exam.id.clone(),
        subject: request.exam.subject.clone(),
        student_name: request.student_name.to_owned(),
        nisn: request.nisn.to_owned(),
        exam_room: request.exam_room.to_owned(),
        client_id: request.client_id.to_owned(),
        status: AttemptStatus::Active,
        started_at: request.now,
        deadline: request.now.saturating_add(duration.saturating_mul(60_000)),
        violations: 0,
        strikes: 0,
        unlock_count: 0,
        unlock_code: Some(normalise_unlock_code(request.unlock_code)),
        resume_count: 0,
        extension_count: 0,
        extended_ms: 0,
        last_extended_at: None,
        last_extension_reason: None,
        resume_after_extension: false,
        last_resume_at: Some(request.now),
        last_violation_at: None,
        last_violation_reason: None,
        unlock_code_updated_at: None,
        last_unlock_at: None,
        ended_at: None,
        exit_reason: None,
        created_at: request.now,
        updated_at: request.now,
    }
}

/// Result of a resume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeResult {
    pub attempt: Attempt,
    pub events: Vec<AttemptEvent>,
}

/// Resumes an attempt after a page reload.
///
/// The stored deadline stays authoritative. A reload more than
/// [`ATTEMPT_RESUME_GRACE_MS`] after the last resume/start increments both
/// counters unless it directly follows a teacher extension.
pub fn resume_attempt(
    current: Option<&Attempt>,
    client_id: &str,
    now: i64,
) -> Result<ResumeResult, AttemptError> {
    resume_attempt_with_policy(current, client_id, now, &SupervisionPolicy::default())
}

/// Policy-aware [`resume_attempt`].
pub fn resume_attempt_with_policy(
    current: Option<&Attempt>,
    client_id: &str,
    now: i64,
    policy: &SupervisionPolicy,
) -> Result<ResumeResult, AttemptError> {
    let attempt = current.ok_or_else(AttemptError::not_found)?;
    if attempt.client_id != client_id {
        return Err(AttemptError::wrong_device());
    }

    match effective_status(attempt, now) {
        AttemptStatus::Finished => return Err(AttemptError::finished()),
        AttemptStatus::Expired => {
            if attempt.status == AttemptStatus::Active {
                let expired = expire_now(attempt, now);
                let event =
                    AttemptEvent::new(&expired, AttemptEventKind::Expired, TIME_UP_REASON, now);
                return Err(AttemptError::new(409, "expired", TIME_UP_MESSAGE)
                    .with_persisted(expired, vec![event]));
            }
            return Err(AttemptError::new(409, "expired", TIME_UP_MESSAGE));
        }
        AttemptStatus::Active => {}
    }

    // A raw finished row can only reach here if the caller bypassed the
    // effective check above; mirror the legacy "no patch" path as finished.
    if attempt.status == AttemptStatus::Finished {
        return Err(AttemptError::finished());
    }

    let mut updated = attempt.clone();
    let last_resume = attempt.last_resume_at.unwrap_or(attempt.started_at);
    let after_extension = attempt.resume_after_extension;
    let counts_reload = !after_extension
        && attempt.status == AttemptStatus::Active
        && now.saturating_sub(last_resume) > i64::from(policy.attempt_resume_grace_ms);

    updated.resume_count = updated.resume_count.saturating_add(1);
    updated.last_resume_at = Some(now);
    updated.updated_at = now;

    let mut events = Vec::new();
    if after_extension {
        updated.resume_after_extension = false;
    }

    if counts_reload {
        updated.violations = updated.violations.saturating_add(1);
        updated.strikes = updated.strikes.saturating_add(1);
        updated.last_violation_at = Some(now);
        updated.last_violation_reason = Some(RELOAD_REASON.to_owned());
        events.push(AttemptEvent::new(
            &updated,
            AttemptEventKind::Reload,
            RELOAD_REASON,
            now,
        ));
    }

    Ok(ResumeResult {
        attempt: updated,
        events,
    })
}

/// Result of a heartbeat. The attempt is returned unchanged when no transition
/// was needed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeartbeatResult {
    pub attempt: Attempt,
    pub events: Vec<AttemptEvent>,
}

/// Lightweight status transition used by the open exam page.
///
/// An active attempt at or past its deadline is persisted as expired with
/// `ended_at` and [`TIME_UP_REASON`]. Finished attempts are returned unchanged.
pub fn heartbeat_attempt(
    current: Option<&Attempt>,
    client_id: &str,
    now: i64,
) -> Result<HeartbeatResult, AttemptError> {
    let attempt = current.ok_or_else(AttemptError::not_found)?;
    if attempt.client_id != client_id {
        return Err(AttemptError::wrong_device());
    }

    let mut events = Vec::new();
    let mut updated = attempt.clone();
    if attempt.status == AttemptStatus::Active && now >= attempt.deadline {
        updated = expire_now(attempt, now);
        events.push(AttemptEvent::new(
            &updated,
            AttemptEventKind::Expired,
            TIME_UP_REASON,
            now,
        ));
    }

    Ok(HeartbeatResult {
        attempt: updated,
        events,
    })
}

impl HeartbeatResult {
    /// Student-facing heartbeat projection at the same `now`.
    pub fn status(&self, now: i64) -> ClientStatus {
        ClientStatus::from_attempt(&self.attempt, now)
    }
}

/// Result of a teacher extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtendResult {
    pub attempt: Attempt,
    pub events: Vec<AttemptEvent>,
}

/// Adds time to a session. Expired attempts revive; the deadline base is
/// `max(now, current deadline)`, so no time is lost when extending early.
pub fn extend_attempt(
    current: Option<&Attempt>,
    minutes: i64,
    reason: &str,
    now: i64,
) -> Result<ExtendResult, AttemptError> {
    extend_attempt_with_policy(current, minutes, reason, now, &SupervisionPolicy::default())
}

/// Policy-aware [`extend_attempt`].
pub fn extend_attempt_with_policy(
    current: Option<&Attempt>,
    minutes: i64,
    reason: &str,
    now: i64,
    policy: &SupervisionPolicy,
) -> Result<ExtendResult, AttemptError> {
    let attempt = current.ok_or_else(AttemptError::not_found)?;
    if attempt.status == AttemptStatus::Finished {
        return Err(AttemptError::new(409, "finished", EXTEND_FINISHED_MESSAGE));
    }
    if !(MIN_EXTENSION_MINUTES..=MAX_EXTENSION_MINUTES).contains(&minutes) {
        return Err(AttemptError::new(
            400,
            "invalid-minutes",
            INVALID_MINUTES_MESSAGE,
        ));
    }

    let clean_reason = trim_truncate(reason, policy.max_violation_reason_length as usize);
    if clean_reason.chars().count() < MIN_EXTENSION_REASON_CHARS {
        return Err(AttemptError::new(
            400,
            "reason-required",
            REASON_REQUIRED_MESSAGE,
        ));
    }

    let add_ms = minutes.saturating_mul(60_000);
    let base = attempt.deadline.max(now);
    let was_expired = attempt.status == AttemptStatus::Expired;

    let mut updated = attempt.clone();
    updated.status = AttemptStatus::Active;
    updated.deadline = base.saturating_add(add_ms);
    updated.ended_at = None;
    updated.exit_reason = None;
    updated.extension_count = updated.extension_count.saturating_add(1);
    updated.extended_ms = updated.extended_ms.saturating_add(add_ms);
    updated.last_extended_at = Some(now);
    updated.last_extension_reason = Some(clean_reason.clone());
    updated.updated_at = now;
    if was_expired {
        updated.resume_after_extension = true;
    }

    let event = AttemptEvent::new(
        &updated,
        AttemptEventKind::Extend,
        format!("Tambah waktu {minutes} menit: {clean_reason}"),
        now,
    );

    Ok(ExtendResult {
        attempt: updated,
        events: vec![event],
    })
}

/// Whether a violation request changed counters or was deduplicated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViolationDecision {
    Deduped,
    Incremented,
}

/// Result of recording a proctoring violation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViolationResult {
    pub attempt: Attempt,
    pub violations: u32,
    pub strikes: u32,
    pub should_lock: bool,
    pub decision: ViolationDecision,
    pub events: Vec<AttemptEvent>,
}

/// Records a violation for an active attempt.
///
/// Identical reasons inside [`VIOLATION_DEDUPE_MS`] return the existing
/// counters without a new audit entry. `should_lock` becomes true at
/// [`STRIKES_BEFORE_LOCKDOWN`].
pub fn record_violation(
    current: Option<&Attempt>,
    client_id: &str,
    reason: &str,
    now: i64,
) -> Result<ViolationResult, AttemptError> {
    record_violation_with_policy(
        current,
        client_id,
        reason,
        now,
        &SupervisionPolicy::default(),
    )
}

/// Policy-aware [`record_violation`].
pub fn record_violation_with_policy(
    current: Option<&Attempt>,
    client_id: &str,
    reason: &str,
    now: i64,
    policy: &SupervisionPolicy,
) -> Result<ViolationResult, AttemptError> {
    let clean_reason = trim_truncate(reason, policy.max_violation_reason_length as usize);
    if clean_reason.is_empty() {
        return Err(AttemptError::new(
            400,
            "invalid-reason",
            INVALID_VIOLATION_REASON_MESSAGE,
        ));
    }

    let attempt = current.ok_or_else(AttemptError::not_found)?;
    if attempt.client_id != client_id {
        return Err(AttemptError::wrong_device());
    }
    if effective_status(attempt, now) != AttemptStatus::Active {
        return Err(AttemptError::new(409, "expired", FINISHED_MESSAGE));
    }

    let last_at = attempt.last_violation_at.unwrap_or(0);
    let deduped = attempt.last_violation_reason.as_deref() == Some(clean_reason.as_str())
        && now.saturating_sub(last_at) < i64::from(policy.violation_dedupe_ms);

    if deduped {
        return Ok(ViolationResult {
            attempt: attempt.clone(),
            violations: attempt.violations,
            strikes: attempt.strikes,
            should_lock: is_locked_with(attempt, policy),
            decision: ViolationDecision::Deduped,
            events: Vec::new(),
        });
    }

    let mut updated = attempt.clone();
    updated.violations = updated.violations.saturating_add(1);
    updated.strikes = updated.strikes.saturating_add(1);
    updated.last_violation_at = Some(now);
    updated.last_violation_reason = Some(clean_reason.clone());
    updated.updated_at = now;

    let event = AttemptEvent::new(&updated, AttemptEventKind::Violation, clean_reason, now);

    Ok(ViolationResult {
        violations: updated.violations,
        strikes: updated.strikes,
        should_lock: is_locked_with(&updated, policy),
        attempt: updated,
        decision: ViolationDecision::Incremented,
        events: vec![event],
    })
}

/// Result of a student or teacher unlock operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnlockResult {
    pub attempt: Attempt,
    pub events: Vec<AttemptEvent>,
}

/// Student unlock using the current six-digit code.
///
/// `new_code` is produced by [`super::model::rotate_unlock_code`] at the HTTP
/// boundary. On success strikes reset to zero, `unlock_count` increments, the
/// code rotates, and a student-unlock audit event is returned.
pub fn unlock_attempt(
    current: Option<&Attempt>,
    client_id: &str,
    code: &str,
    new_code: &str,
    now: i64,
) -> Result<UnlockResult, AttemptError> {
    let attempt = current.ok_or_else(AttemptError::not_found)?;
    if attempt.client_id != client_id {
        return Err(AttemptError::wrong_device());
    }
    if effective_status(attempt, now) != AttemptStatus::Active {
        return Err(AttemptError::new(409, "expired", FINISHED_MESSAGE));
    }
    let stored = match attempt.unlock_code.as_deref() {
        Some(value) if !normalise_unlock_code(value).is_empty() => value,
        _ => {
            return Err(AttemptError::new(409, "code-missing", CODE_MISSING_MESSAGE));
        }
    };
    if !verify_unlock_code(code, stored) {
        return Err(AttemptError::new(401, "wrong-code", WRONG_CODE_MESSAGE));
    }

    let mut updated = attempt.clone();
    updated.strikes = 0;
    updated.unlock_count = updated.unlock_count.saturating_add(1);
    updated.unlock_code = Some(normalise_unlock_code(new_code));
    updated.last_unlock_at = Some(now);
    updated.updated_at = now;

    let event = AttemptEvent::new(
        &updated,
        AttemptEventKind::Unlock,
        STUDENT_UNLOCK_REASON,
        now,
    );
    Ok(UnlockResult {
        attempt: updated,
        events: vec![event],
    })
}

/// Teacher-side release. No student code is required, but the code still
/// rotates so the overlay the student saw becomes useless.
pub fn teacher_unlock_attempt(
    current: Option<&Attempt>,
    new_code: &str,
    now: i64,
) -> Result<UnlockResult, AttemptError> {
    let attempt = current.ok_or_else(AttemptError::not_found)?;
    if effective_status(attempt, now) != AttemptStatus::Active {
        return Err(AttemptError::new(409, "expired", FINISHED_MESSAGE));
    }

    let mut updated = attempt.clone();
    updated.strikes = 0;
    updated.unlock_count = updated.unlock_count.saturating_add(1);
    updated.unlock_code = Some(normalise_unlock_code(new_code));
    updated.last_unlock_at = Some(now);
    updated.updated_at = now;

    let event = AttemptEvent::new(
        &updated,
        AttemptEventKind::Unlock,
        TEACHER_UNLOCK_REASON,
        now,
    );
    Ok(UnlockResult {
        attempt: updated,
        events: vec![event],
    })
}

/// Teacher-side code refresh without opening the lock or clearing strikes.
pub fn refresh_unlock_code(
    current: Option<&Attempt>,
    new_code: &str,
    now: i64,
) -> Result<UnlockResult, AttemptError> {
    let attempt = current.ok_or_else(AttemptError::not_found)?;
    if effective_status(attempt, now) != AttemptStatus::Active {
        return Err(AttemptError::new(409, "expired", FINISHED_MESSAGE));
    }

    let mut updated = attempt.clone();
    updated.unlock_code = Some(normalise_unlock_code(new_code));
    updated.unlock_code_updated_at = Some(now);
    updated.updated_at = now;

    let event = AttemptEvent::new(
        &updated,
        AttemptEventKind::UnlockCode,
        UNLOCK_CODE_REFRESH_REASON,
        now,
    );
    Ok(UnlockResult {
        attempt: updated,
        events: vec![event],
    })
}

/// Result of ending an attempt. Already-finished attempts return the current
/// row with no events, so retries never duplicate an exit audit entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndResult {
    pub attempt: Attempt,
    pub events: Vec<AttemptEvent>,
}

/// Ends an attempt. `client_id` is optional because teacher force-end does not
/// use a student device binding. The reason is sliced to 200 characters but not
/// trimmed, preserving the legacy `endAttempt` behavior; route handlers trim
/// before calling when appropriate.
pub fn end_attempt(
    current: Option<&Attempt>,
    client_id: Option<&str>,
    reason: Option<&str>,
    now: i64,
) -> Result<EndResult, AttemptError> {
    end_attempt_with_policy(
        current,
        client_id,
        reason,
        now,
        &SupervisionPolicy::default(),
    )
}

/// Policy-aware [`end_attempt`].
pub fn end_attempt_with_policy(
    current: Option<&Attempt>,
    client_id: Option<&str>,
    reason: Option<&str>,
    now: i64,
    policy: &SupervisionPolicy,
) -> Result<EndResult, AttemptError> {
    let attempt = current.ok_or_else(AttemptError::not_found)?;
    if let Some(client_id) = client_id {
        if attempt.client_id != client_id {
            return Err(AttemptError::wrong_device());
        }
    }
    if attempt.status == AttemptStatus::Finished {
        return Ok(EndResult {
            attempt: attempt.clone(),
            events: Vec::new(),
        });
    }

    let clean_reason = truncate(
        reason.unwrap_or(DEFAULT_END_REASON),
        policy.max_violation_reason_length as usize,
    );
    let mut updated = attempt.clone();
    updated.status = AttemptStatus::Finished;
    updated.ended_at = Some(now);
    updated.exit_reason = Some(clean_reason.clone());
    updated.updated_at = now;

    let event = AttemptEvent::new(&updated, AttemptEventKind::Exit, clean_reason, now);
    Ok(EndResult {
        attempt: updated,
        events: vec![event],
    })
}

/// Teacher force-end convenience wrapper.
pub fn force_end_attempt(current: Option<&Attempt>, now: i64) -> Result<EndResult, AttemptError> {
    end_attempt(current, None, Some(FORCE_END_REASON), now)
}

/// Convenience projection for callers that need the student-facing attempt.
pub fn client_attempt(attempt: &Attempt, now: i64) -> ClientAttempt {
    ClientAttempt::from_attempt(attempt, now)
}

/// Convenience projection for callers that need the teacher-facing attempt.
pub fn teacher_attempt(attempt: &Attempt, now: i64) -> TeacherAttempt {
    TeacherAttempt::from_attempt(attempt, now)
}

fn expire_now(attempt: &Attempt, now: i64) -> Attempt {
    let mut expired = attempt.clone();
    expired.status = AttemptStatus::Expired;
    expired.ended_at = Some(now);
    expired.exit_reason = Some(TIME_UP_REASON.to_owned());
    expired.updated_at = now;
    expired
}
