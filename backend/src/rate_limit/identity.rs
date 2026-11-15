//! Keyed bucket identities.
//!
//! Identities (client addresses, normalized usernames, exam ids, attempt ids)
//! are never stored. The database receives only a 32-byte HMAC-SHA256 digest
//! rendered as lowercase hex, keyed by a deployment secret and domain-separated
//! by scope. An observer with the database but not the key cannot reverse a
//! digest, and cannot build a rainbow table for the address space without the
//! key.
//!
//! This uses the existing `hmac` and `sha2` dependencies. No new crate is
//! required.

use std::fmt;

use hmac::{Hmac, Mac};
use sha2::Sha256;
use thiserror::Error;

use super::policy::RateLimitScope;

/// Minimum HMAC key length. Mirrors the session-secret floor.
pub const MIN_KEY_BYTES: usize = 32;

/// Stable digest domain. Changing it invalidates every existing bucket, so any
/// future change needs an explicit migration/rotation decision.
const DIGEST_DOMAIN: &[u8] = b"examshield/rate-limit/v1";

/// Stable fallback used when callers pass an empty address. This matches the
/// legacy in-memory key shape without storing the literal.
const UNKNOWN_ADDRESS: &str = "unknown";

type HmacSha256 = Hmac<Sha256>;

/// A rejected keying secret. The variant never contains the supplied value.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum RateLimitKeyError {
    #[error("rate-limit key must be at least {min} bytes")]
    TooShort { min: usize },
}

/// A canonical address plus optional resource for one scope.
///
/// The resource is a normalized username for login-user buckets, or an exam or
/// attempt identifier for student scopes. Callers should pass the same values
/// the authorization decision uses. Empty addresses canonicalize to a fixed
/// marker so they cannot collide with a real address string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimitIdentity<'a> {
    address: &'a str,
    resource: Option<&'a str>,
}

impl<'a> RateLimitIdentity<'a> {
    /// An identity with only a client address.
    pub const fn new(address: &'a str) -> Self {
        Self {
            address,
            resource: None,
        }
    }

    /// Adds a username, exam id, or attempt id for scoped buckets.
    pub const fn with_resource(mut self, resource: &'a str) -> Self {
        self.resource = Some(resource);
        self
    }

    /// The raw caller-supplied address. Only hashed, never persisted.
    pub const fn address(self) -> &'a str {
        self.address
    }

    /// The raw caller-supplied resource, if any.
    pub const fn resource(self) -> Option<&'a str> {
        self.resource
    }
}

/// HMAC-SHA256 bucket hasher. `Clone` clones the key bytes; `Debug` redacts
/// them so accidental tracing cannot leak the secret.
#[derive(Clone)]
pub struct RateLimitHasher {
    key: Vec<u8>,
}

impl RateLimitHasher {
    /// Builds a hasher from a deployment-keyed secret.
    pub fn new(key: &[u8]) -> Result<Self, RateLimitKeyError> {
        if key.len() < MIN_KEY_BYTES {
            return Err(RateLimitKeyError::TooShort { min: MIN_KEY_BYTES });
        }
        Ok(Self { key: key.to_vec() })
    }

    /// Computes the opaque, lowercase-hex bucket identity.
    ///
    /// Canonicalization:
    /// * address is trimmed; an empty address becomes a fixed marker;
    /// * login-usernames are trimmed and lowercased, matching account lookup;
    /// * each component is length-prefixed so concatenation cannot collide.
    pub fn bucket_hash(&self, scope: RateLimitScope, identity: RateLimitIdentity<'_>) -> String {
        let mut mac = HmacSha256::new_from_slice(&self.key)
            .expect("HMAC accepts keys of any non-empty length");
        mac.update(DIGEST_DOMAIN);
        mac.update(&[0]);
        update_component(&mut mac, scope.as_str().as_bytes());

        let address = match identity.address.trim() {
            "" => UNKNOWN_ADDRESS,
            address => address,
        };
        update_component(&mut mac, address.as_bytes());

        match identity.resource {
            Some(resource) if scope.normalizes_resource() => {
                mac.update(&[1]);
                update_component(&mut mac, resource.trim().to_lowercase().as_bytes());
            }
            Some(resource) => {
                mac.update(&[1]);
                update_component(&mut mac, resource.trim().as_bytes());
            }
            None => {
                mac.update(&[0]);
                update_component(&mut mac, &[]);
            }
        }

        hex_lower(&mac.finalize().into_bytes())
    }
}

impl fmt::Debug for RateLimitHasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RateLimitHasher")
            .field("key", &"[redacted]")
            .finish()
    }
}

fn update_component(mac: &mut HmacSha256, component: &[u8]) {
    mac.update(&(component.len() as u64).to_be_bytes());
    mac.update(component);
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing to a String cannot fail.
        let _ = write!(output, "{byte:02x}");
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digests_are_stable_distinct_and_lowercase_hex() {
        let hasher = RateLimitHasher::new(b"0123456789abcdef0123456789abcdef").expect("key");
        let identity = RateLimitIdentity::new("203.0.113.1").with_resource("Teacher");
        let first = hasher.bucket_hash(RateLimitScope::LoginByUsername, identity);
        let second = hasher.bucket_hash(RateLimitScope::LoginByUsername, identity);
        assert_eq!(first, second);
        assert_eq!(first.len(), 64);
        assert!(first
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));

        let other_scope = hasher.bucket_hash(RateLimitScope::LoginByAddress, identity);
        assert_ne!(first, other_scope);

        let other_key = RateLimitHasher::new(b"abcdef0123456789abcdef0123456789").expect("key");
        let other_key_hash = other_key.bucket_hash(RateLimitScope::LoginByUsername, identity);
        assert_ne!(first, other_key_hash);
    }

    #[test]
    fn configured_short_key_is_rejected() {
        assert_eq!(
            RateLimitHasher::new(b"short").expect_err("short key"),
            RateLimitKeyError::TooShort { min: MIN_KEY_BYTES }
        );
    }

    #[test]
    fn hasher_debug_does_not_reveal_the_key() {
        let hasher = RateLimitHasher::new(b"secret-key-material-0123456789abcdef").expect("key");
        let rendered = format!("{hasher:?}");
        assert!(!rendered.contains("secret-key-material"));
        assert!(rendered.contains("[redacted]"));
    }
}
