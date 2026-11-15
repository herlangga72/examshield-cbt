//! `__session` cookie construction and parsing.
//!
//! Attributes are preserved exactly from the documented contract:
//! `Path=/; HttpOnly; SameSite=Lax; Max-Age=43200`, with `Secure` in
//! production. A legacy `examshield_session` cookie is always deleted too.

use crate::auth::{COOKIE_NAME, LEGACY_COOKIE_NAME, SESSION_MAX_AGE_SECONDS};

/// Builds the `Set-Cookie` value for a freshly issued session token.
pub fn session_cookie_header(token: &str, secure: bool) -> String {
    let mut header = format!(
        "{COOKIE_NAME}={token}; Max-Age={SESSION_MAX_AGE_SECONDS}; Path=/; HttpOnly; SameSite=Lax"
    );
    if secure {
        header.push_str("; Secure");
    }
    header
}

/// Builds `Set-Cookie` values that remove the current and legacy cookies.
///
/// The order is stable: `__session` first, then `examshield_session`, so the
/// logout handler can append both headers verbatim.
pub fn cleared_session_cookie_headers(secure: bool) -> Vec<String> {
    let secure_suffix = if secure { "; Secure" } else { "" };
    vec![
        format!("{COOKIE_NAME}=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax{secure_suffix}"),
        format!("{LEGACY_COOKIE_NAME}=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax{secure_suffix}"),
    ]
}

/// Extracts one cookie value from a Cookie header.
///
/// Names are matched exactly, so `x__session` and `__session_extra` cannot be
/// confused with the real cookie. Surrounding whitespace and a single pair of
/// double quotes are removed.
pub fn parse_cookie<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    let mut found = None;
    for pair in header.split(';') {
        let Some((raw_name, raw_value)) = pair.split_once('=') else {
            continue;
        };
        if raw_name.trim() != name {
            continue;
        }
        // Ambiguous duplicate cookies are rejected rather than guessed at.
        // Browsers do not define which duplicate wins, and an attacker who can
        // set a sibling cookie could otherwise shadow the real session.
        if found.is_some() {
            return None;
        }

        let value = raw_value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .unwrap_or(value);
        found = Some(value);
    }
    found
}

/// Extracts the signed session token from a Cookie header, if present.
pub fn session_token_from_header(header: Option<&str>) -> Option<&str> {
    let header = header?;
    parse_cookie(header, COOKIE_NAME).filter(|value| !value.is_empty())
}

/// Extracts the legacy cookie value, used only to delete it.
pub fn legacy_token_from_header(header: Option<&str>) -> Option<&str> {
    let header = header?;
    parse_cookie(header, LEGACY_COOKIE_NAME).filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_and_quotes_are_tolerated() {
        let header = " a = 1 ; __session = \"value\" ";
        assert_eq!(parse_cookie(header, "a"), Some("1"));
        assert_eq!(parse_cookie(header, "__session"), Some("value"));
    }

    #[test]
    fn cookie_name_match_is_exact() {
        assert_eq!(parse_cookie("a__session=x", "__session"), None);
        assert_eq!(parse_cookie("__sessionx=x", "__session"), None);
    }

    #[test]
    fn duplicate_cookies_are_rejected() {
        assert_eq!(
            session_token_from_header(Some("__session=one; __session=two")),
            None
        );
    }
}
