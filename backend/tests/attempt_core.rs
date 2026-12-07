// Contract tests for the pure attempt domain core (Task D2/D3).
//
// The domain modules are imported from the public `examshield_backend` crate.
// All times are explicit Unix milliseconds; nothing here reads the clock, a
// database, or HTTP.
//
// Covered: effective status/deadline rounding, start/resume device ownership,
// expired-attempt handling, heartbeat expiry, extension revival, violation
// escalation/deduplication, lock/unlock-code rotation, and finish idempotency.
//
// Explicitly NOT covered because they are not implemented here: database
// transaction atomicity and retries, HTTP handlers/JSON envelopes, rate limits,
// UUID and unlock-code randomness, and UTC ISO timestamp serialization.

use examshield_backend::attempts::{lifecycle, model};
use examshield_backend::settings::SupervisionPolicy;

use lifecycle::{
    client_attempt, end_attempt, extend_attempt, force_end_attempt, heartbeat_attempt,
    record_violation, record_violation_with_policy, refresh_unlock_code, resume_attempt,
    start_attempt, teacher_attempt, teacher_unlock_attempt, unlock_attempt, AttemptEventKind,
    StartRequest, ViolationDecision, DEFAULT_END_REASON, FORCE_END_REASON, OTHER_DEVICE_REASON,
    RELOAD_REASON, TIME_UP_REASON, UNLOCK_CODE_REFRESH_REASON,
};
use model::{
    effective_status, is_locked, normalise_unlock_code, remaining_seconds, rotate_unlock_code,
    verify_unlock_code, Attempt, AttemptStatus, ClientStatus, ExamSnapshot,
    ATTEMPT_RESUME_GRACE_MS, VIOLATION_DEDUPE_MS,
};

const BASE: i64 = 1_760_000_000_000;
const CLIENT: &str = "device-12345";
const OTHER_CLIENT: &str = "device-67890";
const EXAM: &str = "exam-1";
const CODE: &str = "123456";

fn exam(id: &str, subject: &str, duration_minutes: i64) -> ExamSnapshot {
    ExamSnapshot {
        id: id.to_owned(),
        subject: subject.to_owned(),
        duration_minutes,
    }
}

fn sample(now: i64) -> Attempt {
    Attempt {
        id: "attempt-1".to_owned(),
        exam_id: EXAM.to_owned(),
        subject: "Matematika".to_owned(),
        student_name: "Siti Aminah".to_owned(),
        nisn: "0012345678".to_owned(),
        exam_room: "1".to_owned(),
        client_id: CLIENT.to_owned(),
        status: AttemptStatus::Active,
        started_at: now,
        deadline: now + 60 * 60 * 1_000,
        violations: 0,
        strikes: 0,
        unlock_count: 0,
        unlock_code: Some(CODE.to_owned()),
        resume_count: 0,
        extension_count: 0,
        extended_ms: 0,
        last_extended_at: None,
        last_extension_reason: None,
        resume_after_extension: false,
        last_resume_at: Some(now),
        last_violation_at: None,
        last_violation_reason: None,
        unlock_code_updated_at: None,
        last_unlock_at: None,
        ended_at: None,
        exit_reason: None,
        created_at: now,
        updated_at: now,
    }
}

fn start(existing: Option<&Attempt>, exam: &ExamSnapshot, now: i64) -> lifecycle::StartResult {
    start_attempt(
        existing,
        StartRequest {
            exam,
            student_name: "Siti Aminah",
            nisn: "0012345678",
            exam_room: "1",
            client_id: CLIENT,
            now,
            new_id: "attempt-new",
            unlock_code: CODE,
        },
    )
    .expect("start should succeed")
}

// ---------------------------------------------------------------- model ----

#[test]
fn effective_status_marks_active_attempts_at_or_past_deadline_expired() {
    let mut attempt = sample(BASE);
    assert_eq!(effective_status(&attempt, BASE), AttemptStatus::Active);
    assert_eq!(
        effective_status(&attempt, attempt.deadline - 1),
        AttemptStatus::Active
    );
    assert_eq!(
        effective_status(&attempt, attempt.deadline),
        AttemptStatus::Expired
    );
    assert_eq!(
        effective_status(&attempt, attempt.deadline + 1),
        AttemptStatus::Expired
    );

    // Finished stays finished even long after the deadline, expired stays expired.
    attempt.status = AttemptStatus::Finished;
    assert_eq!(
        effective_status(&attempt, attempt.deadline + 99_999),
        AttemptStatus::Finished
    );
    attempt.status = AttemptStatus::Expired;
    assert_eq!(
        effective_status(&attempt, attempt.deadline + 99_999),
        AttemptStatus::Expired
    );
}

#[test]
fn remaining_seconds_rounds_up_and_never_goes_negative() {
    let mut attempt = sample(BASE);
    attempt.deadline = BASE + 1_000;
    assert_eq!(remaining_seconds(&attempt, BASE), 1);
    assert_eq!(remaining_seconds(&attempt, BASE + 1), 1); // 999 ms -> ceil 1 s
    assert_eq!(remaining_seconds(&attempt, BASE + 1_000), 0);
    assert_eq!(remaining_seconds(&attempt, BASE + 99_000), 0);

    attempt.deadline = BASE + 5_400_001;
    assert_eq!(remaining_seconds(&attempt, BASE), 5_401);
}

#[test]
fn newest_open_attempt_ignores_finished_rows_and_keeps_first_on_ties() {
    let mut older = sample(BASE);
    older.id = "older".to_owned();
    older.created_at = BASE - 10;
    let mut newer = sample(BASE);
    newer.id = "newer".to_owned();
    newer.created_at = BASE;
    let mut finished = sample(BASE);
    finished.id = "finished".to_owned();
    finished.created_at = BASE + 10;
    finished.status = AttemptStatus::Finished;

    let rows = [older.clone(), finished, newer.clone()];
    assert_eq!(
        Attempt::newest_open(&rows).map(|item| item.id.as_str()),
        Some("newer")
    );

    let mut same_time = newer.clone();
    same_time.created_at = older.created_at;
    let tie = [older.clone(), same_time];
    assert_eq!(
        Attempt::newest_open(&tie).map(|item| item.id.as_str()),
        Some("older")
    );
    assert!(Attempt::newest_open(&[]).is_none());
}

#[test]
fn unlock_codes_strip_non_digits_and_verify_only_equal_six_digit_values() {
    assert_eq!(normalise_unlock_code(" 12-34 56 "), "123456");
    assert_eq!(normalise_unlock_code("12ab34cd56ef789"), "123456");
    assert_eq!(normalise_unlock_code("abc"), "");
    assert!(verify_unlock_code("12-34 56", "123456"));
    assert!(verify_unlock_code("123456", "12 34 56"));
    assert!(!verify_unlock_code("123457", "123456"));
    assert!(!verify_unlock_code("12345", "123456"));
    assert!(!verify_unlock_code("", ""));
    assert!(!verify_unlock_code("abcdef", "abc"));
}

#[test]
fn rotate_unlock_code_never_returns_the_previous_code() {
    let mut calls = 0;
    let next = rotate_unlock_code(CODE, || {
        calls += 1;
        if calls < 3 {
            CODE.to_owned()
        } else {
            "654321".to_owned()
        }
    });
    assert_eq!(next, "654321");
    assert_eq!(calls, 3);

    // A broken generator still cannot reuse the old code.
    let fallback = rotate_unlock_code("000999", || "000999".to_owned());
    assert_eq!(fallback, "001000");
}

#[test]
fn attempt_serializes_with_camel_case_and_lowercase_status() {
    let attempt = sample(BASE);
    let payload = serde_json::to_value(&attempt).expect("attempt should serialize");
    assert_eq!(payload["examId"], EXAM);
    assert_eq!(payload["studentName"], "Siti Aminah");
    assert_eq!(payload["status"], "active");
    assert_eq!(payload["clientId"], CLIENT);
    assert_eq!(payload["resumeAfterExtension"], false);
}

// ---------------------------------------------------------------- start ----

#[test]
fn start_creates_an_attempt_with_documented_defaults() {
    let exam = exam(EXAM, "Matematika", 90);
    let result = start(None, &exam, BASE);
    assert!(!result.resumed);
    assert!(result.prior.is_none());
    assert!(result.events.is_empty());

    let attempt = &result.attempt;
    assert_eq!(attempt.id, "attempt-new");
    assert_eq!(attempt.exam_id, EXAM);
    assert_eq!(attempt.subject, "Matematika");
    assert_eq!(attempt.status, AttemptStatus::Active);
    assert_eq!(attempt.started_at, BASE);
    assert_eq!(attempt.deadline, BASE + 90 * 60_000);
    assert_eq!(attempt.created_at, BASE);
    assert_eq!(attempt.updated_at, BASE);
    assert_eq!(attempt.last_resume_at, Some(BASE));
    assert_eq!(attempt.unlock_code.as_deref(), Some(CODE));
    assert_eq!(attempt.violations, 0);
    assert_eq!(attempt.strikes, 0);
    assert_eq!(attempt.unlock_count, 0);
    assert_eq!(attempt.resume_count, 0);
    assert_eq!(attempt.extension_count, 0);
    assert_eq!(attempt.extended_ms, 0);
    assert!(!attempt.resume_after_extension);
}

#[test]
fn start_clamps_non_positive_duration_to_one_minute() {
    let zero = start(None, &exam(EXAM, "Fisika", 0), BASE);
    assert_eq!(zero.attempt.deadline, BASE + 60_000);

    let negative = start(None, &exam(EXAM, "Fisika", -5), BASE);
    assert_eq!(negative.attempt.deadline, BASE + 60_000);
}

#[test]
fn start_with_finished_row_still_creates_a_new_attempt() {
    let mut finished = sample(BASE);
    finished.status = AttemptStatus::Finished;
    finished.ended_at = Some(BASE + 10);
    finished.exit_reason = Some(FORCE_END_REASON.to_owned());

    let result = start(Some(&finished), &exam(EXAM, "Matematika", 60), BASE + 20);
    assert!(!result.resumed);
    assert_eq!(result.attempt.id, "attempt-new");
    assert_ne!(result.attempt.id, finished.id);
}

#[test]
fn start_resumes_same_device_within_grace_without_a_strike() {
    let existing = sample(BASE);
    let now = BASE + 1_000;
    let result = start(Some(&existing), &exam(EXAM, "Matematika", 60), now);

    assert!(result.resumed);
    assert!(result.prior.is_none());
    assert!(result.events.is_empty());
    assert_eq!(result.attempt.id, existing.id);
    assert_eq!(result.attempt.resume_count, 1);
    assert_eq!(result.attempt.violations, 0);
    assert_eq!(result.attempt.strikes, 0);
    assert_eq!(result.attempt.last_resume_at, Some(now));
}

#[test]
fn start_after_grace_counts_a_reload_strike() {
    let existing = sample(BASE);
    let now = BASE + ATTEMPT_RESUME_GRACE_MS + 1;
    let result = start(Some(&existing), &exam(EXAM, "Matematika", 60), now);

    assert!(result.resumed);
    assert_eq!(result.attempt.violations, 1);
    assert_eq!(result.attempt.strikes, 1);
    assert_eq!(
        result.attempt.last_violation_reason.as_deref(),
        Some(RELOAD_REASON)
    );
    assert_eq!(result.events.len(), 1);
    assert_eq!(result.events[0].kind, AttemptEventKind::Reload);
    assert_eq!(result.events[0].total_violations, 1);
}

#[test]
fn start_on_another_device_adds_a_strike_but_is_rejected() {
    let existing = sample(BASE);
    let error = start_attempt(
        Some(&existing),
        StartRequest {
            exam: &exam(EXAM, "Matematika", 60),
            student_name: "Siti Aminah",
            nisn: "0012345678",
            exam_room: "1",
            client_id: OTHER_CLIENT,
            now: BASE + 10,
            new_id: "attempt-new",
            unlock_code: CODE,
        },
    )
    .expect_err("another device must be rejected");

    assert_eq!(error.status, 409);
    assert_eq!(error.code, "other-device");
    let persisted = error.persisted().expect("strike must be persisted");
    assert_eq!(persisted.violations, 1);
    assert_eq!(persisted.strikes, 1);
    assert_eq!(
        persisted.last_violation_reason.as_deref(),
        Some(OTHER_DEVICE_REASON)
    );
    assert_eq!(error.events.len(), 1);
    assert_eq!(error.events[0].kind, AttemptEventKind::Violation);
    assert_eq!(error.events[0].reason, OTHER_DEVICE_REASON);
}

#[test]
fn start_with_an_active_attempt_for_another_exam_is_rejected_unchanged() {
    let existing = sample(BASE);
    let error = start_attempt(
        Some(&existing),
        StartRequest {
            exam: &exam("exam-2", "Biologi", 60),
            student_name: "Siti Aminah",
            nisn: "0012345678",
            exam_room: "1",
            client_id: CLIENT,
            now: BASE + 10,
            new_id: "attempt-new",
            unlock_code: CODE,
        },
    )
    .expect_err("another exam must be rejected");

    assert_eq!(error.status, 409);
    assert_eq!(error.code, "other-exam");
    assert!(error.persisted().is_none());
    assert!(error.events.is_empty());
}

#[test]
fn start_after_expiry_marks_the_same_exam_expired_and_rejects() {
    let existing = sample(BASE);
    let now = existing.deadline;
    let error = start_attempt(
        Some(&existing),
        StartRequest {
            exam: &exam(EXAM, "Matematika", 60),
            student_name: "Siti Aminah",
            nisn: "0012345678",
            exam_room: "1",
            client_id: CLIENT,
            now,
            new_id: "attempt-new",
            unlock_code: CODE,
        },
    )
    .expect_err("re-unlocking the same expired exam must fail");

    assert_eq!(error.status, 409);
    assert_eq!(error.code, "expired");
    let persisted = error.persisted().expect("expiry must be persisted");
    assert_eq!(persisted.status, AttemptStatus::Expired);
    assert_eq!(persisted.ended_at, Some(now));
    assert_eq!(persisted.exit_reason.as_deref(), Some(TIME_UP_REASON));
    assert_eq!(error.events.len(), 1);
    assert_eq!(error.events[0].kind, AttemptEventKind::Expired);
}

#[test]
fn start_after_expiry_creates_the_other_exam_and_carries_the_expiry() {
    let existing = sample(BASE);
    let now = existing.deadline + 5_000;
    let result = start(Some(&existing), &exam("exam-2", "Biologi", 45), now);

    assert!(!result.resumed);
    assert_eq!(result.attempt.exam_id, "exam-2");
    assert_eq!(result.attempt.deadline, now + 45 * 60_000);
    let prior = result.prior.expect("old attempt expiry must be committed");
    assert_eq!(prior.id, existing.id);
    assert_eq!(prior.status, AttemptStatus::Expired);
    assert_eq!(prior.ended_at, Some(now));
    assert_eq!(result.events.len(), 1);
    assert_eq!(result.events[0].kind, AttemptEventKind::Expired);
}

#[test]
fn start_after_expiry_does_not_event_an_already_expired_row() {
    let mut existing = sample(BASE);
    existing.status = AttemptStatus::Expired;
    existing.ended_at = Some(BASE + 100);
    existing.exit_reason = Some(TIME_UP_REASON.to_owned());
    existing.updated_at = BASE + 100;

    let error = start_attempt(
        Some(&existing),
        StartRequest {
            exam: &exam(EXAM, "Matematika", 60),
            student_name: "Siti Aminah",
            nisn: "0012345678",
            exam_room: "1",
            client_id: CLIENT,
            now: existing.deadline + 1,
            new_id: "attempt-new",
            unlock_code: CODE,
        },
    )
    .expect_err("already-expired same exam must still fail");
    assert_eq!(error.code, "expired");
    assert!(error.persisted().is_none());
    assert!(error.events.is_empty());

    let created = start(
        Some(&existing),
        &exam("exam-2", "Biologi", 60),
        existing.deadline + 1,
    );
    assert!(
        created.prior.is_none(),
        "nothing new to persist for an expired row"
    );
}

// --------------------------------------------------------------- resume ----

#[test]
fn resume_rejects_missing_wrong_device_and_finished_attempts() {
    let missing = resume_attempt(None, CLIENT, BASE).expect_err("missing");
    assert_eq!((missing.status, missing.code), (404, "not-found"));

    let attempt = sample(BASE);
    let wrong = resume_attempt(Some(&attempt), OTHER_CLIENT, BASE).expect_err("wrong device");
    assert_eq!((wrong.status, wrong.code), (403, "wrong-device"));

    let mut finished = sample(BASE);
    finished.status = AttemptStatus::Finished;
    let ended = resume_attempt(Some(&finished), CLIENT, BASE).expect_err("finished");
    assert_eq!((ended.status, ended.code), (409, "finished"));
}

#[test]
fn resume_on_an_expired_snapshot_persists_expiry_before_failing() {
    let attempt = sample(BASE);
    let now = attempt.deadline;
    let error = resume_attempt(Some(&attempt), CLIENT, now).expect_err("expired");

    assert_eq!((error.status, error.code), (409, "expired"));
    assert_eq!(error.events.len(), 1);
    assert_eq!(error.events[0].kind, AttemptEventKind::Expired);
    let persisted = error.into_persisted().expect("expiry must be persisted");
    assert_eq!(persisted.status, AttemptStatus::Expired);
    assert_eq!(persisted.ended_at, Some(now));
    assert_eq!(persisted.exit_reason.as_deref(), Some(TIME_UP_REASON));
}

#[test]
fn resume_of_a_stored_expired_row_does_not_mutate_again() {
    let mut attempt = sample(BASE);
    attempt.status = AttemptStatus::Expired;
    attempt.ended_at = Some(BASE + 5);
    attempt.exit_reason = Some(TIME_UP_REASON.to_owned());

    let error = resume_attempt(Some(&attempt), CLIENT, BASE + 10).expect_err("expired");
    assert_eq!(error.code, "expired");
    assert!(error.persisted.is_none());
    assert!(error.events.is_empty());
}

#[test]
fn resume_after_extension_clears_the_flag_without_a_reload_strike() {
    let now = BASE + 10_000;
    let mut attempt = sample(BASE);
    attempt.resume_after_extension = true;
    attempt.last_resume_at = Some(BASE);

    let result = resume_attempt(Some(&attempt), CLIENT, now).expect("resume");
    assert!(!result.attempt.resume_after_extension);
    assert_eq!(result.attempt.violations, 0);
    assert_eq!(result.attempt.strikes, 0);
    assert!(result.events.is_empty());
    assert_eq!(result.attempt.resume_count, 1);
}

#[test]
fn resume_exactly_at_grace_boundary_is_not_a_reload() {
    let attempt = sample(BASE);
    let now = BASE + ATTEMPT_RESUME_GRACE_MS;
    let result = resume_attempt(Some(&attempt), CLIENT, now).expect("resume");
    assert_eq!(result.attempt.strikes, 0);
    assert!(result.events.is_empty());
}

// ------------------------------------------------------------ heartbeat ----

#[test]
fn heartbeat_expires_at_the_deadline_and_writes_one_event() {
    let attempt = sample(BASE);
    let now = attempt.deadline;
    let result = heartbeat_attempt(Some(&attempt), CLIENT, now).expect("heartbeat");

    assert_eq!(result.attempt.status, AttemptStatus::Expired);
    assert_eq!(result.attempt.ended_at, Some(now));
    assert_eq!(result.attempt.exit_reason.as_deref(), Some(TIME_UP_REASON));
    assert_eq!(result.events.len(), 1);
    assert_eq!(result.events[0].kind, AttemptEventKind::Expired);
    assert_eq!(result.events[0].kind.as_str(), "expired");

    let status = result.status(now);
    assert_eq!(status.status, AttemptStatus::Expired);
    assert_eq!(status.remaining_seconds, 0);
}

#[test]
fn heartbeat_before_deadline_and_after_finish_is_unchanged() {
    let attempt = sample(BASE);
    let before = heartbeat_attempt(Some(&attempt), CLIENT, BASE + 10).expect("heartbeat");
    assert_eq!(before.attempt, attempt);
    assert!(before.events.is_empty());

    let mut finished = sample(BASE);
    finished.status = AttemptStatus::Finished;
    finished.ended_at = Some(BASE + 10);
    let late = heartbeat_attempt(Some(&finished), CLIENT, finished.deadline + 1)
        .expect("finished heartbeat");
    assert_eq!(late.attempt, finished);
    assert!(late.events.is_empty());
    assert_eq!(
        late.status(finished.deadline + 1).status,
        AttemptStatus::Finished
    );
}

#[test]
fn heartbeat_enforces_device_ownership_and_existence() {
    let attempt = sample(BASE);
    let wrong = heartbeat_attempt(Some(&attempt), OTHER_CLIENT, BASE).expect_err("wrong device");
    assert_eq!(wrong.status, 403);
    let missing = heartbeat_attempt(None, CLIENT, BASE).expect_err("missing");
    assert_eq!(missing.status, 404);
}

// --------------------------------------------------------------- extend ----

#[test]
fn extension_uses_the_later_deadline_and_does_not_revive_flags() {
    let attempt = sample(BASE);
    let now = BASE + 60_000;
    let result =
        extend_attempt(Some(&attempt), 15, "  guru menambah waktu  ", now).expect("extension");

    assert_eq!(result.attempt.status, AttemptStatus::Active);
    assert_eq!(result.attempt.deadline, attempt.deadline + 15 * 60_000);
    assert_eq!(result.attempt.extension_count, 1);
    assert_eq!(result.attempt.extended_ms, 15 * 60_000);
    assert_eq!(result.attempt.last_extended_at, Some(now));
    assert_eq!(
        result.attempt.last_extension_reason.as_deref(),
        Some("guru menambah waktu")
    );
    assert!(!result.attempt.resume_after_extension);
    assert!(result.attempt.ended_at.is_none());
    assert_eq!(result.events.len(), 1);
    assert_eq!(result.events[0].kind, AttemptEventKind::Extend);
    assert_eq!(
        result.events[0].reason,
        "Tambah waktu 15 menit: guru menambah waktu"
    );
}

#[test]
fn extension_of_an_expired_attempt_revives_from_now() {
    let mut attempt = sample(BASE);
    attempt.status = AttemptStatus::Expired;
    attempt.ended_at = Some(BASE + 60_000);
    attempt.exit_reason = Some(TIME_UP_REASON.to_owned());
    let now = attempt.deadline + 10_000;

    let result =
        extend_attempt(Some(&attempt), 30, "siswa terlambat hadir", now).expect("extension");
    assert_eq!(result.attempt.status, AttemptStatus::Active);
    assert_eq!(result.attempt.deadline, now + 30 * 60_000);
    assert!(result.attempt.ended_at.is_none());
    assert!(result.attempt.exit_reason.is_none());
    assert!(result.attempt.resume_after_extension);
    assert_eq!(result.attempt.extension_count, 1);
    assert_eq!(result.attempt.extended_ms, 30 * 60_000);
}

#[test]
fn extension_validates_finished_rows_minutes_and_reason_length() {
    let attempt = sample(BASE);
    let finished = extend_attempt(Some(&attempt), 10, "cukup panjang", BASE).err();
    assert!(finished.is_none());

    let mut finished_attempt = attempt.clone();
    finished_attempt.status = AttemptStatus::Finished;
    let error =
        extend_attempt(Some(&finished_attempt), 10, "cukup panjang", BASE).expect_err("finished");
    assert_eq!((error.status, error.code), (409, "finished"));

    for invalid in [0_i64, -1, 121] {
        let error = extend_attempt(Some(&attempt), invalid, "cukup panjang", BASE)
            .expect_err("invalid minutes");
        assert_eq!((error.status, error.code), (400, "invalid-minutes"));
    }

    for short in ["", "    ", "abcd"] {
        let error = extend_attempt(Some(&attempt), 10, short, BASE).expect_err("short reason");
        assert_eq!((error.status, error.code), (400, "reason-required"));
    }

    let long_reason = "x".repeat(250);
    let result = extend_attempt(Some(&attempt), 1, &long_reason, BASE).expect("valid");
    assert_eq!(
        result
            .attempt
            .last_extension_reason
            .as_deref()
            .map(str::len),
        Some(200)
    );
}

#[test]
fn extension_rejects_missing_attempts() {
    let error = extend_attempt(None, 10, "cukup panjang", BASE).expect_err("missing");
    assert_eq!(error.status, 404);
}

// ------------------------------------------------------------ violation ----

#[test]
fn violations_increment_both_counters_and_lock_at_three_strikes() {
    let mut attempt = sample(BASE);
    assert!(!is_locked(&attempt));

    for expected in 1..=3 {
        let result = record_violation(
            Some(&attempt),
            CLIENT,
            "Pindah tab",
            BASE + expected as i64 * 4_000,
        )
        .expect("violation");
        assert_eq!(result.decision, ViolationDecision::Incremented);
        assert_eq!(result.violations, expected);
        assert_eq!(result.strikes, expected);
        assert_eq!(result.should_lock, expected >= 3);
        assert_eq!(result.events.len(), 1);
        assert_eq!(result.events[0].kind, AttemptEventKind::Violation);
        assert_eq!(result.events[0].total_violations, expected);
        attempt = result.attempt;
    }
    assert!(is_locked(&attempt));
}

#[test]
fn identical_violation_within_three_seconds_is_deduplicated() {
    let attempt = sample(BASE);
    let first = record_violation(Some(&attempt), CLIENT, "Pindah tab", BASE + 100)
        .expect("first violation");
    assert_eq!(first.violations, 1);

    let duplicate = record_violation(
        Some(&first.attempt),
        CLIENT,
        " Pindah tab ",
        BASE + 100 + VIOLATION_DEDUPE_MS - 1,
    )
    .expect("duplicate");
    assert_eq!(duplicate.decision, ViolationDecision::Deduped);
    assert_eq!(duplicate.violations, 1);
    assert_eq!(duplicate.strikes, 1);
    assert!(duplicate.events.is_empty());
    assert_eq!(duplicate.attempt, first.attempt);

    let different_reason = record_violation(
        Some(&first.attempt),
        CLIENT,
        "Membuka aplikasi lain",
        BASE + 100 + 1,
    )
    .expect("different reason");
    assert_eq!(different_reason.decision, ViolationDecision::Incremented);
    assert_eq!(different_reason.violations, 2);

    let after_window = record_violation(
        Some(&first.attempt),
        CLIENT,
        "Pindah tab",
        BASE + 100 + VIOLATION_DEDUPE_MS,
    )
    .expect("after dedupe window");
    assert_eq!(after_window.decision, ViolationDecision::Incremented);
    assert_eq!(after_window.violations, 2);
}

#[test]
fn violations_validate_reason_device_and_expiry() {
    let attempt = sample(BASE);
    let empty = record_violation(Some(&attempt), CLIENT, "   ", BASE).expect_err("empty");
    assert_eq!((empty.status, empty.code), (400, "invalid-reason"));

    let missing = record_violation(None, CLIENT, "Pindah tab", BASE).expect_err("missing");
    assert_eq!(missing.status, 404);

    let wrong = record_violation(Some(&attempt), OTHER_CLIENT, "Pindah tab", BASE)
        .expect_err("wrong device");
    assert_eq!(wrong.status, 403);

    let expired = record_violation(Some(&attempt), CLIENT, "Pindah tab", attempt.deadline)
        .expect_err("expired");
    assert_eq!((expired.status, expired.code), (409, "expired"));
    assert!(expired.persisted().is_none(), "pre-check does not mutate");

    let long_reason = "a".repeat(260);
    let result = record_violation(Some(&attempt), CLIENT, &long_reason, BASE).expect("valid");
    assert_eq!(
        result
            .attempt
            .last_violation_reason
            .as_deref()
            .map(str::len),
        Some(200)
    );
}

// --------------------------------------------------------------- unlock ----

#[test]
fn student_unlock_resets_strikes_rotates_code_and_audits() {
    let mut attempt = sample(BASE);
    attempt.strikes = 2;
    attempt.unlock_count = 1;
    let now = BASE + 1_000;

    let result =
        unlock_attempt(Some(&attempt), CLIENT, " 12-34 56 ", "654321", now).expect("unlock");
    assert_eq!(result.attempt.strikes, 0);
    assert_eq!(result.attempt.unlock_count, 2);
    assert_eq!(result.attempt.unlock_code.as_deref(), Some("654321"));
    assert_eq!(result.attempt.last_unlock_at, Some(now));
    assert_eq!(result.attempt.updated_at, now);
    assert_eq!(result.events.len(), 1);
    assert_eq!(result.events[0].kind, AttemptEventKind::Unlock);
}

#[test]
fn student_unlock_validates_missing_wrong_and_expired_codes() {
    let mut attempt = sample(BASE);
    let wrong_device = unlock_attempt(Some(&attempt), OTHER_CLIENT, CODE, "654321", BASE)
        .expect_err("wrong device");
    assert_eq!(wrong_device.status, 403);

    let missing_attempt = unlock_attempt(None, CLIENT, CODE, "654321", BASE).expect_err("missing");
    assert_eq!(missing_attempt.status, 404);

    let wrong_code =
        unlock_attempt(Some(&attempt), CLIENT, "000000", "654321", BASE).expect_err("wrong code");
    assert_eq!((wrong_code.status, wrong_code.code), (401, "wrong-code"));

    let expired = unlock_attempt(Some(&attempt), CLIENT, CODE, "654321", attempt.deadline)
        .expect_err("expired");
    assert_eq!((expired.status, expired.code), (409, "expired"));

    attempt.unlock_code = None;
    let missing_code =
        unlock_attempt(Some(&attempt), CLIENT, CODE, "654321", BASE).expect_err("code missing");
    assert_eq!(
        (missing_code.status, missing_code.code),
        (409, "code-missing")
    );

    attempt.unlock_code = Some("".to_owned());
    let empty_code =
        unlock_attempt(Some(&attempt), CLIENT, CODE, "654321", BASE).expect_err("empty code");
    assert_eq!(empty_code.code, "code-missing");
}

#[test]
fn teacher_unlock_does_not_need_a_code_and_refresh_keeps_strikes() {
    let mut attempt = sample(BASE);
    attempt.strikes = 3;
    attempt.unlock_count = 4;

    let unlocked =
        teacher_unlock_attempt(Some(&attempt), "654321", BASE + 1).expect("teacher unlock");
    assert_eq!(unlocked.attempt.strikes, 0);
    assert_eq!(unlocked.attempt.unlock_count, 5);
    assert_eq!(unlocked.attempt.unlock_code.as_deref(), Some("654321"));
    assert_eq!(unlocked.events[0].kind, AttemptEventKind::Unlock);

    let refreshed = refresh_unlock_code(Some(&attempt), "111222", BASE + 2).expect("refresh");
    assert_eq!(refreshed.attempt.strikes, 3);
    assert_eq!(refreshed.attempt.unlock_count, 4);
    assert_eq!(refreshed.attempt.unlock_code.as_deref(), Some("111222"));
    assert_eq!(refreshed.attempt.unlock_code_updated_at, Some(BASE + 2));
    assert_eq!(refreshed.events[0].kind, AttemptEventKind::UnlockCode);
    assert_eq!(refreshed.events[0].reason, UNLOCK_CODE_REFRESH_REASON);

    let mut expired = attempt.clone();
    expired.status = AttemptStatus::Expired;
    let denied = teacher_unlock_attempt(Some(&expired), "654321", BASE).expect_err("expired");
    assert_eq!((denied.status, denied.code), (409, "expired"));
    let refresh_denied = refresh_unlock_code(Some(&expired), "654321", BASE).expect_err("expired");
    assert_eq!(refresh_denied.status, 409);
}

// ------------------------------------------------------------------ end ----

#[test]
fn end_finishes_once_with_default_and_force_reasons() {
    let attempt = sample(BASE);
    let ended = end_attempt(Some(&attempt), Some(CLIENT), None, BASE + 1).expect("end");
    assert_eq!(ended.attempt.status, AttemptStatus::Finished);
    assert_eq!(ended.attempt.ended_at, Some(BASE + 1));
    assert_eq!(
        ended.attempt.exit_reason.as_deref(),
        Some(DEFAULT_END_REASON)
    );
    assert_eq!(ended.events.len(), 1);
    assert_eq!(ended.events[0].kind, AttemptEventKind::Exit);
    assert_eq!(ended.events[0].reason, DEFAULT_END_REASON);

    let retried = end_attempt(Some(&ended.attempt), Some(CLIENT), Some("again"), BASE + 2)
        .expect("idempotent");
    assert_eq!(retried.attempt, ended.attempt);
    assert!(retried.events.is_empty());

    let forced = force_end_attempt(Some(&attempt), BASE + 3).expect("force end");
    assert_eq!(
        forced.attempt.exit_reason.as_deref(),
        Some(FORCE_END_REASON)
    );
    assert_eq!(forced.events[0].reason, FORCE_END_REASON);
}

#[test]
fn end_checks_ownership_and_truncates_without_trimming() {
    let attempt = sample(BASE);
    let wrong = end_attempt(Some(&attempt), Some(OTHER_CLIENT), None, BASE).expect_err("device");
    assert_eq!(wrong.status, 403);

    let missing = end_attempt(None, None, None, BASE).expect_err("missing");
    assert_eq!(missing.status, 404);

    let long_reason = format!("  {}  ", "y".repeat(240));
    let ended = end_attempt(Some(&attempt), None, Some(&long_reason), BASE).expect("end");
    let reason = ended.attempt.exit_reason.expect("reason");
    assert_eq!(reason.chars().count(), 200);
    assert!(
        reason.starts_with("  "),
        "end does not trim, matching legacy code"
    );
}

// ----------------------------------------------------------- projections ----

#[test]
fn projections_expose_effective_status_remaining_time_and_lock_state() {
    let mut attempt = sample(BASE);
    attempt.status = AttemptStatus::Active;
    attempt.strikes = 3;
    attempt.violations = 7;
    attempt.unlock_count = 2;
    attempt.extension_count = 1;
    attempt.deadline = BASE + 5_000;

    let client = client_attempt(&attempt, BASE);
    assert_eq!(client.status, AttemptStatus::Active);
    assert_eq!(client.remaining_seconds, 5);
    assert_eq!(client.exam_id, EXAM);
    assert_eq!(client.violations, 7);

    let status = ClientStatus::from_attempt(&attempt, attempt.deadline);
    assert_eq!(status.status, AttemptStatus::Expired);
    assert_eq!(status.remaining_seconds, 0);

    let teacher = teacher_attempt(&attempt, BASE);
    assert!(teacher.locked);
    assert_eq!(teacher.unlock_code.as_deref(), Some(CODE));
    assert_eq!(teacher.resume_count, 0);
    assert_eq!(teacher.extended_ms, 0);
    assert_eq!(teacher.started_at, BASE);

    let payload = serde_json::to_value(&teacher).expect("teacher serializes");
    assert_eq!(payload["remainingSeconds"], 5);
    assert_eq!(payload["locked"], true);
}

#[test]
fn policy_threshold_and_dedupe_window_drive_violation_escalation() {
    let attempt = sample(BASE);
    let strict = SupervisionPolicy {
        strikes_before_lockdown: 1,
        violation_dedupe_ms: 10_000,
        ..SupervisionPolicy::default()
    };

    let first = record_violation_with_policy(
        Some(&attempt),
        CLIENT,
        "Berpindah aplikasi",
        BASE + 1_000,
        &strict,
    )
    .expect("first violation");
    assert_eq!(first.decision, ViolationDecision::Incremented);
    assert_eq!(first.strikes, 1);
    assert!(first.should_lock, "a one-strike policy locks immediately");

    // The custom window still deduplicates an identical reason.
    let duplicate = record_violation_with_policy(
        Some(&first.attempt),
        CLIENT,
        "Berpindah aplikasi",
        BASE + 5_000,
        &strict,
    )
    .expect("duplicate violation");
    assert_eq!(duplicate.decision, ViolationDecision::Deduped);
    assert_eq!(duplicate.strikes, 1);

    // Outside the window the same reason increments again.
    let later = record_violation_with_policy(
        Some(&first.attempt),
        CLIENT,
        "Berpindah aplikasi",
        BASE + 12_000,
        &strict,
    )
    .expect("later violation");
    assert_eq!(later.decision, ViolationDecision::Incremented);
    assert_eq!(later.strikes, 2);
}
