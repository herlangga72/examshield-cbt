//! Server-side role guards.
//!
//! The frontend route guard is a convenience only. Every protected handler must
//! call one of these guards after resolving the session.

use crate::auth::SessionUser;

/// Headers applied to every API response by the router for compatibility with
/// the legacy inventory. CSP/HSTS remain the reverse-proxy or production
/// configuration concern.
pub const SECURITY_HEADERS: [(&str, &str); 4] = [
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "strict-origin-when-cross-origin"),
    (
        "permissions-policy",
        "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
    ),
    ("x-frame-options", "DENY"),
];

/// Authenticated API responses must never be cached by the CDN.
pub const CACHE_CONTROL_NO_STORE: &str = "no-store";

/// A denial response shape matching the legacy `{message}` bodies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthzError {
    pub status: u16,
    pub message: &'static str,
}

impl AuthzError {
    /// Legacy `/api/logs` behavior: any non-teacher, including anonymous, 401.
    pub const fn teacher_required() -> Self {
        Self {
            status: 401,
            message: "Akses guru diperlukan.",
        }
    }

    /// Legacy admin behavior: any non-superadmin, including anonymous, 403.
    pub const fn superadmin_required() -> Self {
        Self {
            status: 403,
            message: "Akses superadmin diperlukan.",
        }
    }
}

/// Allows `teacher` and `superadmin`; everyone else gets the legacy 401.
pub fn require_teacher(user: Option<&SessionUser>) -> Result<&SessionUser, AuthzError> {
    match user {
        Some(user) if user.role.is_teacher() => Ok(user),
        _ => Err(AuthzError::teacher_required()),
    }
}

/// Allows only `superadmin`; everyone else gets the legacy 403.
pub fn require_superadmin(user: Option<&SessionUser>) -> Result<&SessionUser, AuthzError> {
    match user {
        Some(user) if user.role.is_superadmin() => Ok(user),
        _ => Err(AuthzError::superadmin_required()),
    }
}

/// Returns the shared security headers as an array of pairs.
pub fn security_headers() -> [(&'static str, &'static str); 4] {
    SECURITY_HEADERS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Role;

    fn user(role: Role) -> SessionUser {
        SessionUser {
            id: "id".to_owned(),
            username: "guru".to_owned(),
            role,
            assigned_room: String::new(),
        }
    }

    #[test]
    fn superadmin_satisfies_every_guard() {
        let user = user(Role::Superadmin);
        assert!(require_teacher(Some(&user)).is_ok());
        assert!(require_superadmin(Some(&user)).is_ok());
    }

    #[test]
    fn teacher_never_satisfies_the_superadmin_guard() {
        let user = user(Role::Teacher);
        assert!(require_teacher(Some(&user)).is_ok());
        assert_eq!(
            require_superadmin(Some(&user)),
            Err(AuthzError::superadmin_required())
        );
    }
}
