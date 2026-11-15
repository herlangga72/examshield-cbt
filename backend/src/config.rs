//! Configuration for the ExamShield Rust service.
//!
//! Secrets are wrapped in [`SecretString`] so accidental `Debug` output cannot
//! leak them into logs. Values are only readable through `expose_secret`.

use std::{collections::HashMap, fmt, path::PathBuf, str::FromStr, time::Duration};

use thiserror::Error;

const DEFAULT_PORT: u16 = 8080;
const DEFAULT_BODY_LIMIT_BYTES: usize = 1024 * 1024;
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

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

        Ok(config)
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
}
