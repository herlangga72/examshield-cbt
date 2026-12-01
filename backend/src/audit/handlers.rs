//! Application services for the audit-log routes.
//!
//! These are deliberately not Axum handlers: the shared router and `lib.rs`
//! module registration belong to the coordinator's files. Each method takes the
//! already-resolved [`SessionUser`] and returns the exact response envelope.
//!
//! A thin Axum adapter can be wired as:
//!
//! ```rust,ignore
//! // GET /api/logs?limit=200
//! let user = session_auth.resolve_actor(&headers)?;
//! let page = service
//!     .list_logs(user.as_ref(), query.get("limit").map(String::as_str))
//!     .await?;
//! ```
//!
//! Errors expose [`AuditError::status`] and [`AuditError::message`] so the
//! adapter can emit the legacy `{message}` body.

use super::{repository::AuditRepository, AuditError, AuditLogPage, ViolationsLogPage};
use crate::{
    auth::{
        guards::{require_teacher, AuthzError},
        SessionUser,
    },
    storage::Store,
};

/// Audit log application service.
///
/// Cheap to clone because [`AuditRepository`] is cheap to clone.
#[derive(Clone)]
pub struct AuditService {
    repository: AuditRepository,
}

impl AuditService {
    pub fn new(repository: AuditRepository) -> Self {
        Self { repository }
    }

    pub fn from_store(store: Store) -> Self {
        Self::new(AuditRepository::new(store))
    }

    /// `GET /api/logs`: teacher or superadmin.
    ///
    /// `requested_limit` is the raw `limit` query value, or `None` when the
    /// parameter is absent. Parsing and clamping happen in the repository.
    pub async fn list_logs(
        &self,
        actor: Option<&SessionUser>,
        requested_limit: Option<&str>,
    ) -> Result<AuditLogPage, AuditError> {
        let teacher = require_teacher(actor).map_err(teacher_denied)?;
        self.repository
            .list_page_in_room(requested_limit, teacher.scoped_room())
            .await
    }

    /// `/teacher/violations`: teacher or superadmin.
    pub async fn violations(
        &self,
        actor: Option<&SessionUser>,
    ) -> Result<ViolationsLogPage, AuditError> {
        let teacher = require_teacher(actor).map_err(teacher_denied)?;
        self.repository
            .violations_page_in_room(teacher.scoped_room())
            .await
    }
}

fn teacher_denied(_: AuthzError) -> AuditError {
    AuditError::TeacherRequired
}
