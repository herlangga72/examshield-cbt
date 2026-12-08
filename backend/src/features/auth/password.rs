//! Argon2id password hashing and login credential verification.
//!
//! Parameters match the legacy service and current OWASP guidance:
//! Argon2id, 19 MiB memory, 2 iterations, 1 lane.
//!
//! Legacy Firestore accounts store the same PHC string format in their
//! `passwordHash` field, produced by Node's `argon2` package or Bun's
//! `Bun.password`. Verification therefore accepts only Argon2id version 19
//! PHC strings, uses the parameters carried by the stored hash, and reports a
//! replacement hash when those parameters are weaker than the current policy.
//! There is no plaintext, unknown-algorithm, or digest comparison fallback.

use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2, Params,
};
use tokio::sync::Semaphore;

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
/// Upper bound on a stored hash we are willing to parse and execute.
const MAX_PASSWORD_HASH_BYTES: usize = 512;
/// PHC version produced by the legacy Node and Bun Argon2id implementations.
const ARGON2_PHC_VERSION: u32 = 19;
/// Output length produced by the current policy and the legacy service.
const ARGON2_OUTPUT_BYTES: usize = 32;
/// Highest memory cost accepted from a stored hash. A corrupt or hostile row
/// must not turn one login into an unbounded allocation.
const MAX_LEGACY_MEMORY_KIB: u32 = 262_144; // 256 MiB
/// Highest iteration count accepted from a stored hash.
const MAX_LEGACY_ITERATIONS: u32 = 64;
/// Highest parallelism accepted from a stored hash.
const MAX_LEGACY_PARALLELISM: u32 = 8;

/// Maximum concurrent Argon2id operations in one process.
///
/// Each verification allocates about 19 MiB. A Cloud Run instance at the
/// configured memory limit would be killed if every request hashed at once, so
/// password work is bounded independently of the request concurrency limit.
pub const MAX_CONCURRENT_PASSWORD_HASHES: usize = 8;

static PASSWORD_HASH_PERMITS: Semaphore = Semaphore::const_new(MAX_CONCURRENT_PASSWORD_HASHES);

/// Runs an Argon2 operation on the blocking pool while holding one of the
/// bounded password-work permits.
///
/// The permit is acquired before a blocking thread is scheduled, so queued
/// logins do not reserve memory they cannot use yet.
pub async fn bounded_blocking<F, T>(work: F) -> Result<T, tokio::task::JoinError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let permit = PASSWORD_HASH_PERMITS
        .acquire()
        .await
        .expect("password hash semaphore is never closed");
    let result = tokio::task::spawn_blocking(work).await;
    drop(permit);
    result
}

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
    /// A freshly salted replacement hash when the verified stored hash used
    /// weaker parameters than the current policy. The caller must persist it
    /// only after the login succeeds, and must not expose it to clients.
    pub password_upgrade: Option<String>,
}

/// Result of a password verification that may also propose an upgrade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasswordVerification {
    /// Whether the stored hash matched the supplied password.
    pub verified: bool,
    /// True when the verified hash is weaker than the current policy.
    pub rehash_required: bool,
    /// Fresh Argon2id hash to persist. `None` unless the password verified and
    /// a rehash was required and successful.
    pub upgraded_hash: Option<String>,
}

impl PasswordVerification {
    fn failed() -> Self {
        Self {
            verified: false,
            rehash_required: false,
            upgraded_hash: None,
        }
    }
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
/// Only Argon2id version 19 hashes with bounded parameters are accepted.
/// Malformed, plaintext, other Argon2 variants, and excessive parameter sets
/// return `false`; they never panic. Use this for the dummy hash too so
/// unknown-user paths perform real Argon2id work.
pub fn verify_password(hash: &str, password: &str) -> bool {
    let Some((parsed, _)) = parse_supported_argon2id_hash(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Returns true when a stored Argon2id hash should be replaced after a
/// successful login because its parameters are weaker than the current
/// policy. Stronger-than-policy hashes are never downgraded.
pub fn password_needs_rehash(hash: &str) -> bool {
    let Some((parsed, params)) = parse_supported_argon2id_hash(hash) else {
        return false;
    };
    let output_len = parsed.hash.as_ref().map_or(0, |output| output.len());

    output_len < ARGON2_OUTPUT_BYTES
        || params.m_cost() < ARGON2_MEMORY_KIB
        || params.t_cost() < ARGON2_ITERATIONS
}

/// Verifies a password and, when the stored hash is weaker than the current
/// policy, produces a fresh hash with the current parameters.
///
/// A failed verification never returns an upgrade hash. The caller is
/// responsible for persisting [`PasswordVerification::upgraded_hash`] and for
/// invalidating other sessions when the account contract requires it.
pub fn verify_password_and_upgrade(hash: &str, password: &str) -> PasswordVerification {
    let Some((parsed, _)) = parse_supported_argon2id_hash(hash) else {
        return PasswordVerification::failed();
    };
    if Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_err()
    {
        return PasswordVerification::failed();
    }

    let rehash_required = password_needs_rehash(hash);
    let upgraded_hash = if rehash_required {
        hash_password(password).ok()
    } else {
        None
    };
    PasswordVerification {
        verified: true,
        rehash_required,
        upgraded_hash,
    }
}

/// Parses only the hash family the legacy service produced and bounds its
/// parameters before any Argon2 work starts.
fn parse_supported_argon2id_hash(hash: &str) -> Option<(PasswordHash<'_>, Params)> {
    if hash.len() > MAX_PASSWORD_HASH_BYTES {
        return None;
    }
    let parsed = PasswordHash::new(hash).ok()?;
    if parsed.algorithm.as_str() != "argon2id" {
        return None;
    }
    if parsed.version != Some(ARGON2_PHC_VERSION) {
        return None;
    }
    if parsed.salt.is_none() || parsed.hash.is_none() {
        return None;
    }

    let params = Params::try_from(&parsed).ok()?;
    if params.m_cost() > MAX_LEGACY_MEMORY_KIB
        || params.t_cost() > MAX_LEGACY_ITERATIONS
        || params.p_cost() > MAX_LEGACY_PARALLELISM
    {
        return None;
    }
    Some((parsed, params))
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
            password_upgrade: None,
        });
    }

    if normalized.is_empty() || normalized.len() > MAX_LOGIN_USERNAME_BYTES {
        dummy_verify(password);
        return Ok(LoginVerification {
            user: None,
            used_dummy_hash: true,
            password_upgrade: None,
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
            password_upgrade: None,
        });
    };

    let verification = verify_password_and_upgrade(&account.password_hash, password);
    if verification.verified {
        Ok(LoginVerification {
            user: Some(account.into_session_user()),
            used_dummy_hash: false,
            password_upgrade: verification.upgraded_hash,
        })
    } else {
        Ok(LoginVerification {
            user: None,
            used_dummy_hash: false,
            password_upgrade: None,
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

    #[tokio::test]
    async fn bounded_blocking_never_exceeds_the_permit_count() {
        use std::{
            sync::{
                atomic::{AtomicUsize, Ordering},
                Arc,
            },
            time::Duration,
        };

        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..(MAX_CONCURRENT_PASSWORD_HASHES * 2) {
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            tasks.push(tokio::spawn(async move {
                bounded_blocking(move || {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(20));
                    active.fetch_sub(1, Ordering::SeqCst);
                    1_usize
                })
                .await
                .expect("blocking task joins")
            }));
        }

        for task in tasks {
            assert_eq!(task.await.expect("task joins"), 1);
        }
        assert!(peak.load(Ordering::SeqCst) <= MAX_CONCURRENT_PASSWORD_HASHES);
    }
}
