//! Ed25519 (EdDSA) asymmetric JWT session tokens.
//!
//! Tokens are standard EdDSA JWTs:
//! `base64url(header).base64url(payload).base64url(Ed25519(header.payload))`.
//! The payload carries `sub` (account id), `username`, `role`, `sv` (session
//! version), `iat`, and `exp`.
//! Signatures are verified using the Ed25519 public key.
//!
//! Tokens are never trusted on their own: [`SessionSigner::resolve_session`]
//! reloads the account and re-checks `active` and `session_version` on every
//! authorized request, matching the legacy revocation behavior.

use std::{fmt, sync::Arc};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    auth::{
        cookie, AccountDirectory, AccountRecord, AuthError, Role, SessionUser,
        SESSION_MAX_AGE_SECONDS,
    },
    config::SecretString,
};

const JWT_HEADER_B64: &str = "eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCJ9";

/// Minimum accepted secret length. Production secrets come from Secret Manager
/// and must be high-entropy; this is only a hard floor, not a recommendation.
pub const MIN_SECRET_BYTES: usize = 32;

/// Allowed clock skew for tokens issued slightly in the future.
pub const FUTURE_SKEW_MS: i64 = 60_000;

const MAX_ACCOUNT_ID_BYTES: usize = 256;
const MAX_USERNAME_BYTES: usize = 256;
const MAX_TOKEN_BYTES: usize = 4_096;

#[derive(Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default)]
    typ: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct ClaimsWire {
    sub: String,
    username: String,
    role: String,
    sv: i64,
    iat: i64,
    exp: i64,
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

/// Signs and verifies Ed25519 (EdDSA) JWT session tokens.
#[derive(Clone)]
pub struct SessionSigner {
    key_pair: Arc<Ed25519KeyPair>,
}

impl fmt::Debug for SessionSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionSigner([redacted])")
    }
}

impl SessionSigner {
    /// Builds an Ed25519 signer from an explicit secret.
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

        let seed = Sha256::digest(bytes);
        let key_pair =
            Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| AuthError::SessionEncoding)?;
        Ok(Self {
            key_pair: Arc::new(key_pair),
        })
    }

    /// Issues an HS256 JWT for an account at the supplied Unix millisecond time.
    pub fn sign(&self, account: &AccountRecord, now_ms: i64) -> Result<String, AuthError> {
        let iat = now_ms.div_euclid(1_000);
        let wire = ClaimsWire {
            sub: account.id.clone(),
            username: account.username.clone(),
            role: account.role.as_str().to_owned(),
            sv: account.session_version,
            iat,
            exp: iat.saturating_add(SESSION_MAX_AGE_SECONDS),
        };
        let json = serde_json::to_vec(&wire).map_err(|_| AuthError::SessionEncoding)?;
        let payload = URL_SAFE_NO_PAD.encode(json);
        let signing_input = format!("{JWT_HEADER_B64}.{payload}");
        let signature = self.signature(signing_input.as_bytes());
        Ok(format!("{signing_input}.{signature}"))
    }

    /// Verifies an HS256 JWT signature, header, shape, and expiry. Returns `None`
    /// for any invalid token without distinguishing why (prevents oracle behavior).
    pub fn verify(&self, token: &str, now_ms: i64) -> Option<SessionClaims> {
        if token.len() > MAX_TOKEN_BYTES {
            return None;
        }
        let (signing_input, signature) = token.rsplit_once('.')?;
        let (header_b64, payload) = signing_input.split_once('.')?;
        if header_b64.is_empty() || payload.is_empty() || signature.is_empty() {
            return None;
        }

        let signature_bytes = URL_SAFE_NO_PAD.decode(signature).ok()?;
        let public_key = UnparsedPublicKey::new(&ED25519, self.key_pair.public_key().as_ref());
        public_key
            .verify(signing_input.as_bytes(), &signature_bytes)
            .ok()?;

        let header_json = URL_SAFE_NO_PAD.decode(header_b64).ok()?;
        let header: JwtHeader = serde_json::from_slice(&header_json).ok()?;
        if header.alg != "EdDSA" {
            return None;
        }
        if let Some(typ) = header.typ.as_deref() {
            if !typ.eq_ignore_ascii_case("JWT") {
                return None;
            }
        }

        let json = URL_SAFE_NO_PAD.decode(payload).ok()?;
        let wire: ClaimsWire = serde_json::from_slice(&json).ok()?;

        if wire.sub.is_empty()
            || wire.sub.len() > MAX_ACCOUNT_ID_BYTES
            || wire.username.is_empty()
            || wire.username.len() > MAX_USERNAME_BYTES
            || wire.sv < 0
            || wire.exp < wire.iat
        {
            return None;
        }
        let role = Role::parse(&wire.role)?;

        let issued_at_ms = wire.iat.saturating_mul(1_000);
        if issued_at_ms > now_ms.saturating_add(FUTURE_SKEW_MS) {
            return None;
        }
        if now_ms > wire.exp.saturating_mul(1_000) {
            return None;
        }

        Some(SessionClaims {
            id: wire.sub,
            username: wire.username,
            role,
            session_version: wire.sv,
            issued_at_ms,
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
        URL_SAFE_NO_PAD.encode(self.key_pair.sign(payload).as_ref())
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
        assert_eq!(token.split('.').count(), 3);
        assert!(signer().verify(&token, 2).is_some());
        assert!(signer()
            .verify(token.rsplit_once('.').expect("shape").0, 2)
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
