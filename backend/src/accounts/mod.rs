//! Account administration: SQL repository and domain rules (Task C2).
//!
//! The HTTP handlers are intentionally not implemented in this change. They
//! need router and auth-wiring ownership that belongs to the coordinator, and
//! are only meaningful alongside `lib.rs` module registration. This module
//! instead exposes an independently testable repository over the existing
//! [`crate::storage::Store`] and [`crate::auth`] primitives.
//!
//! Security properties:
//!
//! - Usernames are trimmed and lowercased, validated, and unique through the
//!   committed schema's `ux_accounts_username` index.
//! - Passwords are hashed with [`crate::auth::password`] Argon2id parameters.
//!   The public [`Account`] projection has no hash and no `session_version`
//!   field, so serialization cannot return either.
//! - Any material account change bumps `session_version`, and deletion or
//!   deactivation makes existing signed sessions stop resolving.
//! - Mutations run in a `BEGIN IMMEDIATE` transaction. The final-active-
//!   superadmin count is re-read inside that transaction, so two independent
//!   database connections cannot concurrently remove the last active
//!   superadmin.

pub mod handlers;
pub mod repository;

pub use repository::{AccountRepository, PasswordUpgradeOutcome};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::auth::Role;

/// Public account shape returned by the admin API and admin bootstrap load.
///
/// Deliberately omits `password_hash` and `session_version`. Field names match
/// the legacy camelCase JSON contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub username: String,
    pub role: Role,
    #[serde(default)]
    pub assigned_room: String,
    pub active: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// Input for creating an account.
///
/// The HTTP layer parses `role` into [`Role`] first, so an unknown role string
/// is rejected before persistence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewAccount {
    pub username: String,
    pub password: String,
    pub role: Role,
    pub assigned_room: String,
    pub active: bool,
}

impl NewAccount {
    pub fn teacher(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self::with_role(username, password, Role::Teacher)
    }

    pub fn with_role(username: impl Into<String>, password: impl Into<String>, role: Role) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
            role,
            assigned_room: String::new(),
            active: true,
        }
    }
}

/// Partial update for an account. `None` leaves a field unchanged.
///
/// An empty password is not represented here: the handler drops empty password
/// values before constructing the patch, matching the legacy route behavior.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountPatch {
    pub username: Option<String>,
    pub password: Option<String>,
    pub role: Option<Role>,
    pub assigned_room: Option<String>,
    pub active: Option<bool>,
}

/// Sanitized account administration failure.
///
/// `status`/`code`/`message` reproduce the legacy admin error contract so the
/// future handlers can build `{message}` or `{message, code}` bodies without
/// re-deriving policy. Storage variants never carry database text.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum AccountError {
    #[error("username is invalid")]
    InvalidUsername,
    #[error("password is too short")]
    PasswordTooShort,
    #[error("password is too long")]
    PasswordTooLong,
    #[error("role is invalid")]
    InvalidRole,
    #[error("assigned room is invalid")]
    InvalidAssignedRoom,
    #[error("active flag is invalid")]
    InvalidActive,
    #[error("username is already taken")]
    UsernameTaken,
    #[error("account was not found")]
    NotFound,
    #[error("an account cannot demote or disable itself")]
    SelfProtected,
    #[error("an account cannot delete itself")]
    SelfDelete,
    #[error("at least one active superadmin must remain")]
    LastSuperadmin,
    #[error("at least one active superadmin must remain")]
    LastSuperadminDelete,
    #[error("storage operation failed")]
    Storage,
    #[error("stored account data is inconsistent")]
    Corrupt,
}

impl AccountError {
    /// HTTP status used by the legacy account routes.
    pub fn status(&self) -> u16 {
        match self {
            Self::InvalidUsername
            | Self::PasswordTooShort
            | Self::PasswordTooLong
            | Self::InvalidRole
            | Self::InvalidAssignedRoom
            | Self::InvalidActive => 400,
            Self::SelfProtected | Self::SelfDelete => 403,
            Self::NotFound => 404,
            Self::UsernameTaken | Self::LastSuperadmin | Self::LastSuperadminDelete => 409,
            Self::Storage | Self::Corrupt => 500,
        }
    }

    /// Stable machine-readable code used by the legacy admin contract.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidUsername
            | Self::PasswordTooShort
            | Self::PasswordTooLong
            | Self::InvalidRole
            | Self::InvalidAssignedRoom
            | Self::InvalidActive => "account-invalid",
            Self::UsernameTaken => "username-taken",
            Self::NotFound => "account-not-found",
            Self::SelfProtected | Self::SelfDelete => "self-protected",
            Self::LastSuperadmin | Self::LastSuperadminDelete => "last-superadmin",
            Self::Storage | Self::Corrupt => "internal",
        }
    }

    /// Indonesian message matching the captured legacy responses.
    pub fn message(&self) -> &'static str {
        match self {
            Self::InvalidUsername => {
                "Username harus 3-32 karakter, hanya huruf kecil, angka, titik, garis bawah, atau strip."
            }
            Self::PasswordTooShort => "Password minimal 8 karakter.",
            Self::PasswordTooLong => "Password maksimal 200 karakter.",
            Self::InvalidRole => "Role tidak valid.",
            Self::InvalidAssignedRoom => "Ruang ujian harus berupa angka.",
            Self::InvalidActive => "Status aktif tidak valid.",
            Self::UsernameTaken => "Username sudah dipakai.",
            Self::NotFound => "Akun tidak ditemukan.",
            Self::SelfProtected => {
                "Anda tidak dapat menurunkan atau menonaktifkan akun sendiri."
            }
            Self::SelfDelete => "Anda tidak dapat menghapus akun sendiri.",
            Self::LastSuperadmin => "Harus tersisa minimal satu superadmin aktif.",
            Self::LastSuperadminDelete => "Harus tersedia minimal satu superadmin aktif.",
            Self::Storage | Self::Corrupt => "Terjadi kesalahan pada server.",
        }
    }
}

/// Normalizes and validates an optional numeric room assignment.
/// Empty string means unrestricted (all rooms).
pub fn validate_assigned_room(raw: &str) -> Result<String, AccountError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 10 || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(AccountError::InvalidAssignedRoom);
    }
    let normalized = trimmed.trim_start_matches('0');
    Ok(if normalized.is_empty() {
        "0".to_owned()
    } else {
        normalized.to_owned()
    })
}

/// Normalizes and validates a username using the legacy rule:
/// trim, lowercase, then `^[a-z0-9][a-z0-9._-]{2,31}$`.
pub fn validate_username(username: &str) -> Result<String, AccountError> {
    let normalized = crate::auth::password::normalize_username(username);
    if !is_valid_username(&normalized) {
        return Err(AccountError::InvalidUsername);
    }
    Ok(normalized)
}

fn is_valid_username(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !(3..=32).contains(&bytes.len()) {
        return false;
    }
    let Some(first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    bytes.iter().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn username_validation_matches_the_legacy_regex() {
        assert_eq!(
            validate_username("  Guru.Satu_1 "),
            Ok("guru.satu_1".to_owned())
        );
        assert_eq!(validate_username("ab"), Err(AccountError::InvalidUsername));
        assert_eq!(validate_username("-ab"), Err(AccountError::InvalidUsername));
        assert_eq!(validate_username("a b"), Err(AccountError::InvalidUsername));
        assert_eq!(validate_username("é"), Err(AccountError::InvalidUsername));
        assert!(validate_username(&"a".repeat(32)).is_ok());
        assert_eq!(
            validate_username(&"a".repeat(33)),
            Err(AccountError::InvalidUsername)
        );
    }

    #[test]
    fn errors_map_to_the_legacy_admin_contract() {
        assert_eq!(AccountError::UsernameTaken.status(), 409);
        assert_eq!(AccountError::UsernameTaken.code(), "username-taken");
        assert_eq!(AccountError::LastSuperadmin.status(), 409);
        assert_eq!(AccountError::SelfProtected.code(), "self-protected");
        assert_eq!(AccountError::Storage.status(), 500);
    }

    #[test]
    fn public_account_json_never_contains_secret_fields() {
        let account = Account {
            id: "id".to_owned(),
            username: "guru".to_owned(),
            role: Role::Teacher,
            assigned_room: "1".to_owned(),
            active: true,
            created_at: "2026-11-15T00:00:00.000Z".to_owned(),
            updated_at: "2026-11-15T00:00:00.000Z".to_owned(),
        };
        let json = serde_json::to_string(&account).expect("serialize");
        assert!(!json.contains("password"));
        assert!(!json.contains("sessionVersion"));
    }
}
