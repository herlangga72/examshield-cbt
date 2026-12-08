//! HMAC-signed session tokens.
//!
//! Tokens are `base64url(payload).base64url(HMAC-SHA256(payload))`. The payload
//! carries the account id, username, role, session version, and issue time.
//! Signatures are compared in constant time by `hmac`'s [`Mac::verify_slice`].
//!
//! Tokens are never trusted on their own: [`SessionSigner::resolve_session`]
//! reloads the account and re-checks `active` and `session_version` on every
//! authorized request, matching the legacy revocation behavior.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::{
    auth::{
        cookie, AccountDirectory, AccountRecord, AuthError, Role, SessionUser,
        SESSION_MAX_AGE_SECONDS,
    },
    config::SecretString,
};

type HmacSha256 = Hmac<Sha256>;

/// Minimum accepted secret length. Production secrets come from Secret Manager
/// and must be high-entropy; this is only a hard floor, not a recommendation.
pub const MIN_SECRET_BYTES: usize = 32;

/// Allowed clock skew for tokens issued slightly in the future.
pub const FUTURE_SKEW_MS: i64 = 60_000;

/// Default lifetime of a cached account validation in production.
///
/// The token itself still expires after [`SESSION_MAX_AGE_SECONDS`]; this cache
/// only avoids reloading the account on every request during a typical exam.
pub const SESSION_CACHE_TTL: Duration = Duration::from_secs(2 * 60 * 60);
/// Hard cap on cached sessions per process.
const MAX_CACHED_SESSIONS: usize = 10_000;

const MAX_ACCOUNT_ID_BYTES: usize = 256;
const MAX_USERNAME_BYTES: usize = 256;
const MAX_TOKEN_BYTES: usize = 4_096;

#[derive(Serialize, Deserialize)]
struct ClaimsWire {
    i: String,
    u: String,
    r: String,
    sv: i64,
    t: i64,
}

/// Verified token claims.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionClaims {
    pub id: String,
    pub username: String,
    pub role: Role,
    pub session_version: i64,
    pub issued_at_ms: i64,
}

/// Signs and verifies session tokens.
#[derive(Clone)]
pub struct SessionSigner {
    mac: HmacSha256,
    cache: Arc<RwLock<HashMap<(String, i64), CachedSession>>>,
    cache_ttl: Duration,
}

struct CachedSession {
    user: SessionUser,
    verified_at: Instant,
}

impl fmt::Debug for SessionSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionSigner([redacted])")
    }
}

impl SessionSigner {
    /// Builds a signer from an explicit secret.
    ///
    /// There is deliberately no default or development fallback. Callers must
    /// fail startup when the secret is absent.
    pub fn new(secret: SecretString) -> Result<Self, AuthError> {
        let bytes = secret.expose_secret().as_bytes();
        if bytes.is_empty() {
            return Err(AuthError::MissingSessionSecret);
        }
        if bytes.len() < MIN_SECRET_BYTES {
            return Err(AuthError::WeakSessionSecret {
                min: MIN_SECRET_BYTES,
            });
        }

        let mac = HmacSha256::new_from_slice(bytes).map_err(|_| AuthError::SessionEncoding)?;
        Ok(Self {
            mac,
            cache: Arc::new(RwLock::new(HashMap::new())),
            cache_ttl: Duration::ZERO,
        })
    }

    /// Enables the short-lived account validation cache.
    ///
    /// The production router sets this to [`SESSION_CACHE_TTL`]. Tests and
    /// callers that require immediate revocation leave it disabled.
    pub fn with_session_cache_ttl(mut self, ttl: Duration) -> Self {
        self.cache_ttl = ttl;
        self
    }

    /// Issues a token for an account at the supplied Unix millisecond time.
    pub fn sign(&self, account: &AccountRecord, now_ms: i64) -> Result<String, AuthError> {
        let wire = ClaimsWire {
            i: account.id.clone(),
            u: account.username.clone(),
            r: account.role.as_str().to_owned(),
            sv: account.session_version,
            t: now_ms,
        };
        let json = serde_json::to_vec(&wire).map_err(|_| AuthError::SessionEncoding)?;
        let payload = URL_SAFE_NO_PAD.encode(json);
        let signature = self.signature(payload.as_bytes());
        Ok(format!("{payload}.{signature}"))
    }

    /// Verifies signature, shape, and expiry. Returns `None` for any invalid
    /// token without distinguishing why (prevents oracle behavior).
    pub fn verify(&self, token: &str, now_ms: i64) -> Option<SessionClaims> {
        if token.len() > MAX_TOKEN_BYTES {
            return None;
        }
        let (payload, signature) = token.split_once('.')?;
        if payload.is_empty() || signature.is_empty() {
            return None;
        }

        let signature_bytes = URL_SAFE_NO_PAD.decode(signature).ok()?;
        let mut mac = self.mac.clone();
        mac.update(payload.as_bytes());
        // Constant-time comparison; also rejects wrong-length signatures.
        mac.verify_slice(&signature_bytes).ok()?;

        let json = URL_SAFE_NO_PAD.decode(payload).ok()?;
        let wire: ClaimsWire = serde_json::from_slice(&json).ok()?;

        if wire.i.is_empty()
            || wire.i.len() > MAX_ACCOUNT_ID_BYTES
            || wire.u.is_empty()
            || wire.u.len() > MAX_USERNAME_BYTES
            || wire.sv < 0
        {
            return None;
        }
        let role = Role::parse(&wire.r)?;

        if wire.t > now_ms.saturating_add(FUTURE_SKEW_MS) {
            return None;
        }
        let age_ms = now_ms.saturating_sub(wire.t);
        if age_ms > SESSION_MAX_AGE_SECONDS * 1_000 {
            return None;
        }

        Some(SessionClaims {
            id: wire.i,
            username: wire.u,
            role,
            session_version: wire.sv,
            issued_at_ms: wire.t,
        })
    }

    /// Verifies a token and reloads the account to enforce revocation.
    ///
    /// Returns `Ok(None)` for invalid/expired tokens, missing accounts,
    /// disabled accounts, and session-version mismatches. Repository failures
    /// return a sanitized error so the caller can fail closed with a 500.
    pub fn resolve_session<D>(
        &self,
        token: &str,
        now_ms: i64,
        directory: &D,
    ) -> Result<Option<SessionUser>, AuthError>
    where
        D: AccountDirectory + ?Sized,
    {
        let Some(claims) = self.verify(token, now_ms) else {
            return Ok(None);
        };

        if let Some(user) = self.cached_session(&claims.id, claims.session_version) {
            return Ok(Some(user));
        }

        let account = directory
            .find_by_id(&claims.id)
            .map_err(|_| AuthError::DirectoryUnavailable)?;

        let Some(account) = account else {
            return Ok(None);
        };
        if !account.active || account.session_version != claims.session_version {
            self.invalidate_account(&claims.id);
            return Ok(None);
        }

        let user = account.into_session_user();
        self.remember_session(&claims.id, claims.session_version, &user);
        Ok(Some(user))
    }

    /// Drops every cached validation for one account.
    ///
    /// Account mutations call this on the instance that served the write.
    /// Other instances converge when their two-hour cache entry expires.
    pub fn invalidate_account(&self, account_id: &str) {
        if self.cache_ttl.is_zero() {
            return;
        }
        let mut cache = self.cache.write().expect("session cache lock poisoned");
        cache.retain(|(id, _), _| id != account_id);
    }

    /// Convenience for HTTP layers: extracts `__session` from a Cookie header.
    pub fn resolve_cookie_session<D>(
        &self,
        cookie_header: Option<&str>,
        now_ms: i64,
        directory: &D,
    ) -> Result<Option<SessionUser>, AuthError>
    where
        D: AccountDirectory + ?Sized,
    {
        let Some(token) = cookie::session_token_from_header(cookie_header) else {
            return Ok(None);
        };
        self.resolve_session(token, now_ms, directory)
    }

    fn signature(&self, payload: &[u8]) -> String {
        let mut mac = self.mac.clone();
        mac.update(payload);
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    }

    pub(crate) fn cached_session(
        &self,
        account_id: &str,
        session_version: i64,
    ) -> Option<SessionUser> {
        if self.cache_ttl.is_zero() {
            return None;
        }
        let cache = self.cache.read().expect("session cache lock poisoned");
        let entry = cache.get(&(account_id.to_owned(), session_version))?;
        if entry.verified_at.elapsed() >= self.cache_ttl {
            return None;
        }
        Some(entry.user.clone())
    }

    pub(crate) fn remember_session(
        &self,
        account_id: &str,
        session_version: i64,
        user: &SessionUser,
    ) {
        if self.cache_ttl.is_zero() {
            return;
        }
        let mut cache = self.cache.write().expect("session cache lock poisoned");
        if cache.len() >= MAX_CACHED_SESSIONS {
            cache.retain(|_, entry| entry.verified_at.elapsed() < self.cache_ttl);
            if cache.len() >= MAX_CACHED_SESSIONS {
                cache.clear();
            }
        }
        cache.insert(
            (account_id.to_owned(), session_version),
            CachedSession {
                user: user.clone(),
                verified_at: Instant::now(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Role;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    };

    fn account() -> AccountRecord {
        AccountRecord {
            id: "acct-1".to_owned(),
            username: "guru".to_owned(),
            role: Role::Teacher,
            assigned_room: String::new(),
            active: true,
            session_version: 0,
            password_hash: String::new(),
        }
    }

    fn signer() -> SessionSigner {
        SessionSigner::new(SecretString::new("0123456789abcdef0123456789abcdef")).expect("secret")
    }

    struct CountingDirectory {
        account: Mutex<AccountRecord>,
        lookups: AtomicUsize,
    }

    impl CountingDirectory {
        fn new(account: AccountRecord) -> Self {
            Self {
                account: Mutex::new(account),
                lookups: AtomicUsize::new(0),
            }
        }

        fn set_active(&self, active: bool) {
            self.account.lock().expect("account lock").active = active;
        }
    }

    impl AccountDirectory for CountingDirectory {
        type Error = &'static str;

        fn find_by_username(&self, _username: &str) -> Result<Option<AccountRecord>, Self::Error> {
            Ok(None)
        }

        fn find_by_id(&self, id: &str) -> Result<Option<AccountRecord>, Self::Error> {
            self.lookups.fetch_add(1, Ordering::SeqCst);
            let account = self.account.lock().expect("account lock").clone();
            Ok((account.id == id).then_some(account))
        }
    }

    #[test]
    fn token_is_not_accepted_without_its_signature() {
        let token = signer().sign(&account(), 1).expect("sign");
        assert!(signer().verify(&token, 2).is_some());
        assert!(signer()
            .verify(token.split_once('.').expect("shape").0, 2)
            .is_none());
        assert!(signer()
            .verify(&"a".repeat(MAX_TOKEN_BYTES + 1), 2)
            .is_none());
    }

    #[test]
    fn signing_same_claims_is_deterministic_but_not_reversible() {
        let signer = signer();
        let first = signer.sign(&account(), 1_000).expect("sign");
        let second = signer.sign(&account(), 1_000).expect("sign");
        assert_eq!(first, second);
        assert!(!first.contains("guru"));
    }

    #[test]
    fn configured_cache_skips_reload_until_invalidated() {
        let signer = signer().with_session_cache_ttl(Duration::from_secs(7_200));
        let token = signer.sign(&account(), 1_000).expect("sign");
        let directory = CountingDirectory::new(account());

        let first = signer
            .resolve_session(&token, 1_001, &directory)
            .expect("resolve")
            .expect("session");
        assert_eq!(first.id, "acct-1");
        assert_eq!(directory.lookups.load(Ordering::SeqCst), 1);

        directory.set_active(false);
        let cached = signer
            .resolve_session(&token, 1_002, &directory)
            .expect("resolve")
            .expect("cached session");
        assert_eq!(cached.id, "acct-1");
        assert_eq!(
            directory.lookups.load(Ordering::SeqCst),
            1,
            "a cache hit must not reload the account"
        );

        signer.invalidate_account("acct-1");
        assert!(
            signer
                .resolve_session(&token, 1_003, &directory)
                .expect("resolve")
                .is_none(),
            "invalidation makes the disabled account fail closed"
        );
        assert_eq!(directory.lookups.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn zero_ttl_keeps_revocation_immediate() {
        let signer = signer();
        let token = signer.sign(&account(), 1_000).expect("sign");
        let directory = CountingDirectory::new(account());

        signer
            .resolve_session(&token, 1_001, &directory)
            .expect("resolve")
            .expect("session");
        directory.set_active(false);
        assert!(signer
            .resolve_session(&token, 1_002, &directory)
            .expect("resolve")
            .is_none());
        assert_eq!(directory.lookups.load(Ordering::SeqCst), 2);
    }
}
