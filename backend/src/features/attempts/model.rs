//! Pure attempt domain model.
//!
//! This module owns the persisted attempt state and the read-only projections
//! that the HTTP layer returns. It contains no I/O, no clock access, and no
//! database transaction logic: callers pass an explicit `now` in Unix
//! milliseconds and persist the resulting [`Attempt`] themselves.
//!
//! Timestamps are stored here as Unix milliseconds. The persistence layer is
//! responsible for mapping `started_at`, `created_at`, `updated_at`, and the
//! optional event timestamps to UTC ISO-8601 strings, matching the documented
//! contract. `deadline` stays Unix milliseconds end to end.

use serde::{Deserialize, Serialize};

use crate::settings::SupervisionPolicy;

/// App switches or Back presses allowed before the exam screen locks.
pub const STRIKES_BEFORE_LOCKDOWN: u32 = 3;
/// Maximum accepted violation/extension reason length.
pub const MAX_VIOLATION_REASON_LENGTH: usize = 200;
/// Resume requests inside this window are not counted as reloads.
pub const ATTEMPT_RESUME_GRACE_MS: i64 = 1_500;
/// Identical violation reasons inside this window are deduplicated.
pub const VIOLATION_DEDUPE_MS: i64 = 3_000;
/// Unlock codes are always six digits.
pub const UNLOCK_CODE_LENGTH: usize = 6;
/// Maximum accepted exam room digits.
pub const MAX_EXAM_ROOM_LENGTH: usize = 10;

/// Normalizes an already validated numeric exam room.
///
/// Rooms are identifiers, not numbers with formatting: `"07"`, `"7"`, and the
/// assignment `"7"` all describe room 7. Teacher assignments are normalized
/// with the same rule, so every write and every comparison must use this
/// helper or a scoped teacher can fail to see an attempt.
///
/// An empty value means "no room". All-zero input normalizes to `"0"` so it
/// cannot become the unassigned marker.
pub fn normalize_exam_room(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let digits = trimmed.trim_start_matches('0');
    if digits.is_empty() {
        "0".to_owned()
    } else {
        digits.to_owned()
    }
}

/// Lifecycle status stored on an attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttemptStatus {
    Active,
    Expired,
    Finished,
}

impl AttemptStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Expired => "expired",
            Self::Finished => "finished",
        }
    }
}

impl std::fmt::Display for AttemptStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A persisted student exam attempt.
///
/// Field names mirror the JavaScript attempt object. `resume_after_extension`
/// exists only on extended attempts in the legacy store; defaults preserve the
/// same behavior.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
    pub id: String,
    pub exam_id: String,
    pub subject: String,
    pub student_name: String,
    pub nisn: String,
    #[serde(default)]
    pub exam_room: String,
    pub client_id: String,
    pub status: AttemptStatus,
    pub started_at: i64,
    pub deadline: i64,
    pub violations: u32,
    pub strikes: u32,
    pub unlock_count: u32,
    pub unlock_code: Option<String>,
    pub resume_count: u32,
    pub extension_count: u32,
    pub extended_ms: i64,
    pub last_extended_at: Option<i64>,
    pub last_extension_reason: Option<String>,
    #[serde(default)]
    pub resume_after_extension: bool,
    pub last_resume_at: Option<i64>,
    pub last_violation_at: Option<i64>,
    pub last_violation_reason: Option<String>,
    pub unlock_code_updated_at: Option<i64>,
    pub last_unlock_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub exit_reason: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Attempt {
    /// Returns the newest non-finished attempt, matching the legacy
    /// `findAttemptsByNisn` selection (descending `createdAt`, ties keep the
    /// first row in the supplied order).
    pub fn newest_open(attempts: &[Attempt]) -> Option<&Attempt> {
        let mut selected: Option<&Attempt> = None;
        for attempt in attempts
            .iter()
            .filter(|item| item.status != AttemptStatus::Finished)
        {
            match selected {
                Some(current) if attempt.created_at <= current.created_at => {}
                _ => selected = Some(attempt),
            }
        }
        selected
    }
}

/// Exam fields needed to start an attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExamSnapshot {
    pub id: String,
    pub subject: String,
    /// Planned duration in minutes. Values below one are treated as one.
    pub duration_minutes: i64,
}

/// Status that should be displayed for an attempt at `now`.
///
/// An active attempt whose deadline has been reached is effectively expired
/// even before the row is persisted as expired.
pub fn effective_status(attempt: &Attempt, now: i64) -> AttemptStatus {
    if attempt.status == AttemptStatus::Active && attempt.deadline <= now {
        AttemptStatus::Expired
    } else {
        attempt.status
    }
}

/// Whole seconds left, rounded up and never negative.
pub fn remaining_seconds(attempt: &Attempt, now: i64) -> i64 {
    let remaining = attempt.deadline.saturating_sub(now);
    if remaining <= 0 {
        0
    } else {
        // Ceiling division without floating point, mirroring Math.ceil.
        (remaining + 999) / 1_000
    }
}

/// Whether strike escalation has reached the lockdown threshold.
pub fn is_locked(attempt: &Attempt) -> bool {
    attempt.strikes >= STRIKES_BEFORE_LOCKDOWN
}

/// Whether strike escalation has reached the configured threshold.
pub fn is_locked_with(attempt: &Attempt, policy: &SupervisionPolicy) -> bool {
    attempt.strikes >= policy.strikes_before_lockdown
}

/// `String.prototype.trim` followed by `slice(0, max)` for the ASCII/Unicode
/// text accepted by this API. Character counting is Unicode scalar based; the
/// legacy JavaScript uses UTF-16 code units.
pub fn trim_truncate(value: &str, max: usize) -> String {
    value.trim().chars().take(max).collect()
}

/// Truncation without trimming, used by `endAttempt` where the legacy code
/// slices the raw reason.
pub fn truncate(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

/// Keeps only ASCII digits, capped at six, so a code copied with spaces or
/// dashes still verifies.
pub fn normalise_unlock_code(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_ascii_digit())
        .take(UNLOCK_CODE_LENGTH)
        .collect()
}

/// Verifies a submitted unlock code against the stored code.
///
/// Comparison is length-checked and then byte-diff accumulated, so equal-length
/// codes do not short-circuit on the first differing digit. This is not a
/// substitute for a constant-time crypto primitive, but it avoids the obvious
/// per-character early return.
pub fn verify_unlock_code(input: &str, expected: &str) -> bool {
    let actual = normalise_unlock_code(input);
    let wanted = normalise_unlock_code(expected);
    if actual.is_empty() || actual.len() != wanted.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (left, right) in actual.bytes().zip(wanted.bytes()) {
        difference |= left ^ right;
    }
    difference == 0
}

/// Produces a six-digit code that differs from `previous`.
///
/// The generator is injected so the pure core stays deterministic in tests.
/// If the generator keeps returning the previous code (or an invalid value),
/// a deterministic digit increment is used as a fallback so the old code can
/// never remain valid after an unlock or refresh.
pub fn rotate_unlock_code(previous: &str, mut generate: impl FnMut() -> String) -> String {
    let current = normalise_unlock_code(previous);
    for _ in 0..1_024 {
        let candidate = normalise_unlock_code(&generate());
        if candidate.len() == UNLOCK_CODE_LENGTH && candidate != current {
            return candidate;
        }
    }
    let value = current.parse::<u64>().unwrap_or(0);
    format!("{:06}", (value + 1) % 1_000_000)
}

/// Shape sent to the student browser. The attempt ID is the bearer token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientAttempt {
    pub id: String,
    pub exam_id: String,
    pub subject: String,
    pub student_name: String,
    pub nisn: String,
    #[serde(default)]
    pub exam_room: String,
    pub status: AttemptStatus,
    pub deadline: i64,
    pub remaining_seconds: i64,
    pub violations: u32,
    pub strikes: u32,
    pub unlock_count: u32,
    pub extension_count: u32,
    #[serde(default)]
    pub locked: bool,
    pub ended_at: Option<i64>,
    pub exit_reason: Option<String>,
}

impl ClientAttempt {
    pub fn from_attempt(attempt: &Attempt, now: i64) -> Self {
        Self {
            id: attempt.id.clone(),
            exam_id: attempt.exam_id.clone(),
            subject: attempt.subject.clone(),
            student_name: attempt.student_name.clone(),
            nisn: attempt.nisn.clone(),
            exam_room: attempt.exam_room.clone(),
            status: effective_status(attempt, now),
            deadline: attempt.deadline,
            remaining_seconds: remaining_seconds(attempt, now),
            violations: attempt.violations,
            strikes: attempt.strikes,
            unlock_count: attempt.unlock_count,
            extension_count: attempt.extension_count,
            locked: is_locked(attempt),
            ended_at: attempt.ended_at,
            exit_reason: attempt.exit_reason.clone(),
        }
    }
}

/// Minimal shape for the five-second heartbeat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientStatus {
    pub id: String,
    pub status: AttemptStatus,
    pub deadline: i64,
    pub remaining_seconds: i64,
    pub violations: u32,
    pub strikes: u32,
    pub unlock_count: u32,
    pub extension_count: u32,
    #[serde(default)]
    pub locked: bool,
    pub ended_at: Option<i64>,
    pub exit_reason: Option<String>,
}

impl ClientStatus {
    pub fn from_attempt(attempt: &Attempt, now: i64) -> Self {
        Self {
            id: attempt.id.clone(),
            status: effective_status(attempt, now),
            deadline: attempt.deadline,
            remaining_seconds: remaining_seconds(attempt, now),
            violations: attempt.violations,
            strikes: attempt.strikes,
            unlock_count: attempt.unlock_count,
            extension_count: attempt.extension_count,
            locked: is_locked(attempt),
            ended_at: attempt.ended_at,
            exit_reason: attempt.exit_reason.clone(),
        }
    }
}

/// Shape used by the teacher workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeacherAttempt {
    pub id: String,
    pub exam_id: String,
    pub subject: String,
    pub student_name: String,
    pub nisn: String,
    #[serde(default)]
    pub exam_room: String,
    pub status: AttemptStatus,
    pub deadline: i64,
    pub remaining_seconds: i64,
    pub violations: u32,
    pub strikes: u32,
    pub unlock_count: u32,
    pub extension_count: u32,
    pub ended_at: Option<i64>,
    pub exit_reason: Option<String>,
    pub started_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub resume_count: u32,
    pub extended_ms: i64,
    pub last_extended_at: Option<i64>,
    pub last_extension_reason: Option<String>,
    pub locked: bool,
    pub unlock_code: Option<String>,
    pub last_violation_at: Option<i64>,
    pub last_violation_reason: Option<String>,
}

impl TeacherAttempt {
    pub fn from_attempt(attempt: &Attempt, now: i64) -> Self {
        Self::from_attempt_with_policy(attempt, now, &SupervisionPolicy::default())
    }

    /// Teacher projection using the editable strike threshold.
    pub fn from_attempt_with_policy(
        attempt: &Attempt,
        now: i64,
        policy: &SupervisionPolicy,
    ) -> Self {
        Self {
            id: attempt.id.clone(),
            exam_id: attempt.exam_id.clone(),
            subject: attempt.subject.clone(),
            student_name: attempt.student_name.clone(),
            nisn: attempt.nisn.clone(),
            exam_room: attempt.exam_room.clone(),
            status: effective_status(attempt, now),
            deadline: attempt.deadline,
            remaining_seconds: remaining_seconds(attempt, now),
            violations: attempt.violations,
            strikes: attempt.strikes,
            unlock_count: attempt.unlock_count,
            extension_count: attempt.extension_count,
            ended_at: attempt.ended_at,
            exit_reason: attempt.exit_reason.clone(),
            started_at: attempt.started_at,
            created_at: attempt.created_at,
            updated_at: attempt.updated_at,
            resume_count: attempt.resume_count,
            extended_ms: attempt.extended_ms,
            last_extended_at: attempt.last_extended_at,
            last_extension_reason: attempt.last_extension_reason.clone(),
            locked: is_locked_with(attempt, policy),
            unlock_code: attempt.unlock_code.clone(),
            last_violation_at: attempt.last_violation_at,
            last_violation_reason: attempt.last_violation_reason.clone(),
        }
    }
}
