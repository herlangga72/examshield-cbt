//! Audit log reads for the teacher monitoring routes (Task E2).
//!
//! # Scope
//!
//! * `GET /api/logs` returns `{logs,limit}` newest first. `limit` defaults to
//!   200 and is truncated and clamped to 1 through 1000, matching the legacy
//!   route's `Number(...)`/`Math.trunc`/`Math.min`/`Math.max` sequence.
//! * The `/teacher/violations` page-load projection returns `{logs,logLimit,
//!   truncated}` with `logLimit:500` and `truncated` true when the returned
//!   count reaches the limit, matching the legacy page load.
//!
//! # Ordering and truncation
//!
//! Rows are ordered by `created_at DESC` (UTC ISO strings sort
//! chronologically) with `rowid DESC` as a deterministic tie-break, so two rows
//! with the same millisecond still have a stable newest-first order. Values are
//! read through named columns and serialized with the exact camelCase contract.
//!
//! Writes are owned by the attempt lifecycle (`crate::attempts::repository`),
//! which appends the audit row transactionally with each state transition. This
//! module is read-only and deliberately does not perform webhook delivery.

pub mod handlers;
pub mod repository;

pub use handlers::AuditService;
pub use repository::AuditRepository;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default `/api/logs` limit when the query parameter is missing or not finite.
pub const DEFAULT_LOG_LIMIT: u32 = 200;

/// Smallest accepted `/api/logs` limit.
pub const MIN_LOG_LIMIT: u32 = 1;

/// Largest accepted `/api/logs` limit.
pub const MAX_LOG_LIMIT: u32 = 1_000;

/// Legacy `/teacher/violations` page-load limit.
pub const VIOLATIONS_PAGE_LOG_LIMIT: u32 = 500;

/// One audit log row exposed by the teacher API.
///
/// The internal `reason` column is exposed as `violationType`; the internal
/// column name never appears in JSON. Snapshot fields preserve the student and
/// subject as they were when the event was recorded.
///
/// `kind` and `attempt_id` are optional because legacy Firestore audit
/// documents predate both fields. A `None` value means the historical record
/// did not contain it; readers must not synthesize an identifier or kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditLog {
    pub id: String,
    pub created_at: String,
    pub timestamp: String,
    pub student_name: String,
    pub nisn: String,
    pub subject: String,
    pub violation_type: String,
    pub total_violations: i64,
    pub kind: Option<String>,
    pub attempt_id: Option<String>,
}

/// `{logs,limit}` response for `GET /api/logs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditLogPage {
    pub logs: Vec<AuditLog>,
    pub limit: u32,
}

/// `{logs,logLimit,truncated}` response for the `/teacher/violations` load.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViolationsLogPage {
    pub logs: Vec<AuditLog>,
    pub log_limit: u32,
    pub truncated: bool,
}

/// Sanitized audit-log failure. Storage causes never include SQL or driver
/// text.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum AuditError {
    #[error("teacher access required")]
    TeacherRequired,
    #[error("storage operation failed")]
    Storage,
    #[error("stored audit log data is inconsistent")]
    Corrupt,
}

impl AuditError {
    /// HTTP status used by the legacy log routes.
    pub fn status(&self) -> u16 {
        match self {
            Self::TeacherRequired => 401,
            Self::Storage | Self::Corrupt => 500,
        }
    }

    /// Optional machine-readable code. The legacy log routes return only
    /// `{message}`, so authorization failures have no code.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Storage | Self::Corrupt => Some("internal"),
            Self::TeacherRequired => None,
        }
    }

    /// Exact legacy message for this failure.
    pub fn message(&self) -> &'static str {
        match self {
            Self::TeacherRequired => "Akses guru diperlukan.",
            Self::Storage | Self::Corrupt => "Terjadi kesalahan pada server.",
        }
    }
}

/// Parses the raw `limit` query parameter exactly like the legacy route:
///
/// ```js
/// const requested = Number(url.searchParams.get('limit') ?? 200);
/// const limit = Number.isFinite(requested)
///   ? Math.min(Math.max(Math.trunc(requested), 1), 1000)
///   : 200;
/// ```
///
/// `None` is the missing-parameter case. Strings are parsed with JavaScript
/// `Number` semantics for the forms that appear in URLs, including empty
/// strings, exponent notation, and `0x`/`0b`/`0o` radix prefixes.
pub fn clamp_log_limit(requested: Option<&str>) -> u32 {
    let Some(raw) = requested else {
        return DEFAULT_LOG_LIMIT;
    };
    let Some(value) = js_number(raw) else {
        return DEFAULT_LOG_LIMIT;
    };
    if !value.is_finite() {
        return DEFAULT_LOG_LIMIT;
    }
    value
        .trunc()
        .clamp(MIN_LOG_LIMIT as f64, MAX_LOG_LIMIT as f64) as u32
}

fn js_number(raw: &str) -> Option<f64> {
    let value = raw.trim();
    if value.is_empty() {
        return Some(0.0);
    }

    // JavaScript Number accepts hexadecimal, binary, and octal prefixes only
    // for unsigned literals without a leading sign.
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ] {
        if let Some(digits) = value.strip_prefix(prefix) {
            if digits.is_empty() {
                return None;
            }
            return i64::from_str_radix(digits, radix)
                .ok()
                .map(|parsed| parsed as f64);
        }
    }

    // Rust's `f64` parser accepts `inf`, `infinity`, and `nan`
    // case-insensitively, which is close enough: non-finite values are mapped
    // to the default by the caller, and `nan` is rejected here.
    let parsed = value.parse::<f64>().ok()?;
    if parsed.is_nan() {
        None
    } else {
        Some(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_clamping_matches_the_legacy_expression() {
        assert_eq!(clamp_log_limit(None), 200);
        assert_eq!(clamp_log_limit(Some("")), 1);
        assert_eq!(clamp_log_limit(Some("abc")), 200);
        assert_eq!(clamp_log_limit(Some("0")), 1);
        assert_eq!(clamp_log_limit(Some("-3")), 1);
        assert_eq!(clamp_log_limit(Some("12.9")), 12);
        assert_eq!(clamp_log_limit(Some("1e3")), 1_000);
        assert_eq!(clamp_log_limit(Some("5000")), 1_000);
        assert_eq!(clamp_log_limit(Some("Infinity")), 200);
    }

    #[test]
    fn audit_log_serialization_uses_the_contract_field_names() {
        let log = AuditLog {
            id: "id".to_owned(),
            created_at: "2026-11-15T00:00:00.000Z".to_owned(),
            timestamp: "15/11/2026, 07.00.00".to_owned(),
            student_name: "Budi".to_owned(),
            nisn: "0099999999".to_owned(),
            subject: "Matematika".to_owned(),
            violation_type: "Pindah tab".to_owned(),
            total_violations: 2,
            kind: Some("violation".to_owned()),
            attempt_id: Some("attempt".to_owned()),
        };
        let json = serde_json::to_value(&log).expect("serialize");
        assert_eq!(json["createdAt"], "2026-11-15T00:00:00.000Z");
        assert_eq!(json["studentName"], "Budi");
        assert_eq!(json["violationType"], "Pindah tab");
        assert_eq!(json["totalViolations"], 2);
        assert_eq!(json["attemptId"], "attempt");
        assert!(json.get("reason").is_none());
    }

    #[test]
    fn legacy_audit_logs_serialize_absent_identity_as_null() {
        let log = AuditLog {
            id: "legacy".to_owned(),
            created_at: "2026-11-15T00:00:00.000Z".to_owned(),
            timestamp: "15/11/2026, 07.00.00".to_owned(),
            student_name: "Budi".to_owned(),
            nisn: "0099999999".to_owned(),
            subject: "Matematika".to_owned(),
            violation_type: "Pindah tab".to_owned(),
            total_violations: 1,
            kind: None,
            attempt_id: None,
        };
        let json = serde_json::to_value(&log).expect("serialize");
        assert!(json["kind"].is_null());
        assert!(json["attemptId"].is_null());
        assert_eq!(json["violationType"], "Pindah tab");
    }
}
