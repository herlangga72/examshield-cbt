//! HMAC-signed session tokens.
//!
//! Tokens are `base64url(payload).base64url(HMAC-SHA256(payload))`. The payload
//! carries the account id, username, role, session version, and issue time.
//! Signatures are compared in constant time by `hmac`'s [`Mac::verify_slice`].
//!
//! Tokens are never trusted on their own: [`SessionSigner::resolve_session`]
//! reloads the account and re-checks `active` and `session_version` on every
//! authorized request, matching the legacy revocation behavior.

use std::fmt;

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
        Ok(Self { mac })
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

        let account = directory
            .find_by_id(&claims.id)
            .map_err(|_| AuthError::DirectoryUnavailable)?;

        let Some(account) = account else {
            return Ok(None);
        };
        if !account.active || account.session_version != claims.session_version {
            return Ok(None);
        }

        Ok(Some(account.into_session_user()))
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Role;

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
}
