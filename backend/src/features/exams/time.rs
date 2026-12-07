//! Exam timing and schedule validation core.
//!
//! This module is intentionally dependency-free and clock-agnostic. Every
//! function takes Unix epoch milliseconds so callers can inject a clock in
//! tests and at API boundaries, and so results never depend on the host
//! timezone.
//!
//! # Legacy contract preserved
//!
//! The behavior mirrors `src/lib/portal-time.js` and the exam creation handler
//! in `src/routes/api/exams/+server.js`:
//!
//! * School days use `Asia/Jakarta` as a fixed UTC+7 offset. Jakarta has no DST.
//! * `dateTimeInPortal` accepts a one- or two-digit hour and a two-digit minute.
//! * Exam creation validates only the textual shape `YYYY-MM-DD` and `HH:MM`.
//!   It does not reject impossible calendar dates or out-of-range clock values.
//!   `2026-02-31` and `25:99` therefore pass creation, exactly as in legacy.
//! * A schedule that cannot be converted to epoch milliseconds (including
//!   `2026-02-31`, `25:99` and years `0000`-`0099`) is reported as `Finished`
//!   by [`ExamSchedule::state_at`], matching the legacy dashboard fallback.
//! * Subject length counts UTF-16 code units, matching JavaScript `.length`.
//!
//! No local-time APIs are used, so results are independent of the process
//! `TZ` setting.
//!
//! # Intentional divergence
//!
//! The legacy `todayISO()` delegates to `Intl.DateTimeFormat('Asia/Jakarta')`,
//! which applies historical IANA timezone transitions (for example the
//! UTC+9 occupation offset in 1942-1945). This module follows the documented
//! target contract instead: a fixed UTC+7 offset for every instant. Results
//! agree with the legacy helper for all instants from 1970 onward; only
//! historical instants before Jakarta's last offset transition differ. Exam
//! and attempt timestamps are current data, so this does not affect the school
//! day contract.

use std::fmt;

/// IANA identifier used by the legacy application. The implementation uses a
/// fixed UTC+7 offset because Jakarta does not observe daylight saving time.
pub const PORTAL_TIME_ZONE: &str = "Asia/Jakarta";

/// Jakarta's fixed offset from UTC.
pub const PORTAL_OFFSET_HOURS: i64 = 7;

pub const MILLIS_PER_SECOND: i64 = 1_000;
pub const MILLIS_PER_MINUTE: i64 = 60 * MILLIS_PER_SECOND;
pub const MILLIS_PER_HOUR: i64 = 60 * MILLIS_PER_MINUTE;
pub const MILLIS_PER_DAY: i64 = 24 * MILLIS_PER_HOUR;

pub const MIN_EXAM_DURATION_MINUTES: u32 = 1;
pub const MAX_EXAM_DURATION_MINUTES: u32 = 600;

/// Maximum subject length in UTF-16 code units (JavaScript string length).
pub const MAX_SUBJECT_UTF16_LEN: usize = 120;

/// A calendar date in the Jakarta (WIB) timezone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortalDate {
    pub year: i64,
    pub month: u32,
    pub day: u32,
}

impl PortalDate {
    /// Construct a calendar date, rejecting impossible month/day combinations.
    ///
    /// This validates the calendar only. [`date_time_in_portal`] additionally
    /// applies the legacy year range restriction inherited from
    /// `Date.UTC`-based `Date` round-tripping.
    pub fn new(year: i64, month: u32, day: u32) -> Option<Self> {
        if !(1..=12).contains(&month) {
            return None;
        }
        let max_day = days_in_month(year, month);
        if day == 0 || day > max_day {
            return None;
        }
        Some(Self { year, month, day })
    }
}

impl fmt::Display for PortalDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", format_date(self.year, self.month, self.day))
    }
}

/// The lifecycle state used by the teacher dashboard for a schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExamState {
    Upcoming,
    Running,
    Finished,
}

impl ExamState {
    /// String value used by the legacy dashboard payload.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Upcoming => "upcoming",
            Self::Running => "running",
            Self::Finished => "finished",
        }
    }
}

impl fmt::Display for ExamState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Validation failure for a new exam schedule.
///
/// The variants and their messages preserve the legacy creation handler's
/// validation order: subject, date, time, duration. PIN and form URL checks are
/// not timing concerns and are intentionally left to the exam handlers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExamScheduleError {
    Subject,
    Date,
    Time,
    Duration,
}

impl ExamScheduleError {
    /// Request field or fields responsible for the failure.
    pub const fn field(self) -> &'static str {
        match self {
            Self::Subject => "subject",
            Self::Date => "date",
            Self::Time => "startTime,endTime",
            Self::Duration => "duration",
        }
    }

    /// Exact legacy Indonesian message.
    pub const fn message(self) -> &'static str {
        match self {
            Self::Subject => "Mata pelajaran wajib diisi (maksimal 120 karakter).",
            Self::Date => "Tanggal tidak valid.",
            Self::Time => "Jam mulai dan jam selesai tidak valid.",
            Self::Duration => "Durasi harus antara 1 dan 600 menit.",
        }
    }
}

impl fmt::Display for ExamScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ExamScheduleError {}

/// A validated exam schedule.
///
/// Text fields are trimmed, matching the legacy handler. The values retain the
/// exact legacy validation semantics: they are textually valid but not
/// necessarily convertible to a real instant. Use [`Self::start_ms`],
/// [`Self::end_ms`] or [`Self::bounds`] when a real instant is required.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExamSchedule {
    pub subject: String,
    pub date: String,
    pub start_time: String,
    pub end_time: String,
    pub duration_minutes: u16,
}

impl ExamSchedule {
    /// Start instant as Unix milliseconds, or `None` for an impossible legacy
    /// schedule such as `25:99` or `2026-02-31`.
    pub fn start_ms(&self) -> Option<i64> {
        date_time_in_portal(&self.date, &self.start_time)
    }

    /// End instant as Unix milliseconds, or `None` when the schedule is not a
    /// representable instant.
    pub fn end_ms(&self) -> Option<i64> {
        date_time_in_portal(&self.date, &self.end_time)
    }

    /// Start and end instants, or `None` when either is not representable.
    pub fn bounds(&self) -> Option<(i64, i64)> {
        Some((self.start_ms()?, self.end_ms()?))
    }

    /// Dashboard lifecycle state at `now_ms`.
    ///
    /// Missing/invalid instants report `Finished`, matching the legacy
    /// dashboard's `examState` fallback. The boundaries are inclusive:
    /// `now == start` is `Running` and `now == end` is still `Running`.
    pub fn state_at(&self, now_ms: i64) -> ExamState {
        let Some((start, end)) = self.bounds() else {
            return ExamState::Finished;
        };
        if now_ms < start {
            ExamState::Upcoming
        } else if now_ms <= end {
            ExamState::Running
        } else {
            ExamState::Finished
        }
    }
}

/// Validate a new exam schedule with the legacy creation rules and order.
///
/// `duration` is an `f64` because the legacy handler parses `Number(value)`.
/// Only finite integral values in the inclusive range 1..=600 pass.
pub fn validate_exam_schedule(
    subject: &str,
    date: &str,
    start_time: &str,
    end_time: &str,
    duration: f64,
) -> Result<ExamSchedule, ExamScheduleError> {
    let subject = subject.trim();
    let date = date.trim();
    let start_time = start_time.trim();
    let end_time = end_time.trim();

    if subject.is_empty() || subject.encode_utf16().count() > MAX_SUBJECT_UTF16_LEN {
        return Err(ExamScheduleError::Subject);
    }
    if !is_exam_date(date) {
        return Err(ExamScheduleError::Date);
    }
    if !is_exam_time(start_time) || !is_exam_time(end_time) {
        return Err(ExamScheduleError::Time);
    }
    if !duration.is_finite()
        || duration.fract() != 0.0
        || duration < MIN_EXAM_DURATION_MINUTES as f64
        || duration > MAX_EXAM_DURATION_MINUTES as f64
    {
        return Err(ExamScheduleError::Duration);
    }

    Ok(ExamSchedule {
        subject: subject.to_owned(),
        date: date.to_owned(),
        start_time: start_time.to_owned(),
        end_time: end_time.to_owned(),
        duration_minutes: duration as u16,
    })
}

/// Current Jakarta calendar date for an instant.
pub fn jakarta_date_at(now_ms: i64) -> PortalDate {
    let shifted = now_ms.saturating_add(PORTAL_OFFSET_HOURS * MILLIS_PER_HOUR);
    let days = shifted.div_euclid(MILLIS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    PortalDate { year, month, day }
}

/// `YYYY-MM-DD` Jakarta calendar day containing `now_ms`.
///
/// Mirrors `todayISO()` from the legacy module.
pub fn today_iso(now_ms: i64) -> String {
    jakarta_date_at(now_ms).to_string()
}

/// Convert a Jakarta date and time to Unix milliseconds.
///
/// Mirrors `dateTimeInPortal()`:
/// * date must be exactly `YYYY-MM-DD`;
/// * time must be `H:MM` or `HH:MM`;
/// * month, day, hour and minute must be in range and the calendar date must
///   exist (including leap-year rules);
/// * years `0000`-`0099` are rejected because `Date.UTC` maps them to
///   1900-1999 and the legacy round-trip check then fails.
///
/// Returns `None` where the legacy function returns `NaN`.
pub fn date_time_in_portal(date: &str, time: &str) -> Option<i64> {
    let date = parse_portal_date(date)?;
    let (hour, minute) = parse_portal_time(time)?;

    // Legacy: Date.UTC(0..99, ...) is remapped to 1900..1999 and the
    // getUTC* round-trip check rejects it.
    if date.year < 100 {
        return None;
    }

    let days = days_from_civil(date.year, date.month, date.day);
    days.checked_mul(MILLIS_PER_DAY)?
        .checked_add((hour as i64 - PORTAL_OFFSET_HOURS).checked_mul(MILLIS_PER_HOUR)?)?
        .checked_add(minute as i64 * MILLIS_PER_MINUTE)
}

/// Start of the Jakarta calendar day containing `now_ms`, as Unix
/// milliseconds (00:00 WIB).
pub fn start_of_portal_day_ms(now_ms: i64) -> i64 {
    let date = jakarta_date_at(now_ms);
    let days = days_from_civil(date.year, date.month, date.day);
    days * MILLIS_PER_DAY - PORTAL_OFFSET_HOURS * MILLIS_PER_HOUR
}

/// Start of the Jakarta calendar day containing `now_ms`, as an ISO-8601 UTC
/// timestamp. Mirrors `startOfPortalDayISO()`.
pub fn start_of_portal_day_iso(now_ms: i64) -> String {
    format_utc_iso(start_of_portal_day_ms(now_ms))
}

/// Format Unix milliseconds as an ISO-8601 UTC timestamp with milliseconds.
pub fn format_utc_iso(ms: i64) -> String {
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

/// Compute an attempt deadline from a start instant and duration.
///
/// Returns `None` for a duration outside the legacy exam bounds or on
/// arithmetic overflow. Uses checked arithmetic; deadlines are Unix
/// milliseconds.
pub fn deadline_from_start(start_ms: i64, duration_minutes: u32) -> Option<i64> {
    if !(MIN_EXAM_DURATION_MINUTES..=MAX_EXAM_DURATION_MINUTES).contains(&duration_minutes) {
        return None;
    }
    start_ms.checked_add((duration_minutes as i64).checked_mul(MILLIS_PER_MINUTE)?)
}

/// True when the server-authoritative deadline has been reached.
///
/// Legacy comparison is `now >= deadline`, so the exact deadline instant is
/// already expired.
pub const fn is_deadline_expired(deadline_ms: i64, now_ms: i64) -> bool {
    now_ms >= deadline_ms
}

/// Remaining whole seconds, rounded up and clamped at zero.
///
/// Mirrors `Math.max(0, Math.ceil((deadline - now) / 1000))`.
pub fn remaining_seconds(deadline_ms: i64, now_ms: i64) -> i64 {
    let remaining = deadline_ms as i128 - now_ms as i128;
    if remaining <= 0 {
        return 0;
    }
    let seconds = (remaining + (MILLIS_PER_SECOND as i128 - 1)) / MILLIS_PER_SECOND as i128;
    i64::try_from(seconds).unwrap_or(i64::MAX)
}

/// Base for an extension: `max(now, current deadline)`, matching legacy
/// extension semantics.
///
/// The minutes bound (1..=120) belongs to the attempts API and is validated by
/// its handler, not here.
pub const fn extension_base_ms(current_deadline_ms: i64, now_ms: i64) -> i64 {
    if current_deadline_ms > now_ms {
        current_deadline_ms
    } else {
        now_ms
    }
}

fn is_ascii_digits(bytes: &[u8]) -> bool {
    bytes.iter().all(u8::is_ascii_digit)
}

/// Exact `YYYY-MM-DD`, matching `/^\d{4}-\d{2}-\d{2}$/`.
pub fn is_exam_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && is_ascii_digits(&bytes[0..4])
        && bytes[4] == b'-'
        && is_ascii_digits(&bytes[5..7])
        && bytes[7] == b'-'
        && is_ascii_digits(&bytes[8..10])
}

/// Exact `HH:MM`, matching the exam creation regex `/^\d{2}:\d{2}$/`.
pub fn is_exam_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 5
        && is_ascii_digits(&bytes[0..2])
        && bytes[2] == b':'
        && is_ascii_digits(&bytes[3..5])
}

fn parse_portal_date(value: &str) -> Option<PortalDate> {
    if !is_exam_date(value) {
        return None;
    }
    let bytes = value.as_bytes();
    let year = parse_ascii_i64(&bytes[0..4])?;
    let month = parse_ascii_i64(&bytes[5..7])? as u32;
    let day = parse_ascii_i64(&bytes[8..10])? as u32;
    PortalDate::new(year, month, day)
}

fn parse_portal_time(value: &str) -> Option<(u32, u32)> {
    let bytes = value.as_bytes();
    let colon = bytes.iter().position(|byte| *byte == b':')?;
    let hour_bytes = &bytes[..colon];
    let minute_bytes = &bytes[colon + 1..];
    if hour_bytes.is_empty()
        || hour_bytes.len() > 2
        || !is_ascii_digits(hour_bytes)
        || minute_bytes.len() != 2
        || !is_ascii_digits(minute_bytes)
    {
        return None;
    }
    let hour = parse_ascii_i64(hour_bytes)? as u32;
    let minute = parse_ascii_i64(minute_bytes)? as u32;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some((hour, minute))
}

fn parse_ascii_i64(bytes: &[u8]) -> Option<i64> {
    let mut value: i64 = 0;
    for byte in bytes {
        value = value.checked_mul(10)?.checked_add((byte - b'0') as i64)?;
    }
    Some(value)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn format_year(year: i64) -> String {
    if year >= 0 {
        format!("{year:04}")
    } else {
        format!("-{:04}", -year)
    }
}

fn format_date(year: i64, month: u32, day: u32) -> String {
    format!("{}-{month:02}-{day:02}", format_year(year))
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
/// Howard Hinnant's `days_from_civil` algorithm.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month = month as i64;
    let day = day as i64;
    let month_prime = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Proleptic Gregorian date for days since 1970-01-01.
/// Howard Hinnant's `civil_from_days` algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}
