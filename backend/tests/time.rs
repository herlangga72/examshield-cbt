//! Isolated contract tests for the exam timing core.
//!
//! The module under test is included by path so this target compiles and runs
//! without wiring `exams` into `lib.rs`. Run with:
//!
//! ```sh
//! cargo test --manifest-path backend/Cargo.toml --test time
//! ```

#[path = "../src/features/exams/time.rs"]
mod time;

use time::*;

const UTC_2026_01_01T16_59: i64 = 1_767_286_740_000;
const UTC_2026_01_01T17_00: i64 = 1_767_286_800_000;
const UTC_2026_01_01T18_00: i64 = 1_767_287_160_000;

// ---------------------------------------------------------------------------
// Jakarta calendar day (todayISO)
// ---------------------------------------------------------------------------

#[test]
fn today_iso_uses_the_jakarta_calendar_day() {
    // 18:00 UTC on 1 January is 01:00 WIB on 2 January.
    assert_eq!(today_iso(UTC_2026_01_01T18_00), "2026-01-02");
    // 16:59 UTC is 23:59 WIB on 1 January.
    assert_eq!(today_iso(UTC_2026_01_01T16_59), "2026-01-01");
}

#[test]
fn today_iso_midnight_boundary_is_inclusive_at_17_utc() {
    assert_eq!(today_iso(UTC_2026_01_01T17_00 - 1), "2026-01-01");
    assert_eq!(today_iso(UTC_2026_01_01T17_00), "2026-01-02");
}

#[test]
fn today_iso_crosses_year_and_month_boundaries() {
    // 31 Dec 2026 17:00 UTC is 1 Jan 2027 00:00 WIB.
    assert_eq!(today_iso(1_798_736_400_000 - 1), "2026-12-31");
    assert_eq!(today_iso(1_798_736_400_000), "2027-01-01");
    // Unix epoch is already 07:00 WIB on 1 January 1970.
    assert_eq!(today_iso(0), "1970-01-01");
    // The previous UTC day still belongs to 1 January WIB before 17:00.
    assert_eq!(today_iso(-1), "1970-01-01");
    assert_eq!(today_iso(-7 * MILLIS_PER_HOUR), "1970-01-01");
    assert_eq!(today_iso(-7 * MILLIS_PER_HOUR - 1), "1969-12-31");
}

#[test]
fn today_iso_uses_fixed_utc_plus_7_for_historical_instants() {
    // Documented target contract: fixed UTC+7 for every instant. The legacy
    // Intl helper would apply the 1942 UTC+9 occupation offset here and report
    // 1942-03-24. This divergence is intentional and limited to pre-1970
    // historical instants.
    assert_eq!(today_iso(-876_560_400_000), "1942-03-23");
}

#[test]
fn jakarta_date_at_exposes_components() {
    let date = jakarta_date_at(UTC_2026_01_01T18_00);
    assert_eq!(
        date,
        PortalDate {
            year: 2026,
            month: 1,
            day: 2
        }
    );
    assert_eq!(date.to_string(), "2026-01-02");
}

// ---------------------------------------------------------------------------
// dateTimeInPortal
// ---------------------------------------------------------------------------

#[test]
fn date_time_in_portal_matches_legacy_epoch_values() {
    assert_eq!(
        date_time_in_portal("2026-01-02", "07:00"),
        Some(1_767_312_000_000)
    );
    assert_eq!(
        date_time_in_portal("2026-01-02", "16:30"),
        Some(1_767_346_200_000)
    );
    assert_eq!(
        date_time_in_portal("2026-01-02", "06:30"),
        Some(1_767_310_200_000)
    );
    assert_eq!(
        date_time_in_portal("2026-01-02", "00:00"),
        Some(1_767_286_800_000)
    );
    assert_eq!(
        date_time_in_portal("2026-11-16", "07:30"),
        Some(1_794_789_000_000)
    );
    assert_eq!(
        date_time_in_portal("2026-11-16", "09:30"),
        Some(1_794_796_200_000)
    );
}

#[test]
fn date_time_in_portal_converts_to_expected_utc_instants() {
    let ms = date_time_in_portal("2026-11-16", "07:30").unwrap();
    assert_eq!(format_utc_iso(ms), "2026-11-16T00:30:00.000Z");

    let ms = date_time_in_portal("2026-11-16", "00:00").unwrap();
    assert_eq!(format_utc_iso(ms), "2026-11-15T17:00:00.000Z");

    let ms = date_time_in_portal("2026-11-16", "23:59").unwrap();
    assert_eq!(format_utc_iso(ms), "2026-11-16T16:59:00.000Z");
}

#[test]
fn date_time_in_portal_accepts_a_single_digit_hour_like_legacy() {
    assert_eq!(
        date_time_in_portal("2026-01-02", "7:05"),
        date_time_in_portal("2026-01-02", "07:05")
    );
}

#[test]
fn date_time_in_portal_handles_leap_days() {
    // 2028 is a leap year; 2026 is not.
    assert!(date_time_in_portal("2028-02-29", "07:30").is_some());
    assert_eq!(
        date_time_in_portal("2028-02-29", "07:30"),
        Some(1_835_397_000_000)
    );
    assert!(date_time_in_portal("2026-02-29", "07:30").is_none());

    // Century rules: 2000 is a leap year, 1900 is not.
    assert!(date_time_in_portal("2000-02-29", "23:59").is_some());
    assert_eq!(
        date_time_in_portal("2000-02-29", "23:59"),
        Some(951_843_540_000)
    );
    assert!(date_time_in_portal("1900-02-29", "00:00").is_none());
}

#[test]
fn date_time_in_portal_rejects_impossible_calendar_dates() {
    assert!(date_time_in_portal("2026-02-31", "07:00").is_none());
    assert!(date_time_in_portal("2026-04-31", "07:00").is_none());
    assert!(date_time_in_portal("2026-13-01", "07:00").is_none());
    assert!(date_time_in_portal("2026-00-10", "07:00").is_none());
    assert!(date_time_in_portal("2026-01-00", "07:00").is_none());
    assert!(date_time_in_portal("2026-01-32", "07:00").is_none());
}

#[test]
fn date_time_in_portal_rejects_out_of_range_times() {
    assert!(date_time_in_portal("2026-01-02", "24:00").is_none());
    assert!(date_time_in_portal("2026-01-02", "25:99").is_none());
    assert!(date_time_in_portal("2026-01-02", "23:60").is_none());
    assert!(date_time_in_portal("2026-01-02", "23:59:00").is_none());
    assert!(date_time_in_portal("2026-01-02", "07").is_none());
    assert!(date_time_in_portal("2026-01-02", "074:00").is_none());
    assert!(date_time_in_portal("2026-01-02", "07:5").is_none());
}

#[test]
fn date_time_in_portal_rejects_malformed_input() {
    assert!(date_time_in_portal("2026-01-02", "jam").is_none());
    assert!(date_time_in_portal("bukan-tanggal", "07:00").is_none());
    assert!(date_time_in_portal("16-11-2026", "07:00").is_none());
    assert!(date_time_in_portal("2026-1-02", "07:00").is_none());
    assert!(date_time_in_portal("2026-01-02 ", "07:00").is_none());
    assert!(date_time_in_portal("2026-01-02", " 07:00").is_none());
    assert!(date_time_in_portal("", "").is_none());
}

#[test]
fn date_time_in_portal_preserves_legacy_year_range_quirk() {
    // Date.UTC maps years 0..99 to 1900..1999 and the legacy round-trip check
    // rejects them.
    assert!(date_time_in_portal("0000-01-01", "00:00").is_none());
    assert!(date_time_in_portal("0050-01-01", "00:00").is_none());
    assert!(date_time_in_portal("0099-12-31", "23:59").is_none());
    // Year 100 is representable by Date.UTC.
    assert_eq!(
        date_time_in_portal("0100-01-01", "00:00"),
        Some(-59_011_484_400_000)
    );
    assert_eq!(
        format_utc_iso(date_time_in_portal("0100-01-01", "00:00").unwrap()),
        "0099-12-31T17:00:00.000Z"
    );
}

// ---------------------------------------------------------------------------
// startOfPortalDayISO and ISO formatting
// ---------------------------------------------------------------------------

#[test]
fn start_of_portal_day_iso_returns_midnight_wib_as_utc() {
    assert_eq!(
        start_of_portal_day_iso(UTC_2026_01_01T18_00),
        "2026-01-01T17:00:00.000Z"
    );
    assert_eq!(
        start_of_portal_day_iso(UTC_2026_01_01T16_59),
        "2025-12-31T17:00:00.000Z"
    );
}

#[test]
fn start_of_portal_day_ms_handles_year_boundary() {
    assert_eq!(start_of_portal_day_ms(1_798_736_400_000), 1_798_736_400_000);
    assert_eq!(
        start_of_portal_day_iso(1_798_736_400_000),
        "2026-12-31T17:00:00.000Z"
    );
}

#[test]
fn format_utc_iso_handles_epoch_and_milliseconds() {
    assert_eq!(format_utc_iso(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(
        format_utc_iso(1_767_312_000_123),
        "2026-01-02T00:00:00.123Z"
    );
    assert_eq!(format_utc_iso(-1), "1969-12-31T23:59:59.999Z");
}

// ---------------------------------------------------------------------------
// Exam schedule validation (creation contract)
// ---------------------------------------------------------------------------

fn valid_schedule() -> Result<ExamSchedule, ExamScheduleError> {
    validate_exam_schedule("Matematika", "2026-11-16", "07:30", "09:30", 90.0)
}

#[test]
fn validates_and_trims_a_valid_schedule() {
    let schedule =
        validate_exam_schedule("  Matematika  ", " 2026-11-16 ", " 07:30 ", " 09:30 ", 90.0)
            .expect("valid schedule");
    assert_eq!(schedule.subject, "Matematika");
    assert_eq!(schedule.date, "2026-11-16");
    assert_eq!(schedule.start_time, "07:30");
    assert_eq!(schedule.end_time, "09:30");
    assert_eq!(schedule.duration_minutes, 90);
    assert_eq!(schedule.start_ms(), Some(1_794_789_000_000));
    assert_eq!(schedule.end_ms(), Some(1_794_796_200_000));
}

#[test]
fn validation_errors_have_exact_legacy_messages() {
    assert_eq!(PORTAL_TIME_ZONE, "Asia/Jakarta");
    assert_eq!(ExamScheduleError::Subject.field(), "subject");
    assert_eq!(ExamScheduleError::Date.field(), "date");
    assert_eq!(ExamScheduleError::Time.field(), "startTime,endTime");
    assert_eq!(ExamScheduleError::Duration.field(), "duration");
    assert_eq!(
        ExamScheduleError::Subject.message(),
        "Mata pelajaran wajib diisi (maksimal 120 karakter)."
    );
    assert_eq!(ExamScheduleError::Date.message(), "Tanggal tidak valid.");
    assert_eq!(
        ExamScheduleError::Time.message(),
        "Jam mulai dan jam selesai tidak valid."
    );
    assert_eq!(
        ExamScheduleError::Duration.message(),
        "Durasi harus antara 1 dan 600 menit."
    );
    assert_eq!(
        ExamScheduleError::Subject.to_string(),
        ExamScheduleError::Subject.message()
    );
}

#[test]
fn subject_is_required_and_limited_to_120_utf16_units() {
    assert_eq!(
        validate_exam_schedule("   ", "2026-11-16", "07:30", "09:30", 90.0),
        Err(ExamScheduleError::Subject)
    );
    let max = "a".repeat(120);
    assert!(validate_exam_schedule(&max, "2026-11-16", "07:30", "09:30", 90.0).is_ok());

    let too_long = "a".repeat(121);
    assert_eq!(
        validate_exam_schedule(&too_long, "2026-11-16", "07:30", "09:30", 90.0),
        Err(ExamScheduleError::Subject)
    );

    // JavaScript `.length` counts an astral character as two UTF-16 units, so
    // 61 emoji exceed 120 units while 60 fit exactly.
    let emoji = "\u{1F600}".repeat(60);
    assert!(validate_exam_schedule(&emoji, "2026-11-16", "07:30", "09:30", 90.0).is_ok());
    let emoji = "\u{1F600}".repeat(61);
    assert_eq!(
        validate_exam_schedule(&emoji, "2026-11-16", "07:30", "09:30", 90.0),
        Err(ExamScheduleError::Subject)
    );
}

#[test]
fn date_must_be_exactly_yyyy_mm_dd() {
    for value in [
        "16-11-2026",
        "2026-1-16",
        "2026-11-6",
        "2026/11/16",
        "2026-11-16T00:00",
        " 2026-11-16x",
    ] {
        assert_eq!(
            validate_exam_schedule("Matematika", value, "07:30", "09:30", 90.0),
            Err(ExamScheduleError::Date),
            "date {value:?} must fail"
        );
    }
}

#[test]
fn time_must_be_exactly_hh_mm() {
    for (start, end) in [
        ("7:30", "09:30"),
        ("07:3", "09:30"),
        ("07:30", "9:30"),
        ("07:30:00", "09:30"),
        ("0730", "0930"),
        ("07.30", "09.30"),
    ] {
        assert_eq!(
            validate_exam_schedule("Matematika", "2026-11-16", start, end, 90.0),
            Err(ExamScheduleError::Time),
            "time {start:?}-{end:?} must fail"
        );
    }
}

#[test]
fn duration_must_be_an_integer_from_1_to_600() {
    for duration in [0.0, -1.0, 1.5, 600.5, 601.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            validate_exam_schedule("Matematika", "2026-11-16", "07:30", "09:30", duration),
            Err(ExamScheduleError::Duration),
            "duration {duration:?} must fail"
        );
    }
    for duration in [1.0, 90.0, 600.0] {
        assert!(
            validate_exam_schedule("Matematika", "2026-11-16", "07:30", "09:30", duration).is_ok()
        );
    }
}

#[test]
fn validation_order_matches_legacy_handler() {
    // Subject wins over every other invalid field.
    assert_eq!(
        validate_exam_schedule("", "bad", "bad", "bad", 0.0),
        Err(ExamScheduleError::Subject)
    );
    // Date wins over time and duration.
    assert_eq!(
        validate_exam_schedule("Matematika", "bad", "bad", "bad", 0.0),
        Err(ExamScheduleError::Date)
    );
    // Time wins over duration.
    assert_eq!(
        validate_exam_schedule("Matematika", "2026-11-16", "bad", "bad", 0.0),
        Err(ExamScheduleError::Time)
    );
}

#[test]
fn creation_preserves_legacy_semantic_quirks() {
    // The legacy regex accepts impossible calendar dates and out-of-range
    // clock values at creation time. They are stored, but cannot be converted
    // to an instant.
    let schedule = validate_exam_schedule("Matematika", "2026-02-31", "25:99", "26:00", 90.0)
        .expect("textually valid according to legacy");
    assert_eq!(schedule.start_ms(), None);
    assert_eq!(schedule.end_ms(), None);
    assert_eq!(schedule.bounds(), None);
    assert_eq!(schedule.state_at(UTC_2026_01_01T18_00), ExamState::Finished);

    // A leap day is accepted at creation even in a non-leap year.
    let schedule = validate_exam_schedule("Matematika", "2026-02-29", "07:30", "09:30", 90.0)
        .expect("regex-only date validation");
    assert_eq!(schedule.start_ms(), None);
    assert_eq!(schedule.state_at(UTC_2026_01_01T18_00), ExamState::Finished);
}

// ---------------------------------------------------------------------------
// Schedule lifecycle (dashboard examState)
// ---------------------------------------------------------------------------

#[test]
fn schedule_state_boundaries_match_legacy_dashboard() {
    let schedule = valid_schedule().unwrap();
    let (start, end) = schedule.bounds().unwrap();

    assert_eq!(schedule.state_at(start - 1), ExamState::Upcoming);
    assert_eq!(schedule.state_at(start), ExamState::Running);
    assert_eq!(schedule.state_at(end), ExamState::Running);
    assert_eq!(schedule.state_at(end + 1), ExamState::Finished);
    assert_eq!(ExamState::Running.as_str(), "running");
    assert_eq!(ExamState::Upcoming.to_string(), "upcoming");
}

#[test]
fn schedule_across_jakarta_midnight_is_representable() {
    // 23:00-23:59 WIB maps to 16:00-16:59 UTC on the same calendar day.
    let schedule = validate_exam_schedule("Malam", "2026-12-31", "23:00", "23:59", 59.0).unwrap();
    let (start, end) = schedule.bounds().unwrap();
    assert_eq!(format_utc_iso(start), "2026-12-31T16:00:00.000Z");
    assert_eq!(format_utc_iso(end), "2026-12-31T16:59:00.000Z");
    assert_eq!(schedule.state_at(start), ExamState::Running);
}

#[test]
fn schedule_on_leap_day_is_representable() {
    let schedule = validate_exam_schedule("Kabisat", "2028-02-29", "07:30", "09:30", 90.0).unwrap();
    let (start, end) = schedule.bounds().unwrap();
    assert_eq!(format_utc_iso(start), "2028-02-29T00:30:00.000Z");
    assert_eq!(format_utc_iso(end), "2028-02-29T02:30:00.000Z");
    assert_eq!(schedule.state_at(start), ExamState::Running);
}

// ---------------------------------------------------------------------------
// Deadlines
// ---------------------------------------------------------------------------

#[test]
fn deadline_from_start_uses_unix_milliseconds() {
    let start = date_time_in_portal("2026-11-16", "07:30").unwrap();
    assert_eq!(
        deadline_from_start(start, 90),
        Some(start + 90 * MILLIS_PER_MINUTE)
    );
    assert_eq!(
        deadline_from_start(start, 1),
        Some(start + MILLIS_PER_MINUTE)
    );
    assert_eq!(
        deadline_from_start(start, 600),
        Some(start + 600 * MILLIS_PER_MINUTE)
    );

    assert_eq!(deadline_from_start(start, 0), None);
    assert_eq!(deadline_from_start(start, 601), None);
    assert_eq!(deadline_from_start(i64::MAX, 1), None);
}

#[test]
fn deadline_expires_exactly_at_the_deadline_instant() {
    let deadline = 1_794_789_000_000;
    assert!(!is_deadline_expired(deadline, deadline - 1));
    assert!(is_deadline_expired(deadline, deadline));
    assert!(is_deadline_expired(deadline, deadline + 1));
}

#[test]
fn remaining_seconds_rounds_up_and_clamps_to_zero() {
    let deadline = 1_794_789_000_000;
    assert_eq!(remaining_seconds(deadline, deadline), 0);
    assert_eq!(remaining_seconds(deadline, deadline + 1), 0);
    assert_eq!(remaining_seconds(deadline, deadline - 1), 1);
    assert_eq!(remaining_seconds(deadline, deadline - 1_000), 1);
    assert_eq!(remaining_seconds(deadline, deadline - 1_001), 2);
    assert_eq!(remaining_seconds(deadline, deadline - 5_400_000), 5_400);
    // (i64::MAX - i64::MIN) rounded up to whole seconds.
    assert_eq!(
        remaining_seconds(i64::MAX, i64::MIN),
        18_446_744_073_709_552
    );
}

#[test]
fn extension_base_uses_max_of_now_and_deadline() {
    let deadline = 1_794_789_000_000;
    assert_eq!(extension_base_ms(deadline, deadline - 1), deadline);
    assert_eq!(extension_base_ms(deadline, deadline), deadline);
    assert_eq!(extension_base_ms(deadline, deadline + 1), deadline + 1);
}
