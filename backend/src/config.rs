//! Configuration for the ExamShield Rust service.
//!
//! Secrets are wrapped in [`SecretString`] so accidental `Debug` output cannot
//! leak them into logs. Values are only readable through `expose_secret`.

use std::{collections::HashMap, fmt, net::IpAddr, path::PathBuf, str::FromStr, time::Duration};

use thiserror::Error;

const DEFAULT_PORT: u16 = 8080;
const DEFAULT_BODY_LIMIT_BYTES: usize = 1024 * 1024;
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Hard floor for the HMAC signing secret. Mirrors `auth::session::MIN_SECRET_BYTES`
/// without making the configuration layer depend on the auth module.
pub const MIN_SESSION_SECRET_BYTES: usize = 32;

/// A configuration value that must never appear in logs or error output.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Explicit access for the component that must use the secret.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// A parsed trusted-proxy network.
///
/// Only explicitly configured proxies may supply `X-Forwarded-For`. A malformed
/// value fails configuration parsing instead of silently trusting everyone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpNet {
    V4 { base: u32, mask: u32 },
    V6 { base: u128, mask: u128 },
}

impl IpNet {
    pub fn contains(self, address: IpAddr) -> bool {
        match (self, normalize_ip(address)) {
            (Self::V4 { base, mask }, IpAddr::V4(address)) => (u32::from(address) & mask) == base,
            (Self::V6 { base, mask }, IpAddr::V6(address)) => (u128::from(address) & mask) == base,
            _ => false,
        }
    }

    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(ConfigError::invalid(
                "TRUSTED_PROXY_CIDRS",
                "must contain IP addresses or CIDR ranges",
            ));
        }
        match raw.split_once('/') {
            Some((address, prefix)) => {
                let address: IpAddr = address.trim().parse().map_err(|_| {
                    ConfigError::invalid("TRUSTED_PROXY_CIDRS", "invalid IP address")
                })?;
                let prefix: u8 = prefix.trim().parse().map_err(|_| {
                    ConfigError::invalid("TRUSTED_PROXY_CIDRS", "invalid CIDR prefix")
                })?;
                match normalize_ip(address) {
                    IpAddr::V4(address) => {
                        if prefix > 32 {
                            return Err(ConfigError::invalid(
                                "TRUSTED_PROXY_CIDRS",
                                "IPv4 CIDR prefix must be 0-32",
                            ));
                        }
                        let mask = if prefix == 0 {
                            0
                        } else {
                            u32::MAX << (32 - u32::from(prefix))
                        };
                        Ok(Self::V4 {
                            base: u32::from(address) & mask,
                            mask,
                        })
                    }
                    IpAddr::V6(address) => {
                        if prefix > 128 {
                            return Err(ConfigError::invalid(
                                "TRUSTED_PROXY_CIDRS",
                                "IPv6 CIDR prefix must be 0-128",
                            ));
                        }
                        let mask = if prefix == 0 {
                            0
                        } else {
                            u128::MAX << (128 - u32::from(prefix))
                        };
                        Ok(Self::V6 {
                            base: u128::from(address) & mask,
                            mask,
                        })
                    }
                }
            }
            None => {
                match normalize_ip(raw.parse().map_err(|_| {
                    ConfigError::invalid("TRUSTED_PROXY_CIDRS", "invalid IP address")
                })?) {
                    IpAddr::V4(address) => Ok(Self::V4 {
                        base: u32::from(address),
                        mask: u32::MAX,
                    }),
                    IpAddr::V6(address) => Ok(Self::V6 {
                        base: u128::from(address),
                        mask: u128::MAX,
                    }),
                }
            }
        }
    }
}

/// Collapses IPv4-mapped IPv6 addresses so a trusted IPv4 CIDR also matches a
/// peer that the socket layer reports as `::ffff:a.b.c.d`.
fn normalize_ip(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(address) => match address.to_ipv4_mapped() {
            Some(address) => IpAddr::V4(address),
            None => IpAddr::V6(address),
        },
        address => address,
    }
}

impl IpNet {
    fn matches_normalized(self, address: IpAddr) -> bool {
        match (self, address) {
            (Self::V4 { base, mask }, IpAddr::V4(address)) => (u32::from(address) & mask) == base,
            (Self::V6 { base, mask }, IpAddr::V6(address)) => (u128::from(address) & mask) == base,
            _ => false,
        }
    }
}

impl Config {
    /// True when `address` is configured as trusted infrastructure.
    pub fn is_trusted_proxy(&self, address: IpAddr) -> bool {
        let address = normalize_ip(address);
        self.trusted_proxies
            .iter()
            .any(|network| network.matches_normalized(address))
    }
}

fn parse_bool(name: &'static str, raw: &str) -> Result<bool, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(ConfigError::invalid(name, "expected true or false")),
    }
}

/// Runtime configuration resolved from the process environment.
///
/// `turso_*` fields are optional in this shell phase. They are read and
/// validated so later tasks can fail closed instead of inventing fallbacks.
#[derive(Clone, Debug)]
pub struct Config {
    pub port: u16,
    pub static_dir: PathBuf,
    pub body_limit_bytes: usize,
    pub request_timeout: Duration,
    pub turso_database_url: Option<String>,
    pub turso_auth_token: Option<SecretString>,
    /// HMAC signing secret. Required before the service will serve.
    pub session_secret: Option<SecretString>,
    /// `Secure` attribute on the session cookie. Production must use `true`.
    pub cookie_secure: bool,
    /// Exact browser origins allowed to perform cookie-authenticated mutations.
    pub allowed_origins: Vec<String>,
    /// Immediate peers permitted to supply `X-Forwarded-For`.
    pub trusted_proxies: Vec<IpNet>,
    /// Optional supervisor exit PIN. Never logged or serialized.
    pub exit_pin: Option<SecretString>,
    /// Legacy fallback Google Form URL used when the settings row is empty.
    pub google_form_url: String,
    /// True when `APP_ENV`/`NODE_ENV`/`ENVIRONMENT` names production.
    pub production: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            static_dir: PathBuf::from("build"),
            body_limit_bytes: DEFAULT_BODY_LIMIT_BYTES,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            turso_database_url: None,
            turso_auth_token: None,
            session_secret: None,
            cookie_secure: true,
            allowed_origins: Vec::new(),
            trusted_proxies: Vec::new(),
            exit_pin: None,
            google_form_url: String::new(),
            production: false,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("invalid value for {name}: {reason}")]
    Invalid {
        name: &'static str,
        reason: &'static str,
    },
    #[error("TURSO_AUTH_TOKEN is set but TURSO_DATABASE_URL is missing")]
    TokenWithoutUrl,
    #[error("TURSO_DATABASE_URL is set but TURSO_AUTH_TOKEN is missing")]
    UrlWithoutToken,
    #[error("SESSION_SECRET is required")]
    MissingSessionSecret,
    #[error("SESSION_SECRET must be at least {min} bytes")]
    WeakSessionSecret { min: usize },
    #[error("ALLOWED_ORIGIN or PUBLIC_ORIGIN is required")]
    MissingAllowedOrigins,
    #[error("COOKIE_SECURE must be true in production")]
    InsecureCookieInProduction,
    #[error("TURSO_DATABASE_URL and TURSO_AUTH_TOKEN are required to serve")]
    MissingDatabase,
    #[error("EXIT_PIN is required to serve")]
    MissingExitPin,
}

impl ConfigError {
    fn invalid(name: &'static str, reason: &'static str) -> Self {
        Self::Invalid { name, reason }
    }
}

impl Config {
    /// Reads configuration from the real process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        let vars: Vec<(String, String)> = std::env::vars().collect();
        Self::from_env_map(
            vars.iter()
                .map(|(key, value)| (key.as_str(), value.as_str())),
        )
    }

    /// Testable environment parsing. Values are never included in errors.
    pub fn from_env_map<'a, I>(vars: I) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let vars: HashMap<&str, &str> = vars.into_iter().collect();
        let mut config = Self::default();

        if let Some(raw) = vars.get("PORT") {
            let port = u16::from_str(raw.trim()).map_err(|_| {
                ConfigError::invalid("PORT", "expected a port number from 1 to 65535")
            })?;
            if port == 0 {
                return Err(ConfigError::invalid(
                    "PORT",
                    "expected a port number from 1 to 65535",
                ));
            }
            config.port = port;
        }

        if let Some(raw) = vars.get("STATIC_DIR") {
            let value = raw.trim();
            if value.is_empty() {
                return Err(ConfigError::invalid("STATIC_DIR", "must not be empty"));
            }
            config.static_dir = PathBuf::from(value);
        }

        if let Some(raw) = vars.get("MAX_BODY_BYTES") {
            let limit = usize::from_str(raw.trim()).map_err(|_| {
                ConfigError::invalid("MAX_BODY_BYTES", "expected a positive byte count")
            })?;
            if limit == 0 {
                return Err(ConfigError::invalid(
                    "MAX_BODY_BYTES",
                    "expected a positive byte count",
                ));
            }
            config.body_limit_bytes = limit;
        }

        if let Some(raw) = vars.get("REQUEST_TIMEOUT_SECS") {
            let seconds = u64::from_str(raw.trim()).map_err(|_| {
                ConfigError::invalid("REQUEST_TIMEOUT_SECS", "expected a positive integer")
            })?;
            if seconds == 0 {
                return Err(ConfigError::invalid(
                    "REQUEST_TIMEOUT_SECS",
                    "expected a positive integer",
                ));
            }
            config.request_timeout = Duration::from_secs(seconds);
        }

        let database_url = vars
            .get("TURSO_DATABASE_URL")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let auth_token = vars
            .get("TURSO_AUTH_TOKEN")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_owned);

        match (database_url, auth_token) {
            (Some(url), Some(token)) => {
                config.turso_database_url = Some(url);
                config.turso_auth_token = Some(SecretString::new(token));
            }
            (None, Some(_)) => return Err(ConfigError::TokenWithoutUrl),
            (Some(_), None) => return Err(ConfigError::UrlWithoutToken),
            (None, None) => {}
        }

        config.production = vars
            .get("APP_ENV")
            .or_else(|| vars.get("NODE_ENV"))
            .or_else(|| vars.get("ENVIRONMENT"))
            .map(|value| {
                matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "production" | "prod"
                )
            })
            .unwrap_or(false);

        if let Some(raw) = vars.get("SESSION_SECRET") {
            let secret = raw.trim();
            if secret.is_empty() {
                return Err(ConfigError::MissingSessionSecret);
            }
            if secret.len() < MIN_SESSION_SECRET_BYTES {
                return Err(ConfigError::WeakSessionSecret {
                    min: MIN_SESSION_SECRET_BYTES,
                });
            }
            config.session_secret = Some(SecretString::new(secret.to_owned()));
        }

        if let Some(raw) = vars.get("COOKIE_SECURE") {
            config.cookie_secure = parse_bool("COOKIE_SECURE", raw)?;
        }

        if let Some(raw) = vars
            .get("ALLOWED_ORIGIN")
            .or_else(|| vars.get("PUBLIC_ORIGIN"))
        {
            let mut origins = Vec::new();
            for origin in raw.split(',') {
                let origin = origin.trim();
                if origin.is_empty() {
                    return Err(ConfigError::invalid(
                        "ALLOWED_ORIGIN",
                        "must not contain empty origins",
                    ));
                }
                if !origins.iter().any(|existing| existing == origin) {
                    origins.push(origin.to_owned());
                }
            }
            if origins.is_empty() {
                return Err(ConfigError::MissingAllowedOrigins);
            }
            config.allowed_origins = origins;
        }

        if let Some(raw) = vars
            .get("TRUSTED_PROXY_CIDRS")
            .or_else(|| vars.get("TRUSTED_PROXIES"))
        {
            let mut proxies = Vec::new();
            for entry in raw.split(',') {
                proxies.push(IpNet::parse(entry)?);
            }
            config.trusted_proxies = proxies;
        }

        if let Some(raw) = vars.get("EXIT_PIN") {
            let pin = raw.trim();
            if pin.is_empty() {
                return Err(ConfigError::invalid("EXIT_PIN", "must not be empty"));
            }
            config.exit_pin = Some(SecretString::new(pin.to_owned()));
        }

        if let Some(raw) = vars.get("GOOGLE_FORM_URL") {
            config.google_form_url = raw.trim().to_owned();
        }

        Ok(config)
    }

    /// Fail-closed checks required before the HTTP service starts.
    ///
    /// This is deliberately stricter than parsing: tests and tooling can build
    /// a [`Config`] without deployment secrets, but serving always needs a
    /// session secret, at least one allowed origin, and a remote database.
    pub fn validate_for_serve(&self) -> Result<(), ConfigError> {
        let Some(secret) = &self.session_secret else {
            return Err(ConfigError::MissingSessionSecret);
        };
        if secret.expose_secret().len() < MIN_SESSION_SECRET_BYTES {
            return Err(ConfigError::WeakSessionSecret {
                min: MIN_SESSION_SECRET_BYTES,
            });
        }
        if self.allowed_origins.is_empty() {
            return Err(ConfigError::MissingAllowedOrigins);
        }
        if self.production && !self.cookie_secure {
            return Err(ConfigError::InsecureCookieInProduction);
        }
        if self.exit_pin.is_none() {
            return Err(ConfigError::MissingExitPin);
        }
        match (&self.turso_database_url, &self.turso_auth_token) {
            (Some(_), Some(_)) => {}
            _ => return Err(ConfigError::MissingDatabase),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_string_is_redacted_in_debug() {
        let secret = SecretString::from("do-not-print");
        assert_eq!(format!("{secret:?}"), "[redacted]");
        assert_eq!(secret.expose_secret(), "do-not-print");
    }

    #[test]
    fn port_zero_is_rejected_without_echoing_the_value() {
        let error = Config::from_env_map([("PORT", "0")]).expect_err("port zero");
        assert_eq!(
            error,
            ConfigError::invalid("PORT", "expected a port number from 1 to 65535")
        );
    }

    #[test]
    fn url_without_token_fails_closed() {
        let error = Config::from_env_map([("TURSO_DATABASE_URL", "libsql://example.turso.io")])
            .expect_err("url without token");
        assert_eq!(error, ConfigError::UrlWithoutToken);
        assert!(!error.to_string().contains("example.turso.io"));
    }

    #[test]
    fn serving_requires_secret_origins_and_database() {
        let error = Config::default()
            .validate_for_serve()
            .expect_err("missing secret");
        assert_eq!(error, ConfigError::MissingSessionSecret);

        let mut config = Config {
            session_secret: Some(SecretString::new("0123456789abcdef0123456789abcdef")),
            allowed_origins: vec!["https://exam.example.com".to_owned()],
            ..Config::default()
        };
        assert_eq!(
            config.validate_for_serve().expect_err("missing exit pin"),
            ConfigError::MissingExitPin
        );
        config.exit_pin = Some(SecretString::new("Guru-Exit-2468"));
        assert_eq!(
            config.validate_for_serve().expect_err("missing database"),
            ConfigError::MissingDatabase
        );

        config.turso_database_url = Some("libsql://example.turso.io".to_owned());
        config.turso_auth_token = Some(SecretString::new("token"));
        config
            .validate_for_serve()
            .expect("valid deployment config");
    }

    #[test]
    fn production_rejects_insecure_cookie_flag() {
        let config = Config {
            production: true,
            cookie_secure: false,
            session_secret: Some(SecretString::new("0123456789abcdef0123456789abcdef")),
            allowed_origins: vec!["https://exam.example.com".to_owned()],
            exit_pin: Some(SecretString::new("Guru-Exit-2468")),
            turso_database_url: Some("libsql://example.turso.io".to_owned()),
            turso_auth_token: Some(SecretString::new("token")),
            ..Config::default()
        };
        assert_eq!(
            config.validate_for_serve().expect_err("insecure cookie"),
            ConfigError::InsecureCookieInProduction
        );
    }

    #[test]
    fn weak_or_empty_session_secret_is_rejected_without_echoing_it() {
        let error =
            Config::from_env_map([("SESSION_SECRET", "short-secret")]).expect_err("weak secret");
        assert_eq!(
            error,
            ConfigError::WeakSessionSecret {
                min: MIN_SESSION_SECRET_BYTES
            }
        );
        assert!(!error.to_string().contains("short-secret"));
    }

    #[test]
    fn trusted_proxy_networks_match_exact_and_cidr_ranges() {
        let network = IpNet::parse("10.0.0.0/8").expect("cidr");
        assert!(network.contains("10.20.30.40".parse().expect("ip")));
        assert!(!network.contains("11.0.0.1".parse().expect("ip")));

        let single = IpNet::parse("203.0.113.9").expect("single");
        assert!(single.contains("203.0.113.9".parse().expect("ip")));
        assert!(!single.contains("203.0.113.10".parse().expect("ip")));
        assert!(IpNet::parse("not-an-ip").is_err());
    }

    #[test]
    fn config_debug_redacts_session_and_exit_secrets() {
        let config = Config {
            session_secret: Some(SecretString::new("session-secret-value-keep-private")),
            exit_pin: Some(SecretString::new("exit-pin-keep-private")),
            ..Config::default()
        };
        let rendered = format!("{config:?}");
        assert!(!rendered.contains("session-secret-value-keep-private"));
        assert!(!rendered.contains("exit-pin-keep-private"));
        assert!(rendered.contains("[redacted]"));
    }
}
