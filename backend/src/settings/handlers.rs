//! Application services for the settings routes.
//!
//! These are deliberately not Axum handlers: the shared router and `lib.rs`
//! module registration belong to the coordinator's files. Each method takes the
//! already-resolved [`SessionUser`] and a parsed JSON body, applies the legacy
//! role guard, and returns the exact response envelope.
//!
//! A thin Axum adapter can be wired as:
//!
//! ```rust,ignore
//! // GET /api/settings
//! let user = session_auth.resolve_actor(&headers)?;
//! let page = service.get_teacher(user.as_ref()).await?;
//! // POST /api/settings
//! let body: serde_json::Value = Json::from_request(request, &state).await?;
//! let page = service.update_webhook(user.as_ref(), &body).await?;
//! ```
//!
//! Errors expose [`SettingsError::status`] and [`SettingsError::message`] so the
//! adapter can emit the legacy `{message}` body, adding `code` only for
//! server-side failures.

use serde_json::Value;

use super::{
    repository::SettingsRepository, AdminFormSettingsPage, AdminSettingsPage, SettingsError,
    SettingsPage,
};
use crate::{
    auth::{
        guards::{require_superadmin, require_teacher},
        SessionUser,
    },
    storage::Store,
};

/// Settings application service.
///
/// Cheap to clone because [`SettingsRepository`] is cheap to clone.
#[derive(Clone)]
pub struct SettingsService {
    repository: SettingsRepository,
}

impl SettingsService {
    pub fn new(repository: SettingsRepository) -> Self {
        Self { repository }
    }

    pub fn from_store(store: Store) -> Self {
        Self::new(SettingsRepository::new(store))
    }

    /// `GET /api/settings`: teacher or superadmin.
    pub async fn get_teacher(
        &self,
        actor: Option<&SessionUser>,
    ) -> Result<SettingsPage, SettingsError> {
        require_teacher(actor).map_err(teacher_denied)?;
        Ok(SettingsPage {
            settings: self.repository.get().await?,
        })
    }

    /// `POST /api/settings`: teacher or superadmin.
    ///
    /// The body is coerced like the legacy route (`String(body.webhookUrl ??
    /// '')`), so a missing or null field clears the webhook.
    pub async fn update_webhook(
        &self,
        actor: Option<&SessionUser>,
        body: &Value,
    ) -> Result<SettingsPage, SettingsError> {
        require_teacher(actor).map_err(teacher_denied)?;
        let webhook_url = legacy_string(body.get("webhookUrl"));
        Ok(SettingsPage {
            settings: self.repository.update_webhook_url(&webhook_url).await?,
        })
    }

    /// `GET /api/admin/settings`: superadmin only.
    pub async fn get_admin(
        &self,
        actor: Option<&SessionUser>,
    ) -> Result<AdminSettingsPage, SettingsError> {
        require_superadmin(actor).map_err(superadmin_denied)?;
        Ok(AdminSettingsPage {
            settings: self.repository.get().await?.admin_view(),
        })
    }

    /// `POST /api/admin/settings`: superadmin only.
    ///
    /// The response contains only `{settings:{googleFormUrl}}`.
    pub async fn update_google_form(
        &self,
        actor: Option<&SessionUser>,
        body: &Value,
    ) -> Result<AdminFormSettingsPage, SettingsError> {
        require_superadmin(actor).map_err(superadmin_denied)?;
        let google_form_url = legacy_string(body.get("googleFormUrl"));
        Ok(AdminFormSettingsPage {
            settings: self
                .repository
                .update_google_form_url(&google_form_url)
                .await?
                .admin_form_view(),
        })
    }
}

fn teacher_denied(_: crate::auth::guards::AuthzError) -> SettingsError {
    SettingsError::TeacherRequired
}

fn superadmin_denied(_: crate::auth::guards::AuthzError) -> SettingsError {
    SettingsError::SuperadminRequired
}

/// Mirrors JavaScript's `String(value)` coercion for the fields these routes
/// read. Only strings can pass either allowlist, so non-string values are
/// stringified only to produce the documented 400 rather than a 422.
fn legacy_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| legacy_string(Some(item)))
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}
