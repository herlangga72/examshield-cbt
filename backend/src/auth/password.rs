//! Argon2id password hashing and login credential verification.
//!
//! Parameters match the legacy service and current OWASP guidance:
//! Argon2id, 19 MiB memory, 2 iterations, 1 lane.

use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2, Params,
};

use crate::auth::{AccountDirectory, AuthError, SessionUser};

/// Argon2id memory cost in KiB (19 MiB), matching the legacy implementation.
pub const ARGON2_MEMORY_KIB: u32 = 19_456;
/// Argon2id iteration count.
pub const ARGON2_ITERATIONS: u32 = 2;
/// Argon2id parallelism.
pub const ARGON2_PARALLELISM: u32 = 1;

/// Minimum password length for newly created or changed accounts.
pub const MIN_PASSWORD_BYTES: usize = 8;
/// Maximum password length for newly created or changed accounts.
pub const MAX_PASSWORD_BYTES: usize = 200;
/// Login passwords above this bound are rejected before Argon2id work.
pub const MAX_LOGIN_PASSWORD_BYTES: usize = 1_024;
/// Login usernames above this bound are rejected before repository lookup.
pub const MAX_LOGIN_USERNAME_BYTES: usize = 128;

/// Valid Argon2id hash of an unknown password. Verifying against it keeps
/// unknown/inactive login attempts as expensive as real ones.
///
/// This is intentionally a hash, not a usable credential.
pub const DUMMY_PASSWORD_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$7rz19ae+PmtA/N0XqigRx4/jjahCSgKVFJZ9XdGvGCo$LIqsux74zHpxoelS86z4m6fWZylaXLll6lSXKAi3eog";

/// Account password policy failures, safe to return to an admin client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordPolicyError {
    TooShort,
    TooLong,
}

impl PasswordPolicyError {
    pub fn message(self) -> &'static str {
        match self {
            Self::TooShort => "Password minimal 8 karakter.",
            Self::TooLong => "Password maksimal 200 karakter.",
        }
    }
}

/// Result of a login credential check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginVerification {
    /// `Some` only for an active account with a valid password.
    pub user: Option<SessionUser>,
    /// True when the real account hash was not available and the dummy hash
    /// was used instead. Exposed for contract tests and audit metrics; it must
    /// never be returned to clients.
    pub used_dummy_hash: bool,
}

/// Normalizes a username exactly like the legacy service: trim, then lowercase.
pub fn normalize_username(username: &str) -> String {
    username.trim().to_lowercase()
}

/// Hashes a password with a fresh cryptographically random salt.
pub fn hash_password(password: &str) -> Result<String, AuthError> {
    let salt = SaltString::generate(&mut rand_core::OsRng);
    let params = Params::new(
        ARGON2_MEMORY_KIB,
        ARGON2_ITERATIONS,
        ARGON2_PARALLELISM,
        None,
    )
    .map_err(|_| AuthError::PasswordHash)?;
    let argon2 = Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);

    argon2
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| AuthError::PasswordHash)
}

/// Verifies a password against a stored PHC string.
///
/// Malformed or unsupported hashes return `false`; they never panic. Use this
/// for the dummy hash too so unknown-user paths perform real Argon2id work.
pub fn verify_password(hash: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Runs a verification against [`DUMMY_PASSWORD_HASH`] and discards the result.
pub fn dummy_verify(password: &str) {
    let _ = verify_password(DUMMY_PASSWORD_HASH, password);
}

/// Validates a password that will be stored for an account.
pub fn validate_new_password(password: &str) -> Result<(), PasswordPolicyError> {
    if password.len() < MIN_PASSWORD_BYTES {
        return Err(PasswordPolicyError::TooShort);
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(PasswordPolicyError::TooLong);
    }
    Ok(())
}

/// Checks login credentials against the account directory.
///
/// Unknown, inactive, empty-username, and oversized-input attempts all run a
/// dummy Argon2id verification before returning no user. Directory failures are
/// surfaced as a sanitized [`AuthError`] so the caller can return 500 without
/// leaking implementation details.
pub fn verify_login<D>(
    directory: &D,
    username: &str,
    password: &str,
) -> Result<LoginVerification, AuthError>
where
    D: AccountDirectory + ?Sized,
{
    let normalized = normalize_username(username);

    // Do not hash attacker-controlled multi-megabyte inputs. The input is
    // already invalid, so a fixed short dummy value is enough to keep the
    // response path comparable without linear work.
    if password.len() > MAX_LOGIN_PASSWORD_BYTES {
        dummy_verify("");
        return Ok(LoginVerification {
            user: None,
            used_dummy_hash: true,
        });
    }

    if normalized.is_empty() || normalized.len() > MAX_LOGIN_USERNAME_BYTES {
        dummy_verify(password);
        return Ok(LoginVerification {
            user: None,
            used_dummy_hash: true,
        });
    }

    let account = directory
        .find_by_username(&normalized)
        .map_err(|_| AuthError::DirectoryUnavailable)?;

    let Some(account) = account.filter(|account| account.active) else {
        dummy_verify(password);
        return Ok(LoginVerification {
            user: None,
            used_dummy_hash: true,
        });
    };

    if verify_password(&account.password_hash, password) {
        Ok(LoginVerification {
            user: Some(account.into_session_user()),
            used_dummy_hash: false,
        })
    } else {
        Ok(LoginVerification {
            user: None,
            used_dummy_hash: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn username_normalization_matches_legacy_behavior() {
        assert_eq!(normalize_username("  Contract-Guru "), "contract-guru");
        assert_eq!(normalize_username(""), "");
    }

    #[test]
    fn policy_bounds_are_inclusive() {
        assert_eq!(
            validate_new_password("1234567"),
            Err(PasswordPolicyError::TooShort)
        );
        assert_eq!(validate_new_password("12345678"), Ok(()));
        let exactly_max = "x".repeat(MAX_PASSWORD_BYTES);
        assert_eq!(validate_new_password(&exactly_max), Ok(()));
    }
}
