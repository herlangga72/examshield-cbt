//! Authentication core: passwords, signed sessions, CSRF, role guards and
//! login rate limiting.
//!
//! This module deliberately does not own HTTP handlers, routing, or the
//! account repository. It exposes dependency-injected primitives so the
//! account layer (Task C2) and router wiring can be added without changing the
//! security-sensitive logic covered by `tests/auth_core.rs`.
//!
//! Security properties:
//!
//! - Passwords are stored and verified with Argon2id (m=19456, t=2, p=1).
//! - Unknown and inactive accounts still perform a dummy Argon2id verification.
//! - Sessions are HMAC-SHA256 signed with an explicit secret; there is no
//!   development fallback, and secrets shorter than [`session::MIN_SECRET_BYTES`]
//!   are rejected.
//! - Every cookie-authenticated request must resolve the current account and
//!   compare `session_version`, so disabling, deleting, password changes, and
//!   explicit revocation take effect immediately.
//! - State-changing requests are rejected unless `Origin`/`Referer` is an
//!   explicitly configured same origin.
//!
//! Authorization is always enforced here on the server. The frontend guard is
//! only a navigation convenience.

pub mod cookie;
pub mod csrf;
pub mod guards;
pub mod handlers;
pub mod password;
pub mod rate_limit;
pub mod session;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::SecretString;

/// Firebase Hosting only forwards this reserved cookie name to Cloud Run.
pub const COOKIE_NAME: &str = "__session";

/// Legacy cookie deleted on login/logout so old clients do not keep it.
pub const LEGACY_COOKIE_NAME: &str = "examshield_session";

/// Documented session lifetime: 12 hours.
pub const SESSION_MAX_AGE_SECONDS: i64 = 12 * 60 * 60;

/// Roles recognized by the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Teacher,
    Superadmin,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Teacher => "teacher",
            Self::Superadmin => "superadmin",
        }
    }

    /// Parses a stored or signed role. Unknown roles are rejected rather than
    /// silently downgraded.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "teacher" => Some(Self::Teacher),
            "superadmin" => Some(Self::Superadmin),
            _ => None,
        }
    }

    /// Both roles may access teacher endpoints.
    pub fn is_teacher(self) -> bool {
        matches!(self, Self::Teacher | Self::Superadmin)
    }

    pub fn is_superadmin(self) -> bool {
        matches!(self, Self::Superadmin)
    }
}

/// The account fields needed to establish and resolve a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountRecord {
    pub id: String,
    pub username: String,
    pub role: Role,
    pub assigned_room: String,
    pub active: bool,
    pub session_version: i64,
    pub password_hash: String,
}

impl AccountRecord {
    pub fn into_session_user(self) -> SessionUser {
        SessionUser {
            id: self.id,
            username: self.username,
            role: self.role,
            assigned_room: self.assigned_room,
        }
    }
}

/// Safe user projection returned by `POST /api/login` and `GET /api/session`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUser {
    pub id: String,
    pub username: String,
    pub role: Role,
    #[serde(default)]
    pub assigned_room: String,
}

impl SessionUser {
    /// Returns the exam room this account is restricted to, or `None` when the
    /// account can access all rooms (superadmin or unrestricted teacher).
    pub fn scoped_room(&self) -> Option<&str> {
        if self.role == Role::Teacher && !self.assigned_room.is_empty() {
            Some(&self.assigned_room)
        } else {
            None
        }
    }
}

/// Persistence boundary implemented by the account repository (Task C2).
///
/// Implementations must perform parameterized lookups and normalize usernames
/// before storage. The auth core only passes already-normalized usernames.
pub trait AccountDirectory {
    type Error: std::fmt::Display;

    fn find_by_username(&self, username: &str) -> Result<Option<AccountRecord>, Self::Error>;
    fn find_by_id(&self, id: &str) -> Result<Option<AccountRecord>, Self::Error>;
}

/// Sanitized authentication failures. Causes are intentionally not carried so
/// repository or crypto details never reach logs or clients.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum AuthError {
    #[error("a non-empty session secret is required")]
    MissingSessionSecret,
    #[error("session secret must be at least {min} bytes")]
    WeakSessionSecret { min: usize },
    #[error("password hashing failed")]
    PasswordHash,
    #[error("authentication backend unavailable")]
    DirectoryUnavailable,
    #[error("session token could not be encoded")]
    SessionEncoding,
    #[error("origin policy is invalid")]
    InvalidOriginPolicy,
}

/// Runs an Argon2id verification unconditionally and discards the result.
///
/// Used for unknown and inactive accounts so login latency does not reveal
/// whether a username exists.
pub fn burn_dummy_verification(password: &str) {
    let _ = password::verify_password(password::DUMMY_PASSWORD_HASH, password);
}

/// Configuration aggregate for the auth wiring layer.
///
/// The coordinator should populate this from validated environment values
/// (`SESSION_SECRET`, `COOKIE_SECURE`, `PUBLIC_ORIGIN`). Construction fails
/// closed when the secret or allowed origins are missing.
#[derive(Clone, Debug)]
pub struct AuthConfig {
    pub session_secret: SecretString,
    pub cookie_secure: bool,
    pub allowed_origins: Vec<String>,
}

impl AuthConfig {
    pub fn new(
        session_secret: SecretString,
        cookie_secure: bool,
        allowed_origins: Vec<String>,
    ) -> Result<Self, AuthError> {
        let config = Self {
            session_secret,
            cookie_secure,
            allowed_origins,
        };
        config.signer()?;
        config
            .csrf_policy()
            .map_err(|_| AuthError::InvalidOriginPolicy)?;
        Ok(config)
    }

    pub fn signer(&self) -> Result<session::SessionSigner, AuthError> {
        session::SessionSigner::new(self.session_secret.clone())
    }

    pub fn csrf_policy(&self) -> Result<csrf::CsrfPolicy, csrf::CsrfError> {
        csrf::CsrfPolicy::new(self.allowed_origins.iter().cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SecretString;

    #[test]
    fn role_round_trips_and_unknown_roles_fail() {
        assert_eq!(Role::parse("teacher"), Some(Role::Teacher));
        assert_eq!(Role::parse("superadmin"), Some(Role::Superadmin));
        assert_eq!(Role::parse("student"), None);
        assert_eq!(Role::Teacher.as_str(), "teacher");
    }

    #[test]
    fn debug_output_of_config_redacts_the_secret() {
        let config = AuthConfig {
            session_secret: SecretString::new("do-not-log-this-secret-value-123456"),
            cookie_secure: true,
            allowed_origins: vec!["https://exam.example.com".to_owned()],
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("do-not-log-this-secret-value-123456"));
        assert!(debug.contains("redacted"));
    }
}
