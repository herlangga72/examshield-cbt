//! Same-origin validation for cookie-authenticated state-changing requests.
//!
//! `SameSite=Lax` already blocks the common cross-site POST cookie cases, but
//! it is defense in depth rather than a CSRF strategy. Every unsafe method must
//! present a configured `Origin`, or a `Referer` whose origin matches.
//!
//! Missing both headers is rejected: browser `fetch` sends `Origin` for unsafe
//! methods, and rejecting unknown clients is safer than accepting them.

use std::fmt;

use thiserror::Error;

/// CSRF validation failures. All map to a 403 response with a fixed message.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum CsrfError {
    #[error("at least one allowed origin is required")]
    NoAllowedOrigins,
    #[error("invalid allowed origin")]
    InvalidAllowedOrigin,
    #[error("cross-origin request rejected")]
    CrossOrigin,
    #[error("request origin is missing")]
    MissingOrigin,
}

impl CsrfError {
    pub fn status(self) -> u16 {
        403
    }

    pub fn message(self) -> &'static str {
        "Permintaan lintas asal ditolak."
    }

    pub fn code(self) -> &'static str {
        "csrf-rejected"
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Origin {
    scheme: Scheme,
    host: String,
    port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Scheme {
    Http,
    Https,
}

impl Scheme {
    fn parse(raw: &str) -> Option<Self> {
        match raw.to_ascii_lowercase().as_str() {
            "http" => Some(Self::Http),
            "https" => Some(Self::Https),
            _ => None,
        }
    }

    fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

impl fmt::Display for Scheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Http => "http",
            Self::Https => "https",
        })
    }
}

/// Allowlist of trusted browser origins.
#[derive(Clone, Debug)]
pub struct CsrfPolicy {
    allowed_origins: Vec<Origin>,
}

impl CsrfPolicy {
    /// Builds a policy from explicit origins such as `https://exam.example.com`.
    ///
    /// Fails closed on an empty list, missing scheme, path/query, userinfo, or
    /// non-HTTP(S) scheme. Values are normalized for case and default ports.
    pub fn new<I, S>(origins: I) -> Result<Self, CsrfError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut allowed_origins = Vec::new();
        for raw in origins {
            let origin = parse_origin(raw.as_ref()).ok_or(CsrfError::InvalidAllowedOrigin)?;
            if !allowed_origins.contains(&origin) {
                allowed_origins.push(origin);
            }
        }

        if allowed_origins.is_empty() {
            return Err(CsrfError::NoAllowedOrigins);
        }
        Ok(Self { allowed_origins })
    }

    /// Validates one request. Safe methods are always allowed.
    pub fn check(
        &self,
        method: &str,
        origin: Option<&str>,
        referer: Option<&str>,
        sec_fetch_site: Option<&str>,
    ) -> Result<(), CsrfError> {
        if is_safe_method(method) {
            return Ok(());
        }

        if sec_fetch_site
            .map(|value| value.trim().eq_ignore_ascii_case("cross-site"))
            .unwrap_or(false)
        {
            return Err(CsrfError::CrossOrigin);
        }

        if let Some(origin) = origin {
            return if self.allows_origin(origin) {
                Ok(())
            } else {
                Err(CsrfError::CrossOrigin)
            };
        }

        if let Some(referer) = referer {
            let Some(origin) = parse_referer_origin(referer) else {
                return Err(CsrfError::CrossOrigin);
            };
            return if self.allowed_origins.contains(&origin) {
                Ok(())
            } else {
                Err(CsrfError::CrossOrigin)
            };
        }

        Err(CsrfError::MissingOrigin)
    }

    /// True when `raw` is an exact configured origin after normalization.
    pub fn allows_origin(&self, raw: &str) -> bool {
        parse_origin(raw)
            .map(|origin| self.allowed_origins.contains(&origin))
            .unwrap_or(false)
    }
}

fn is_safe_method(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "GET" | "HEAD" | "OPTIONS" | "TRACE"
    )
}

fn parse_origin(raw: &str) -> Option<Origin> {
    let raw = raw.trim();
    let (scheme, rest) = raw.split_once("://")?;
    let scheme = Scheme::parse(scheme)?;

    // An Origin header must be scheme + authority only.
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.len() != rest.len() {
        return None;
    }
    parse_authority(scheme, authority)
}

fn parse_referer_origin(raw: &str) -> Option<Origin> {
    let raw = raw.trim();
    let (scheme, rest) = raw.split_once("://")?;
    let scheme = Scheme::parse(scheme)?;
    let authority = rest.split(['/', '?', '#']).next()?;
    parse_authority(scheme, authority)
}

fn parse_authority(scheme: Scheme, authority: &str) -> Option<Origin> {
    if authority.is_empty()
        || authority.contains('@')
        || authority
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
        || authority.contains('\\')
    {
        return None;
    }

    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        // Bracketed IPv6 literal. Keep the brackets in the normalized host so
        // it cannot collide with a DNS name.
        let close = rest.find(']')?;
        let inner = &rest[..close];
        if inner.is_empty() || inner.contains(']') {
            return None;
        }
        let after = &rest[close + 1..];
        let host = format!("[{}]", inner.to_ascii_lowercase());
        let port = if after.is_empty() {
            scheme.default_port()
        } else {
            let raw_port = after.strip_prefix(':')?;
            parse_port(raw_port)?
        };
        (host, port)
    } else {
        if authority.matches(':').count() > 1 {
            return None;
        }
        match authority.split_once(':') {
            Some((host, raw_port)) => (host.to_owned(), parse_port(raw_port)?),
            None => (authority.to_owned(), scheme.default_port()),
        }
    };

    let host = host.to_ascii_lowercase();
    if host.is_empty() || host == "null" || host.starts_with('.') || host.ends_with('.') {
        return None;
    }

    Some(Origin { scheme, host, port })
}

fn parse_port(raw: &str) -> Option<u16> {
    if raw.is_empty() {
        return None;
    }
    let port: u16 = raw.parse().ok()?;
    (port != 0).then_some(port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_ports_and_case_are_normalized() {
        assert!(parse_origin("HTTPS://Example.COM:443").is_some());
        assert_eq!(
            parse_origin("https://example.com"),
            parse_origin("HTTPS://example.com:443")
        );
        assert_eq!(
            parse_origin("http://example.com"),
            parse_origin("http://example.com:80")
        );
    }

    #[test]
    fn ipv6_origins_parse() {
        let origin = parse_origin("https://[2001:DB8::1]:8443").expect("ipv6");
        assert_eq!(origin.host, "[2001:db8::1]");
        assert_eq!(origin.port, 8443);
        assert!(parse_origin("https://[2001:db8::1").is_none());
        assert!(parse_origin("https://2001:db8::1").is_none());
    }

    #[test]
    fn unsafe_methods_with_no_headers_are_rejected() {
        let policy = CsrfPolicy::new(["https://exam.example.com"]).expect("policy");
        assert_eq!(
            policy.check("POST", None, None, None),
            Err(CsrfError::MissingOrigin)
        );
    }

    #[test]
    fn referer_without_path_still_parses_an_origin() {
        let policy = CsrfPolicy::new(["https://exam.example.com"]).expect("policy");
        assert!(policy
            .check("POST", None, Some("https://exam.example.com"), None)
            .is_ok());
    }
}
