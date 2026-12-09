//! Authenticated page-load read endpoints for the static SPA (Task E3).
//!
//! The SvelteKit universal loads call these same-origin JSON endpoints while the
//! page still works during client-side rendering. The shapes are defined by
//! `docs/contracts/api-inventory.md` section 8:
//!
//! | Method | Path | Access | Response |
//! |---|---|---|---|
//! | GET | `/api/bootstrap` | public | `{exams:[publicExam],policy}` |
//! | GET | `/api/teacher/exams` | teacher | `{exams:[teacherExam],today}` |
//! | GET | `/api/teacher/settings` | teacher | `{settings:{webhookUrl},policy}` |
//! | GET | `/api/admin/bootstrap` | public | session user plus superadmin data |
//!
//! # Security
//!
//! * Authorization is injected through [`AccountsAuth`] and fails closed. A
//!   missing session authority returns a sanitized 500, never an implicit
//!   allow.
//! * The teacher exam projection deliberately includes the exam PIN and URL;
//!   the teacher guard is the authorization boundary. It never includes
//!   `clientId`, timestamps, or any other stored column.
//! * The admin bootstrap mirrors the legacy page load: anonymous and teacher
//!   callers receive `{user,accounts:[],settings:null,database:null}`, while a
//!   superadmin receives closed projections. Password hashes and session
//!   versions cannot be serialized because [`Account`] omits them.
//! * The teacher settings projection exposes only the webhook URL. The global
//!   form URL stays on the superadmin surface.
//! * Every response carries the shared security headers and
//!   `cache-control: no-store`.
//!
//! # Out of scope
//!
//! Mutations, webhook delivery, and monitoring query pagination remain owned by
//! their existing modules. This module never reads `.env` or a deployed
//! service.

use std::sync::Arc;

use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::Serialize;
use serde_json::json;
use tower_http::set_header::SetResponseHeaderLayer;
use tracing::error;

use crate::{
    accounts::{handlers::AccountsAuth, Account, AccountRepository},
    attempts::teacher_handlers::{Clock, SystemClock},
    auth::{
        guards::{require_teacher, security_headers, AuthzError, CACHE_CONTROL_NO_STORE},
        SessionUser,
    },
    exams::repository::{ExamRepository, PublicExam, TeacherExam},
    monitoring::time::jakarta_day,
    settings::{repository::SettingsRepository, AdminSettings, SupervisionPolicy},
    storage::Store,
};

const INTERNAL_MESSAGE: &str = "Terjadi kesalahan pada server.";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TeacherExamsPage {
    exams: Vec<TeacherExam>,
    today: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TeacherWebhookSettings {
    webhook_url: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TeacherSettingsPage {
    settings: TeacherWebhookSettings,
    policy: SupervisionPolicy,
}

/// Combined public student bootstrap.
///
/// The student home needs the public exam list and the proctoring policy. One
/// response lets the SPA fetch both over a single request instead of two, which
/// matters during an exam-start burst when every student loads the page at the
/// same time.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PublicBootstrapPage {
    exams: Vec<PublicExam>,
    policy: SupervisionPolicy,
}

/// Database metadata rendered by the superadmin page.
///
/// The port runs on Turso, so no filesystem data directory or Firebase
/// credential state is exposed. The field names match the legacy page-load
/// contract so the SPA allowlist keeps working unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseInfo {
    driver: String,
    driver_override: Option<String>,
    firebase_configured: bool,
}

impl DatabaseInfo {
    /// Metadata for the Turso-backed service.
    pub fn turso() -> Self {
        Self {
            driver: "turso".to_owned(),
            driver_override: None,
            firebase_configured: false,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminBootstrapPage {
    user: Option<SessionUser>,
    accounts: Vec<Account>,
    settings: Option<AdminSettings>,
    database: Option<DatabaseInfo>,
}

impl AdminBootstrapPage {
    fn empty(user: Option<SessionUser>) -> Self {
        Self {
            user,
            accounts: Vec::new(),
            settings: None,
            database: None,
        }
    }
}

/// Shared state for the page-load read handlers.
pub struct PageLoadsApi<A: ?Sized> {
    store: Store,
    auth: Arc<A>,
    clock: Arc<dyn Clock>,
    global_form_url: Arc<str>,
    database: DatabaseInfo,
}

impl<A: ?Sized> Clone for PageLoadsApi<A> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            auth: Arc::clone(&self.auth),
            clock: Arc::clone(&self.clock),
            global_form_url: Arc::clone(&self.global_form_url),
            database: self.database.clone(),
        }
    }
}

impl<A> PageLoadsApi<A>
where
    A: AccountsAuth + Send + Sync + ?Sized + 'static,
{
    /// Builds handler state from the process Store, the shared signed-session
    /// authority, and the configured global form URL fallback.
    pub fn new(
        store: Store,
        auth: Arc<A>,
        global_form_url: impl Into<String>,
        database: DatabaseInfo,
    ) -> Self {
        Self {
            store,
            auth,
            clock: Arc::new(SystemClock),
            global_form_url: Arc::from(global_form_url.into()),
            database,
        }
    }

    /// Replaces the wall clock. Tests use this to pin `today`.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Builds the canonical `/api/...` routes.
    pub fn router(self) -> Router {
        let router = Router::new()
            .route("/api/bootstrap", get(public_bootstrap::<A>))
            .route("/api/teacher/exams", get(teacher_exams::<A>))
            .route("/api/teacher/settings", get(teacher_settings::<A>))
            .route("/api/admin/bootstrap", get(admin_bootstrap::<A>))
            .with_state(self)
            .layer(SetResponseHeaderLayer::overriding(
                header::CACHE_CONTROL,
                HeaderValue::from_static(CACHE_CONTROL_NO_STORE),
            ));

        let [one, two, three, four] = security_headers();
        router
            .layer(SetResponseHeaderLayer::overriding(
                HeaderName::from_static(one.0),
                HeaderValue::from_static(one.1),
            ))
            .layer(SetResponseHeaderLayer::overriding(
                HeaderName::from_static(two.0),
                HeaderValue::from_static(two.1),
            ))
            .layer(SetResponseHeaderLayer::overriding(
                HeaderName::from_static(three.0),
                HeaderValue::from_static(three.1),
            ))
            .layer(SetResponseHeaderLayer::overriding(
                HeaderName::from_static(four.0),
                HeaderValue::from_static(four.1),
            ))
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `GET /api/bootstrap`
///
/// Always returns the public exam projection, even for a teacher session, so a
/// cached or shared response can never carry a PIN or a stored form URL.
async fn public_bootstrap<A>(State(api): State<PageLoadsApi<A>>) -> Response
where
    A: AccountsAuth + Send + Sync + ?Sized + 'static,
{
    let settings = match SettingsRepository::new(api.store.clone()).get().await {
        Ok(settings) => settings,
        Err(_) => return internal_failure(),
    };
    let global_form_url = if settings.google_form_url.is_empty() {
        api.global_form_url.as_ref()
    } else {
        settings.google_form_url.as_str()
    };

    let exams = match ExamRepository::new(&api.store).list().await {
        Ok(exams) => exams
            .iter()
            .map(|exam| exam.public(global_form_url))
            .collect(),
        Err(_) => return internal_failure(),
    };

    Json(PublicBootstrapPage {
        exams,
        policy: settings.policy,
    })
    .into_response()
}

async fn teacher_exams<A>(State(api): State<PageLoadsApi<A>>, headers: HeaderMap) -> Response
where
    A: AccountsAuth + Send + Sync + ?Sized + 'static,
{
    if let Err(response) = authorize_teacher(&api, &headers).await {
        return response;
    }

    let settings = match SettingsRepository::new(api.store.clone()).get().await {
        Ok(settings) => settings,
        Err(_) => return internal_failure(),
    };
    let global_form_url = if settings.google_form_url.is_empty() {
        api.global_form_url.as_ref()
    } else {
        settings.google_form_url.as_str()
    };

    match ExamRepository::new(&api.store)
        .list_teacher(global_form_url)
        .await
    {
        Ok(exams) => Json(TeacherExamsPage {
            exams,
            today: jakarta_day(api.clock.now_ms()).today,
        })
        .into_response(),
        Err(_) => internal_failure(),
    }
}

async fn teacher_settings<A>(State(api): State<PageLoadsApi<A>>, headers: HeaderMap) -> Response
where
    A: AccountsAuth + Send + Sync + ?Sized + 'static,
{
    if let Err(response) = authorize_teacher(&api, &headers).await {
        return response;
    }

    match SettingsRepository::new(api.store.clone()).get().await {
        Ok(settings) => Json(TeacherSettingsPage {
            settings: TeacherWebhookSettings {
                webhook_url: settings.webhook_url,
            },
            policy: settings.policy,
        })
        .into_response(),
        Err(_) => internal_failure(),
    }
}

/// `GET /api/admin/bootstrap`
///
/// The legacy page load renders the admin login for anonymous and non-superadmin
/// callers instead of redirecting or failing, so this read always returns 200
/// for a resolvable (or absent) session. Only a superadmin receives data.
async fn admin_bootstrap<A>(State(api): State<PageLoadsApi<A>>, headers: HeaderMap) -> Response
where
    A: AccountsAuth + Send + Sync + ?Sized + 'static,
{
    let user = match api.auth.resolve_actor(&headers).await {
        Ok(user) => user,
        Err(_) => {
            error!("admin bootstrap authorization backend unavailable; failing closed");
            return internal_failure();
        }
    };

    let Some(actor) = user else {
        return Json(AdminBootstrapPage::empty(None)).into_response();
    };
    if !actor.role.is_superadmin() {
        return Json(AdminBootstrapPage::empty(Some(actor))).into_response();
    }

    let accounts = match AccountRepository::new(api.store.clone()).list().await {
        Ok(accounts) => accounts,
        Err(_) => return internal_failure(),
    };
    let settings = match SettingsRepository::new(api.store.clone()).get().await {
        Ok(settings) => settings.admin_view(),
        Err(_) => return internal_failure(),
    };

    Json(AdminBootstrapPage {
        user: Some(actor),
        accounts,
        settings: Some(settings),
        database: Some(api.database.clone()),
    })
    .into_response()
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn authorize_teacher<A>(api: &PageLoadsApi<A>, headers: &HeaderMap) -> Result<(), Response>
where
    A: AccountsAuth + Send + Sync + ?Sized + 'static,
{
    let actor = api.auth.resolve_actor(headers).await.map_err(|_| {
        error!("page-load authorization backend unavailable; failing closed");
        internal_failure()
    })?;
    require_teacher(actor.as_ref()).map_err(authz_failure)?;
    Ok(())
}

fn authz_failure(error: AuthzError) -> Response {
    json_response(
        StatusCode::from_u16(error.status).unwrap_or(StatusCode::UNAUTHORIZED),
        json!({ "message": error.message }),
    )
}

fn internal_failure() -> Response {
    json_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "message": INTERNAL_MESSAGE, "code": "internal" }),
    )
}

fn json_response(status: StatusCode, body: serde_json::Value) -> Response {
    (status, Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_matches_the_client_constants() {
        let policy = SupervisionPolicy::default();
        let json = serde_json::to_value(policy).expect("serialize policy");
        assert_eq!(json["strikesBeforeLockdown"], 3);
        assert_eq!(json["awayIgnoreMs"], 1_200);
        assert_eq!(json["awayLockMs"], 6_000);
        assert_eq!(json["maxViolationReasonLength"], 200);
        assert_eq!(json["attemptResumeGraceMs"], 1_500);
        assert_eq!(json["violationDedupeMs"], 3_000);
    }

    #[test]
    fn bootstrap_empty_payload_has_the_legacy_nullable_fields() {
        let page = AdminBootstrapPage::empty(None);
        let json = serde_json::to_value(page).expect("serialize bootstrap");
        assert!(json["user"].is_null());
        assert_eq!(json["accounts"], json!([]));
        assert!(json["settings"].is_null());
        assert!(json["database"].is_null());
    }

    #[test]
    fn database_info_serializes_the_page_contract() {
        let json = serde_json::to_value(DatabaseInfo::turso()).expect("serialize database");
        assert_eq!(json["driver"], "turso");
        assert!(json["driverOverride"].is_null());
        assert_eq!(json["firebaseConfigured"], false);
    }

    #[test]
    fn denied_message_matches_the_teacher_contract() {
        let error = require_teacher(None).expect_err("anonymous");
        assert_eq!(error.message, "Akses guru diperlukan.");
        assert_eq!(authz_failure(error).status(), StatusCode::UNAUTHORIZED);
    }
}
