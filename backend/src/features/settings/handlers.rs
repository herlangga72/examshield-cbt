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

use std::{
    fmt,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    extract::{rejection::JsonRejection, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::Serialize;
use serde_json::Value;
use tracing::error;

use super::{
    repository::SettingsRepository, validate_supervision_policy, AdminFormSettingsPage,
    AdminSettingsPage, PolicyCache, PolicyPage, SettingsError, SettingsPage, SupervisionPolicy,
};
use crate::{
    audit::{AuditError, AuditService},
    auth::{
        csrf::{CsrfError, CsrfPolicy},
        guards::{require_superadmin, require_teacher, security_headers, CACHE_CONTROL_NO_STORE},
        session::SessionSigner,
        AccountDirectory, AuthError, SessionUser,
    },
    storage::Store,
};

/// Sanitized failure from the injected authorization backend.
///
/// The cause is logged when the handler fails closed but never reaches the
/// client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthBackendError;

impl AuthBackendError {
    pub const fn unavailable() -> Self {
        Self
    }
}

impl fmt::Display for AuthBackendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("authentication backend unavailable")
    }
}

impl std::error::Error for AuthBackendError {}

/// Resolves the current caller from request headers.
///
/// Implementations must fail closed:
///
/// * `Ok(None)` means anonymous. Reads return the documented 401/403 and
///   mutations never run.
/// * `Err(_)` means the session authority could not answer. The handler logs
///   the cause and returns a sanitized 500 without touching the database.
pub trait SettingsAuth: Send + Sync {
    fn resolve_actor(&self, headers: &HeaderMap) -> Result<Option<SessionUser>, AuthBackendError>;
}

/// Fail-closed default authorization: every caller is anonymous.
#[derive(Clone, Copy, Debug, Default)]
pub struct DenyAllAuth;

impl SettingsAuth for DenyAllAuth {
    fn resolve_actor(&self, _headers: &HeaderMap) -> Result<Option<SessionUser>, AuthBackendError> {
        Ok(None)
    }
}

/// Production adapter for the signed `__session` cookie.
///
/// The signer verifies the HMAC and expiry, then reloads the account through
/// the directory to enforce `active` and `session_version` on every request.
/// A malformed, missing, or invalid cookie is anonymous. A directory failure is
/// reported as [`AuthBackendError`] so the handler fails closed.
pub struct SignedSessionAuth<D, C> {
    signer: SessionSigner,
    directory: Arc<D>,
    now_ms: C,
}

impl<D, C> SignedSessionAuth<D, C> {
    pub fn new(signer: SessionSigner, directory: Arc<D>, now_ms: C) -> Self {
        Self {
            signer,
            directory,
            now_ms,
        }
    }
}

impl<D, C> SettingsAuth for SignedSessionAuth<D, C>
where
    D: AccountDirectory + Send + Sync + 'static,
    C: Fn() -> i64 + Send + Sync,
{
    fn resolve_actor(&self, headers: &HeaderMap) -> Result<Option<SessionUser>, AuthBackendError> {
        let cookie_header = headers
            .get(header::COOKIE)
            .and_then(|value| value.to_str().ok());
        self.signer
            .resolve_cookie_session(cookie_header, (self.now_ms)(), self.directory.as_ref())
            .map_err(|error: AuthError| {
                error!(
                    error = %error,
                    "settings authorization backend unavailable; failing closed"
                );
                AuthBackendError::unavailable()
            })
    }
}

/// Wall clock in Unix milliseconds for [`SignedSessionAuth::new`].
pub fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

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

    /// Access to the underlying repository for policy cache reads.
    pub fn repository(&self) -> &SettingsRepository {
        &self.repository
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

    /// `GET /api/admin/policy`: superadmin only.
    pub async fn get_policy(
        &self,
        actor: Option<&SessionUser>,
    ) -> Result<PolicyPage, SettingsError> {
        require_superadmin(actor).map_err(superadmin_denied)?;
        Ok(PolicyPage {
            policy: self.repository.get_policy().await?,
        })
    }

    /// `POST /api/admin/policy`: superadmin only.
    pub async fn update_policy(
        &self,
        actor: Option<&SessionUser>,
        body: &Value,
    ) -> Result<PolicyPage, SettingsError> {
        require_superadmin(actor).map_err(superadmin_denied)?;
        let policy = policy_from_body(body)?;
        Ok(PolicyPage {
            policy: self.repository.update_policy(policy).await?.policy,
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

fn policy_from_body(body: &Value) -> Result<SupervisionPolicy, SettingsError> {
    let object = body
        .get("policy")
        .and_then(Value::as_object)
        .or_else(|| body.as_object())
        .ok_or(SettingsError::InvalidPolicy)?;
    let policy = SupervisionPolicy {
        strikes_before_lockdown: policy_u32(object, "strikesBeforeLockdown")?,
        away_ignore_ms: policy_u32(object, "awayIgnoreMs")?,
        away_lock_ms: policy_u32(object, "awayLockMs")?,
        max_violation_reason_length: policy_u32(object, "maxViolationReasonLength")?,
        attempt_resume_grace_ms: policy_u32(object, "attemptResumeGraceMs")?,
        violation_dedupe_ms: policy_u32(object, "violationDedupeMs")?,
    };
    validate_supervision_policy(policy)
}

fn policy_u32(object: &serde_json::Map<String, Value>, field: &str) -> Result<u32, SettingsError> {
    object
        .get(field)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or(SettingsError::InvalidPolicy)
}

// ---------------------------------------------------------------------------
// Standalone Axum integration
// ---------------------------------------------------------------------------

/// Standalone Axum adapter for the settings and audit read routes.
///
/// These handlers are not mounted by `router.rs` yet; `router()` exposes the
/// full `/api/...` paths for direct use and `api_router()` exposes paths
/// relative to `/api` for `Router::nest`.
///
/// Authentication is always injected through [`SettingsAuth`], never read from
/// a trusted header or a development bypass. Mutations additionally require a
/// same-origin request through the injected [`CsrfPolicy`] and re-check the
/// role guard inside [`SettingsService`]. Every response carries the shared
/// security headers and `cache-control: no-store` because authenticated data
/// must not be cached by a CDN.
pub struct SettingsApi<A> {
    settings: SettingsService,
    audit: AuditService,
    auth: Arc<A>,
    csrf: CsrfPolicy,
    policy: PolicyCache,
}

impl<A> Clone for SettingsApi<A> {
    fn clone(&self) -> Self {
        Self {
            settings: self.settings.clone(),
            audit: self.audit.clone(),
            auth: Arc::clone(&self.auth),
            csrf: self.csrf.clone(),
            policy: self.policy.clone(),
        }
    }
}

impl<A> SettingsApi<A> {
    /// Builds handler state from injected services and a fail-closed origin
    /// policy. There is deliberately no default CSRF policy.
    pub fn new(settings: SettingsService, audit: AuditService, auth: A, csrf: CsrfPolicy) -> Self {
        Self {
            settings,
            audit,
            auth: Arc::new(auth),
            csrf,
            policy: PolicyCache::new(),
        }
    }

    /// Builds both services from one store and injects authorization and CSRF.
    pub fn from_store(store: Store, auth: A, csrf: CsrfPolicy) -> Self {
        Self::new(
            SettingsService::from_store(store.clone()),
            AuditService::from_store(store),
            auth,
            csrf,
        )
    }

    /// Shares the process policy cache with the other services.
    pub fn with_policy(mut self, policy: PolicyCache) -> Self {
        self.policy = policy;
        self
    }
}

impl<A> SettingsApi<A>
where
    A: SettingsAuth + Send + Sync + 'static,
{
    /// Builds a router with the full `/api/...` paths.
    pub fn router(self) -> Router {
        Router::new()
            .route(
                "/api/settings",
                get(get_settings::<A>).post(post_settings::<A>),
            )
            .route(
                "/api/admin/settings",
                get(get_admin_settings::<A>).post(post_admin_settings::<A>),
            )
            .route(
                "/api/admin/policy",
                get(get_admin_policy::<A>).post(post_admin_policy::<A>),
            )
            .route("/api/policy", get(get_public_policy::<A>))
            .route("/api/logs", get(get_logs::<A>))
            .route("/api/teacher/violations", get(get_violations::<A>))
            .with_state(self)
    }

    /// Builds a router with paths relative to `/api`, for `Router::nest`.
    pub fn api_router(self) -> Router {
        Router::new()
            .route("/settings", get(get_settings::<A>).post(post_settings::<A>))
            .route(
                "/admin/settings",
                get(get_admin_settings::<A>).post(post_admin_settings::<A>),
            )
            .route(
                "/admin/policy",
                get(get_admin_policy::<A>).post(post_admin_policy::<A>),
            )
            .route("/policy", get(get_public_policy::<A>))
            .route("/logs", get(get_logs::<A>))
            .route("/teacher/violations", get(get_violations::<A>))
            .with_state(self)
    }
}

/// Client-safe handler error body matching the legacy `{message, code?}` shape.
#[derive(Debug, Serialize)]
struct ErrorBody<'a> {
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'a str>,
}

async fn get_settings<A: SettingsAuth>(
    State(api): State<SettingsApi<A>>,
    headers: HeaderMap,
) -> Response {
    let actor = match resolve_actor(&api, &headers) {
        Ok(actor) => actor,
        Err(_) => return internal_failure(),
    };
    match api.settings.get_teacher(actor.as_ref()).await {
        Ok(page) => json_response(StatusCode::OK, page),
        Err(error) => settings_failure(error),
    }
}

async fn post_settings<A: SettingsAuth>(
    State(api): State<SettingsApi<A>>,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Response {
    let actor = match resolve_actor(&api, &headers) {
        Ok(actor) => actor,
        Err(_) => return internal_failure(),
    };
    if let Err(_denied) = require_teacher(actor.as_ref()) {
        return settings_failure(SettingsError::TeacherRequired);
    }
    if let Err(error) = check_mutation_csrf(&api, &headers) {
        return csrf_failure(error);
    }
    let Json(body) = match payload {
        Ok(payload) => payload,
        Err(_) => return invalid_json(),
    };
    match api.settings.update_webhook(actor.as_ref(), &body).await {
        Ok(page) => json_response(StatusCode::OK, page),
        Err(error) => settings_failure(error),
    }
}

async fn get_admin_settings<A: SettingsAuth>(
    State(api): State<SettingsApi<A>>,
    headers: HeaderMap,
) -> Response {
    let actor = match resolve_actor(&api, &headers) {
        Ok(actor) => actor,
        Err(_) => return internal_failure(),
    };
    match api.settings.get_admin(actor.as_ref()).await {
        Ok(page) => json_response(StatusCode::OK, page),
        Err(error) => settings_failure(error),
    }
}

async fn post_admin_settings<A: SettingsAuth>(
    State(api): State<SettingsApi<A>>,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Response {
    let actor = match resolve_actor(&api, &headers) {
        Ok(actor) => actor,
        Err(_) => return internal_failure(),
    };
    if let Err(_denied) = require_superadmin(actor.as_ref()) {
        return settings_failure(SettingsError::SuperadminRequired);
    }
    if let Err(error) = check_mutation_csrf(&api, &headers) {
        return csrf_failure(error);
    }
    let Json(body) = match payload {
        Ok(payload) => payload,
        Err(_) => return invalid_json(),
    };
    match api.settings.update_google_form(actor.as_ref(), &body).await {
        Ok(page) => json_response(StatusCode::OK, page),
        Err(error) => settings_failure(error),
    }
}

async fn get_public_policy<A: SettingsAuth>(State(api): State<SettingsApi<A>>) -> Response {
    let policy = api.policy.get(api.settings.repository().store()).await;
    json_response(StatusCode::OK, PolicyPage { policy })
}

async fn get_admin_policy<A: SettingsAuth>(
    State(api): State<SettingsApi<A>>,
    headers: HeaderMap,
) -> Response {
    let actor = match resolve_actor(&api, &headers) {
        Ok(actor) => actor,
        Err(_) => return internal_failure(),
    };
    match api.settings.get_policy(actor.as_ref()).await {
        Ok(page) => json_response(StatusCode::OK, page),
        Err(error) => settings_failure(error),
    }
}

async fn post_admin_policy<A: SettingsAuth>(
    State(api): State<SettingsApi<A>>,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Response {
    let actor = match resolve_actor(&api, &headers) {
        Ok(actor) => actor,
        Err(_) => return internal_failure(),
    };
    if let Err(_denied) = require_superadmin(actor.as_ref()) {
        return settings_failure(SettingsError::SuperadminRequired);
    }
    if let Err(error) = check_mutation_csrf(&api, &headers) {
        return csrf_failure(error);
    }
    let Json(body) = match payload {
        Ok(payload) => payload,
        Err(_) => return invalid_json(),
    };
    match api.settings.update_policy(actor.as_ref(), &body).await {
        Ok(page) => {
            api.policy.set(page.policy).await;
            json_response(StatusCode::OK, page)
        }
        Err(error) => settings_failure(error),
    }
}

async fn get_logs<A: SettingsAuth>(
    State(api): State<SettingsApi<A>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let actor = match resolve_actor(&api, &headers) {
        Ok(actor) => actor,
        Err(_) => return internal_failure(),
    };
    let limit = query_param(&uri, "limit");
    match api.audit.list_logs(actor.as_ref(), limit.as_deref()).await {
        Ok(page) => json_response(StatusCode::OK, page),
        Err(error) => audit_failure(error),
    }
}

async fn get_violations<A: SettingsAuth>(
    State(api): State<SettingsApi<A>>,
    headers: HeaderMap,
) -> Response {
    let actor = match resolve_actor(&api, &headers) {
        Ok(actor) => actor,
        Err(_) => return internal_failure(),
    };
    match api.audit.violations(actor.as_ref()).await {
        Ok(page) => json_response(StatusCode::OK, page),
        Err(error) => audit_failure(error),
    }
}

fn resolve_actor<A: SettingsAuth>(
    api: &SettingsApi<A>,
    headers: &HeaderMap,
) -> Result<Option<SessionUser>, AuthBackendError> {
    api.auth
        .resolve_actor(headers)
        .map_err(|_: AuthBackendError| {
            error!("settings authorization backend unavailable; failing closed");
            AuthBackendError::unavailable()
        })
}

/// Enforces the same-origin policy on state-changing requests.
///
/// The shared router also applies CSRF middleware, but this adapter is
/// standalone and must not rely on that wiring. The check is only reached after
/// the session has been authenticated, so an anonymous mutation still receives
/// the documented 401 rather than a CSRF 403.
fn check_mutation_csrf<A>(api: &SettingsApi<A>, headers: &HeaderMap) -> Result<(), CsrfError> {
    let origin = header_str(headers, header::ORIGIN);
    let referer = header_str(headers, header::REFERER);
    let sec_fetch_site = header_str(headers, HeaderName::from_static("sec-fetch-site"));
    api.csrf.check("POST", origin, referer, sec_fetch_site)
}

fn header_str(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// Extracts one query parameter with `URLSearchParams`-style decoding.
///
/// When a parameter repeats, the last value wins, matching
/// `URLSearchParams.get` after the browser has parsed `[...params]`.
fn query_param(uri: &Uri, name: &str) -> Option<String> {
    let query = uri.query()?;
    let mut found = None;
    for pair in query.split('&') {
        let (key, raw) = pair.split_once('=').unwrap_or((pair, ""));
        if decode_query_component(key) == name {
            found = Some(decode_query_component(raw));
        }
    }
    found
}

fn decode_query_component(raw: &str) -> String {
    percent_encoding::percent_decode_str(&raw.replace('+', " "))
        .decode_utf8_lossy()
        .into_owned()
}

fn settings_failure(error: SettingsError) -> Response {
    error_response(error.status(), error.message(), error.code())
}

fn audit_failure(error: AuditError) -> Response {
    error_response(error.status(), error.message(), error.code())
}

fn csrf_failure(error: CsrfError) -> Response {
    let status = error.clone().status();
    let message = error.clone().message();
    error_response(status, message, Some(error.code()))
}

fn invalid_json() -> Response {
    error_response(
        StatusCode::BAD_REQUEST.as_u16(),
        "Format permintaan tidak valid.",
        None,
    )
}

fn internal_failure() -> Response {
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR.as_u16(),
        "Terjadi kesalahan pada server.",
        Some("internal"),
    )
}

fn error_response(status: u16, message: &'static str, code: Option<&'static str>) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    decorate((status, Json(ErrorBody { message, code })).into_response())
}

fn json_response(status: StatusCode, value: impl Serialize) -> Response {
    decorate((status, Json(value)).into_response())
}

fn decorate(mut response: Response) -> Response {
    let headers = response.headers_mut();
    for (name, value) in security_headers() {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CACHE_CONTROL_NO_STORE),
    );
    response
}
