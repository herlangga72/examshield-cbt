//! Portal settings: global Google Form URL and webhook URL (Task E2).
//!
//! # Scope
//!
//! This module owns the SQL-backed `settings` row and the two settings routes'
//! domain semantics:
//!
//! * `GET/POST /api/settings` - teacher (and superadmin) access. GET returns the
//!   full stored object `{googleFormUrl,webhookUrl,initialized,updatedAt}`.
//!   POST accepts `{webhookUrl}` only; an empty value clears it and a non-empty
//!   value must be an HTTPS Apps Script `/macros/` URL.
//! * `GET/POST /api/admin/settings` - superadmin access. GET returns
//!   `{googleFormUrl,webhookUrl}`. POST accepts `{googleFormUrl}` only, allows
//!   an empty value, and otherwise requires an absolute `http:` or `https:`
//!   URL.
//! * `GET /api/policy` - public read of the editable supervision policy.
//!   `GET/POST /api/admin/policy` - superadmin read/replace.
//!
//! # Security
//!
//! The webhook allowlist prevents the eventual server-side delivery call from
//! becoming an SSRF primitive. This module performs validation only; it never
//! performs a network request and never claims delivery. Requests are guarded
//! server-side in [`handlers`]; the frontend guard is not authorization.
//!
//! # Wiring
//!
//! `backend/src/lib.rs` and `backend/src/router.rs` belong to other tasks, so
//! [`handlers::SettingsService`] is an application service rather than an Axum
//! router. The coordinator should add `pub mod settings;` to `lib.rs` and mount
//! thin Axum adapters that pass the resolved [`crate::auth::SessionUser`] into
//! the service.

pub mod handlers;
pub mod policy_cache;
pub mod repository;

pub use handlers::SettingsService;
pub use policy_cache::{PolicyCache, POLICY_CACHE_TTL};
pub use repository::SettingsRepository;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The single settings row id fixed by the committed schema.
pub const PORTAL_SETTINGS_ID: &str = "portal";

/// Legacy validation message for a rejected webhook URL.
pub const INVALID_WEBHOOK_MESSAGE: &str =
    "URL webhook harus berupa https://script.google.com/macros/... dari Apps Script.";

/// Legacy validation message for a rejected global Google Form URL.
pub const INVALID_FORM_MESSAGE: &str = "URL Google Form tidak valid.";
/// Legacy validation message for a rejected supervision policy.
pub const INVALID_POLICY_MESSAGE: &str = "Kebijakan pengawasan tidak valid.";

const MIN_STRIKES_BEFORE_LOCKDOWN: u32 = 1;
const MAX_STRIKES_BEFORE_LOCKDOWN: u32 = 10;
const MAX_AWAY_IGNORE_MS: u32 = 60_000;
const MAX_AWAY_LOCK_MS: u32 = 300_000;
const MIN_VIOLATION_REASON_LENGTH: u32 = 50;
const MAX_VIOLATION_REASON_LENGTH: u32 = 200;
const MAX_ATTEMPT_RESUME_GRACE_MS: u32 = 10_000;
const MAX_VIOLATION_DEDUPE_MS: u32 = 60_000;

const ALLOWED_WEBHOOK_HOST: &str = "script.google.com";
const ALLOWED_WEBHOOK_PATH_PREFIX: &str = "/macros/";

/// Editable supervision policy stored in the singleton `settings` row.
///
/// `strikesBeforeLockdown` is enforced by the Rust API and monitoring
/// projections. The away thresholds and reason/code limits are shared with the
/// student proctoring client through `GET /api/policy`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupervisionPolicy {
    pub strikes_before_lockdown: u32,
    pub away_ignore_ms: u32,
    pub away_lock_ms: u32,
    pub max_violation_reason_length: u32,
    pub attempt_resume_grace_ms: u32,
    pub violation_dedupe_ms: u32,
}

impl Default for SupervisionPolicy {
    fn default() -> Self {
        Self {
            strikes_before_lockdown: 3,
            away_ignore_ms: 1_200,
            away_lock_ms: 6_000,
            max_violation_reason_length: 200,
            attempt_resume_grace_ms: 1_500,
            violation_dedupe_ms: 3_000,
        }
    }
}

/// Validates a policy before it is persisted or used.
///
/// The database has matching CHECK constraints, but the API validates first so
/// a bad request returns a documented 400 instead of a storage failure.
pub fn validate_supervision_policy(
    policy: SupervisionPolicy,
) -> Result<SupervisionPolicy, SettingsError> {
    if !(MIN_STRIKES_BEFORE_LOCKDOWN..=MAX_STRIKES_BEFORE_LOCKDOWN)
        .contains(&policy.strikes_before_lockdown)
        || policy.away_ignore_ms > MAX_AWAY_IGNORE_MS
        || policy.away_lock_ms > MAX_AWAY_LOCK_MS
        || policy.away_lock_ms <= policy.away_ignore_ms
        || !(MIN_VIOLATION_REASON_LENGTH..=MAX_VIOLATION_REASON_LENGTH)
            .contains(&policy.max_violation_reason_length)
        || policy.attempt_resume_grace_ms > MAX_ATTEMPT_RESUME_GRACE_MS
        || policy.violation_dedupe_ms > MAX_VIOLATION_DEDUPE_MS
    {
        return Err(SettingsError::InvalidPolicy);
    }
    Ok(policy)
}

/// Full stored settings object returned by `GET /api/settings`.
///
/// The field names match the legacy camelCase JSON contract. Nothing secret is
/// stored in this row, but the projection is still explicit so a future column
/// cannot leak by accident.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub google_form_url: String,
    pub webhook_url: String,
    #[serde(skip)]
    pub policy: SupervisionPolicy,
    pub initialized: bool,
    pub updated_at: String,
}

impl Settings {
    /// `{googleFormUrl,webhookUrl}` projection used by admin reads.
    pub fn admin_view(&self) -> AdminSettings {
        AdminSettings {
            google_form_url: self.google_form_url.clone(),
            webhook_url: self.webhook_url.clone(),
        }
    }

    /// `{googleFormUrl}` projection used by admin updates.
    pub fn admin_form_view(&self) -> AdminFormSettings {
        AdminFormSettings {
            google_form_url: self.google_form_url.clone(),
        }
    }
}

/// `{settings:{googleFormUrl,webhookUrl}}` for `GET /api/admin/settings`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminSettings {
    pub google_form_url: String,
    pub webhook_url: String,
}

/// `{settings:{googleFormUrl}}` for `POST /api/admin/settings`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminFormSettings {
    pub google_form_url: String,
}

/// Response envelope for teacher reads/unpdates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsPage {
    pub settings: Settings,
}

/// Response envelope for admin reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminSettingsPage {
    pub settings: AdminSettings,
}

/// Response envelope for admin updates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminFormSettingsPage {
    pub settings: AdminFormSettings,
}

/// Response envelope for `GET/POST /api/admin/policy` and `GET /api/policy`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyPage {
    pub policy: SupervisionPolicy,
}

/// Sanitized settings failure.
///
/// The status and message reproduce the legacy `{message}` bodies. Storage
/// causes never carry SQL or driver text.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum SettingsError {
    #[error("teacher access required")]
    TeacherRequired,
    #[error("superadmin access required")]
    SuperadminRequired,
    #[error("webhook URL is invalid")]
    InvalidWebhookUrl,
    #[error("Google Form URL is invalid")]
    InvalidGoogleFormUrl,
    #[error("supervision policy is invalid")]
    InvalidPolicy,
    #[error("storage operation failed")]
    Storage,
    #[error("stored settings data is inconsistent")]
    Corrupt,
}

impl SettingsError {
    /// HTTP status used by the legacy settings routes.
    pub fn status(&self) -> u16 {
        match self {
            Self::TeacherRequired => 401,
            Self::SuperadminRequired => 403,
            Self::InvalidWebhookUrl | Self::InvalidGoogleFormUrl | Self::InvalidPolicy => 400,
            Self::Storage | Self::Corrupt => 500,
        }
    }

    /// Optional machine-readable code. The legacy settings routes return only
    /// `{message}`, so user-correctable failures deliberately have no code.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Storage | Self::Corrupt => Some("internal"),
            _ => None,
        }
    }

    /// Exact legacy message for this failure.
    pub fn message(&self) -> &'static str {
        match self {
            Self::TeacherRequired => "Akses guru diperlukan.",
            Self::SuperadminRequired => "Akses superadmin diperlukan.",
            Self::InvalidWebhookUrl => INVALID_WEBHOOK_MESSAGE,
            Self::InvalidGoogleFormUrl => INVALID_FORM_MESSAGE,
            Self::InvalidPolicy => INVALID_POLICY_MESSAGE,
            Self::Storage | Self::Corrupt => "Terjadi kesalahan pada server.",
        }
    }
}

/// Validates and trims `{webhookUrl}`.
///
/// An empty value is the legacy "clear" operation. A non-empty value must be
/// `https://script.google.com/macros/...` with no explicit port. Host matching
/// is ASCII case-insensitive, mirroring WHATWG hostname normalization.
pub fn validate_webhook_url(raw: &str) -> Result<String, SettingsError> {
    let value = raw.trim();
    if value.is_empty() {
        return Ok(String::new());
    }

    if value.contains('\\') || value.chars().any(|character| character.is_control()) {
        return Err(SettingsError::InvalidWebhookUrl);
    }

    let Some((scheme, remainder)) = value.split_once("://") else {
        return Err(SettingsError::InvalidWebhookUrl);
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(SettingsError::InvalidWebhookUrl);
    }

    let authority_end = remainder.find(['/', '?', '#']).unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    if authority.is_empty()
        || authority.contains('@')
        // The allowlisted host is a DNS name, not an IPv6 literal. Any colon
        // is therefore an explicit port (or malformed input), both rejected.
        || authority.contains(':')
        || !authority.eq_ignore_ascii_case(ALLOWED_WEBHOOK_HOST)
    {
        return Err(SettingsError::InvalidWebhookUrl);
    }

    let path_and_more = &remainder[authority_end..];
    if !path_and_more.starts_with(ALLOWED_WEBHOOK_PATH_PREFIX) {
        return Err(SettingsError::InvalidWebhookUrl);
    }

    Ok(value.to_owned())
}

/// Validates and trims `{googleFormUrl}`.
///
/// An empty value is the legacy "clear" operation. A non-empty value must be an
/// absolute `http:` or `https:` URL with a non-empty host, matching the legacy
/// `new URL` protocol check closely enough for form links.
pub fn validate_google_form_url(raw: &str) -> Result<String, SettingsError> {
    let value = raw.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    if is_valid_form_url(value) {
        Ok(value.to_owned())
    } else {
        Err(SettingsError::InvalidGoogleFormUrl)
    }
}

fn is_valid_form_url(value: &str) -> bool {
    if value.contains('\\')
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

    // Credentials are allowed by WHATWG URLs, so only host and port are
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_validation_matches_the_allowlist() {
        assert!(validate_webhook_url("https://script.google.com/macros/s/example/exec").is_ok());
        assert_eq!(validate_webhook_url("  "), Ok(String::new()));
        for invalid in [
            "https://script.google.com:443/macros/s/x/exec",
            "https://script.google.com.evil.example/macros/s/x/exec",
            "https://script.google.com@evil.example/macros/s/x/exec",
            "https://script.google.com/macros",
            "http://script.google.com/macros/s/x/exec",
        ] {
            assert_eq!(
                validate_webhook_url(invalid),
                Err(SettingsError::InvalidWebhookUrl),
                "{invalid}"
            );
        }
    }

    #[test]
    fn form_url_validation_accepts_only_http_and_https() {
        assert_eq!(validate_google_form_url(""), Ok(String::new()));
        assert!(validate_google_form_url("https://docs.google.com/forms/d/e/x/viewform").is_ok());
        assert!(validate_google_form_url("http://forms.example.test/x").is_ok());
        assert_eq!(
            validate_google_form_url("ftp://forms.example.test/x"),
            Err(SettingsError::InvalidGoogleFormUrl)
        );
    }

    #[test]
    fn supervision_policy_rejects_out_of_range_values() {
        let valid = SupervisionPolicy::default();
        assert_eq!(validate_supervision_policy(valid), Ok(valid));

        for policy in [
            SupervisionPolicy {
                strikes_before_lockdown: 0,
                ..valid
            },
            SupervisionPolicy {
                strikes_before_lockdown: 11,
                ..valid
            },
            SupervisionPolicy {
                away_lock_ms: valid.away_ignore_ms,
                ..valid
            },
            SupervisionPolicy {
                away_lock_ms: 300_001,
                ..valid
            },
            SupervisionPolicy {
                max_violation_reason_length: 49,
                ..valid
            },
            SupervisionPolicy {
                max_violation_reason_length: 201,
                ..valid
            },
            SupervisionPolicy {
                attempt_resume_grace_ms: 10_001,
                ..valid
            },
            SupervisionPolicy {
                violation_dedupe_ms: 60_001,
                ..valid
            },
        ] {
            assert_eq!(
                validate_supervision_policy(policy),
                Err(SettingsError::InvalidPolicy),
                "{policy:?}"
            );
        }
    }

    #[test]
    fn policy_serializes_with_camel_case_keys() {
        let page = PolicyPage {
            policy: SupervisionPolicy::default(),
        };
        let json = serde_json::to_value(page).expect("serialize");
        assert_eq!(json["policy"]["strikesBeforeLockdown"], 3);
        assert_eq!(json["policy"]["awayIgnoreMs"], 1200);
        assert_eq!(json["policy"]["awayLockMs"], 6000);
        assert_eq!(json["policy"]["maxViolationReasonLength"], 200);
        assert_eq!(json["policy"]["attemptResumeGraceMs"], 1500);
        assert_eq!(json["policy"]["violationDedupeMs"], 3000);
    }

    #[test]
    fn public_serialization_has_no_internal_fields() {
        let page = SettingsPage {
            settings: Settings {
                google_form_url: "https://forms.example.test/x".to_owned(),
                webhook_url: "https://script.google.com/macros/s/x/exec".to_owned(),
                policy: SupervisionPolicy::default(),
                initialized: true,
                updated_at: "2026-11-15T00:00:00.000Z".to_owned(),
            },
        };
        let json = serde_json::to_value(&page).expect("serialize");
        assert_eq!(
            json["settings"]["googleFormUrl"],
            "https://forms.example.test/x"
        );
        assert_eq!(
            json["settings"]["webhookUrl"],
            "https://script.google.com/macros/s/x/exec"
        );
        assert_eq!(json["settings"]["initialized"], true);
        assert_eq!(json["settings"]["updatedAt"], "2026-11-15T00:00:00.000Z");
        assert_eq!(json["settings"].as_object().map(|o| o.len()), Some(4));
        assert!(json["settings"].get("policy").is_none());
    }
}
