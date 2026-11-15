//! Documented rate-limit scopes and their fixed windows.
//!
//! Every scope is intentionally keyed separately inside the bucket digest.
//! Changing a limit or window is a behavior change: the window length is also
//! part of the absolute window start calculation, so an old row with a
//! different window start is simply replaced on the next attempt.

use std::time::Duration;

/// Login attempts allowed per client address in [`RateLimitScope::LoginByAddress`].
pub const LOGIN_IP_LIMIT: u32 = 20;
/// Login attempts allowed per canonical address+username pair.
pub const LOGIN_USER_LIMIT: u32 = 5;
/// Exam start/resume attempts per address and exam.
pub const EXAM_UNLOCK_LIMIT: u32 = 8;
/// Student heartbeats per address and attempt.
pub const HEARTBEAT_LIMIT: u32 = 120;
/// Resume requests per address and attempt.
pub const RESUME_LIMIT: u32 = 60;
/// Exit requests per address and attempt.
pub const EXIT_LIMIT: u32 = 6;
/// Violation reports per address and attempt.
pub const VIOLATIONS_LIMIT: u32 = 60;
/// Attempt unlock-code submissions per address and attempt.
pub const ATTEMPT_UNLOCK_LIMIT: u32 = 6;

/// One fixed-window policy. Values mirror `docs/contracts/api-inventory.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimitPolicy {
    /// Attempts allowed inside one window, including denied attempts.
    pub limit: u32,
    /// Fixed window length. Must be positive.
    pub window: Duration,
}

impl RateLimitPolicy {
    /// Window length in whole milliseconds. Policies use whole seconds.
    pub fn window_ms(self) -> i64 {
        // Policies are compile-time constants well below i64::MAX.
        i64::try_from(self.window.as_millis()).unwrap_or(i64::MAX)
    }
}

/// Every rate-limited operation from the API inventory.
///
/// Each variant is a distinct digest domain. Sharing one identity across two
/// scopes therefore produces two independent buckets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RateLimitScope {
    /// Login, keyed by client address only.
    LoginByAddress,
    /// Login, keyed by client address and normalized username.
    LoginByUsername,
    /// Exam start or resume, keyed by address and exam id.
    ExamUnlock,
    /// Student heartbeat, keyed by address and attempt id.
    Heartbeat,
    /// Resume action, keyed by address and attempt id.
    Resume,
    /// Exit action, keyed by address and attempt id.
    Exit,
    /// Violation report, keyed by address and attempt id.
    Violations,
    /// Attempt unlock-code submission, keyed by address and attempt id.
    AttemptUnlock,
}

impl RateLimitScope {
    /// All scopes, useful for wiring reviews and diagnostics.
    pub const ALL: [Self; 8] = [
        Self::LoginByAddress,
        Self::LoginByUsername,
        Self::ExamUnlock,
        Self::Heartbeat,
        Self::Resume,
        Self::Exit,
        Self::Violations,
        Self::AttemptUnlock,
    ];

    /// Stable domain-separation label used inside the keyed digest.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LoginByAddress => "login-ip",
            Self::LoginByUsername => "login-user",
            Self::ExamUnlock => "exam-unlock",
            Self::Heartbeat => "heartbeat",
            Self::Resume => "resume",
            Self::Exit => "exit",
            Self::Violations => "violations",
            Self::AttemptUnlock => "attempt-unlock",
        }
    }

    /// The documented policy for this scope.
    pub const fn policy(self) -> RateLimitPolicy {
        match self {
            Self::LoginByAddress => RateLimitPolicy {
                limit: LOGIN_IP_LIMIT,
                window: Duration::from_secs(10 * 60),
            },
            Self::LoginByUsername => RateLimitPolicy {
                limit: LOGIN_USER_LIMIT,
                window: Duration::from_secs(10 * 60),
            },
            Self::ExamUnlock => RateLimitPolicy {
                limit: EXAM_UNLOCK_LIMIT,
                window: Duration::from_secs(5 * 60),
            },
            Self::Heartbeat => RateLimitPolicy {
                limit: HEARTBEAT_LIMIT,
                window: Duration::from_secs(60),
            },
            Self::Resume => RateLimitPolicy {
                limit: RESUME_LIMIT,
                window: Duration::from_secs(60),
            },
            Self::Exit => RateLimitPolicy {
                limit: EXIT_LIMIT,
                window: Duration::from_secs(5 * 60),
            },
            Self::Violations => RateLimitPolicy {
                limit: VIOLATIONS_LIMIT,
                window: Duration::from_secs(60),
            },
            Self::AttemptUnlock => RateLimitPolicy {
                limit: ATTEMPT_UNLOCK_LIMIT,
                window: Duration::from_secs(5 * 60),
            },
        }
    }

    /// True when the resource part is a username that must be lowercased.
    pub(crate) const fn normalizes_resource(self) -> bool {
        matches!(self, Self::LoginByUsername)
    }
}
