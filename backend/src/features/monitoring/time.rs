//! Portal time helpers for monitoring and dashboard reads.
//!
//! The school day is always `Asia/Jakarta` (fixed UTC+7, no daylight saving),
//! independent of the host timezone. Timestamps persisted in the database are
//! UTC ISO-8601 strings with millisecond precision, so lexicographic ordering
//! matches chronological ordering. This module converts between Unix
//! milliseconds, those strings, and the inclusive/exclusive UTC range that
//! represents one Jakarta calendar day.

const MILLIS_PER_SECOND: i64 = 1_000;
const MILLIS_PER_MINUTE: i64 = 60 * MILLIS_PER_SECOND;
const MILLIS_PER_HOUR: i64 = 60 * MILLIS_PER_MINUTE;
const MILLIS_PER_DAY: i64 = 24 * MILLIS_PER_HOUR;

/// Jakarta is UTC+7 all year.
pub const JAKARTA_OFFSET_MS: i64 = 7 * MILLIS_PER_HOUR;

/// One Jakarta calendar day expressed as a half-open UTC instant range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JakartaDay {
    /// Calendar date in `YYYY-MM-DD` form as seen in Jakarta.
    pub today: String,
    /// Inclusive start instant in Unix milliseconds.
    pub start_ms: i64,
    /// Exclusive end instant in Unix milliseconds.
    pub end_ms: i64,
    /// `start_ms` formatted as a persisted UTC ISO timestamp.
    pub start_iso: String,
    /// `end_ms` formatted as a persisted UTC ISO timestamp.
    pub end_iso: String,
}

/// Returns the Jakarta day containing `now_ms`.
pub fn jakarta_day(now_ms: i64) -> JakartaDay {
    let shifted = now_ms.saturating_add(JAKARTA_OFFSET_MS);
    let local_days = shifted.div_euclid(MILLIS_PER_DAY);
    let (year, month, day) = civil_from_days(local_days);

    let start_ms = local_days
        .saturating_mul(MILLIS_PER_DAY)
        .saturating_sub(JAKARTA_OFFSET_MS);
    let end_ms = start_ms.saturating_add(MILLIS_PER_DAY);

    JakartaDay {
        today: format!("{year:04}-{month:02}-{day:02}"),
        start_ms,
        end_ms,
        start_iso: format_utc_iso(start_ms),
        end_iso: format_utc_iso(end_ms),
    }
}

/// Formats Unix milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
///
/// This is the exact shape written by the attempt repository, so values read
/// back from SQL and values compared against SQL parameters use the same
/// representation.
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

/// Parses the UTC ISO timestamps written by the backend.
///
/// Millisecond precision is accepted but not required. A value without a
/// timezone suffix is treated as UTC, matching the legacy `Date.parse`
/// behavior for the persisted data set.
pub fn parse_utc_iso(value: &str) -> Option<i64> {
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

    let (millis, suffix_index) = if bytes.len() >= 24 && bytes[19] == b'.' {
        (parse_digits(&bytes[20..23])?, 23)
    } else {
        (0, 19)
    };

    // The persisted form uses `Z`. Caller-supplied `since` values may use an
    // explicit offset, so accept it and convert to UTC instead of silently
    // treating a local time as UTC and skipping hours of changes.
    let offset_ms = match bytes.get(suffix_index) {
        Some(b'Z') | Some(b'z') => {
            if bytes.len() != suffix_index + 1 {
                return None;
            }
            0
        }
        Some(sign @ (b'+' | b'-')) => {
            if bytes.len() != suffix_index + 6 || bytes[suffix_index + 3] != b':' {
                return None;
            }
            let offset_hours = parse_digits(&bytes[suffix_index + 1..suffix_index + 3])?;
            let offset_minutes = parse_digits(&bytes[suffix_index + 4..suffix_index + 6])?;
            if offset_hours > 23 || offset_minutes > 59 {
                return None;
            }
            let magnitude = offset_hours * MILLIS_PER_HOUR + offset_minutes * MILLIS_PER_MINUTE;
            if *sign == b'+' {
                -magnitude
            } else {
                magnitude
            }
        }
        Some(_) => return None,
        None => 0,
    };

    days_from_civil(year, month as u32, day as u32)
        .checked_mul(MILLIS_PER_DAY)?
        .checked_add(hour * MILLIS_PER_HOUR)?
        .checked_add(minute * MILLIS_PER_MINUTE)?
        .checked_add(second * MILLIS_PER_SECOND)?
        .checked_add(millis)
        .and_then(|value| value.checked_add(offset_ms))
}

/// Validates a caller-supplied `since` value.
///
/// The legacy contract only treats a parseable, positive, non-future timestamp
/// as a delta request. Anything else falls back to a full list. The returned
/// string is the canonical ISO form so the cursor and SQL parameters agree.
pub fn normalise_since(value: &str, now_ms: i64) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ms = parse_utc_iso(trimmed)?;
    if ms <= 0 || ms > now_ms {
        return None;
    }
    Some(format_utc_iso(ms))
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
