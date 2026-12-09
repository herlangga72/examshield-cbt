//! Standalone Axum handlers for `/api/exams` (Task D1).
//!
//! # Scope
//!
//! These handlers own the four legacy exam endpoints:
//!
//! * `GET /api/exams` - public sanitized projection, teacher projection for a
//!   valid teacher or superadmin session;
//! * `POST /api/exams` - teacher-only creation;
//! * `DELETE /api/exams/{id}` - teacher-only deletion;
//! * `POST /api/exams/{id}/shuffle-pin` - teacher-only PIN rotation.
//!
//! The student `/unlock` lifecycle and CSRF/origin enforcement are
//! intentionally out of scope. Origin checks belong to the shared router
//! because they apply to every state-changing route.
//!
//! # Authorization
//!
//! Authentication is injected through [`ExamAuth`]. There is deliberately no
//! "trust this header" or "development bypass" adapter. [`DenyAllAuth`] is the
//! fail-closed default: it never yields an actor, so public reads stay public
//! and every mutation is rejected with the documented 401.
//!
//! Two integrations are provided:
//!
//! * [`SignedSessionAuth`] reads the `__session` cookie, verifies the HMAC,
//!   reloads the account, and enforces `active` plus `session_version` using the
//!   existing auth core. Use this in production.
//! * Any application-specific adapter can implement [`ExamAuth`] when it needs
//!   a different session source. It must return `Err` when the session backend
//!   is unavailable; the handler then fails closed with a sanitized 500.
//!
//! Even after [`ExamAuth`] returns a user, every mutation passes through
//! `auth::guards::require_teacher`, so `teacher` and `superadmin` are the only
//! accepted roles.
//!
//! # Router integration
//!
//! ```rust,ignore
//! // In `backend/src/router.rs`, after building the existing `AppState`:
//! let signer = SessionSigner::new(config.session_secret.clone())?;
//! let exam_auth = SignedSessionAuth::new(
//!     signer,
//!     account_directory,                  // Arc<dyn AccountDirectory-compatible>
//!     examshield_backend::exams::handlers::unix_now_ms,
//! );
//! let exams = ExamApi::new(
//!     store.clone(),
//!     exam_auth,
//!     std::env::var("GOOGLE_FORM_URL").unwrap_or_default(),
//! )
//! .router();
//!
//! let api = Router::new().nest("/exams", exams);
//! ```
//!
//! The fallback URL is only used to compute `hasForm` when the `settings` row
//! has no Google Form URL. It is never serialized. The module declarations in
//! `exams/mod.rs` and the shared `/api` router must be updated by their owners
//! before these handlers serve traffic.
//!
//! # Response compatibility
//!
//! Success bodies and error messages match `docs/contracts/api-inventory.md`:
//! `GET` returns `{exams}`, `POST` returns a teacher exam with 201, `DELETE`
//! returns `{ok:true}`, and shuffle returns `{exam}`. Public projections never
//! contain `pin`, `url`, `usesGlobalUrl`, or the global form URL. Every response
//! carries the shared security headers and `cache-control: no-store`.

use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use tracing::error;

use crate::{
    auth::{
        guards::{require_teacher, security_headers, CACHE_CONTROL_NO_STORE},
        session::SessionSigner,
        AccountDirectory, AuthError, SessionUser,
    },
    exams::repository::{ExamRepository, ExamRepositoryError, NewExam, PublicExam, TeacherExam},
    storage::Store,
};

/// Sanitized failure from the injected authorization backend.
///
/// The cause is logged by [`SignedSessionAuth`] but never reaches the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthBackendError;

impl AuthBackendError {
    pub const fn unavailable() -> Self {
        Self
    }
}

impl std::fmt::Display for AuthBackendError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("authentication backend unavailable")
    }
}

impl std::error::Error for AuthBackendError {}

/// Resolves the current caller from request headers.
///
/// Implementations must fail closed:
///
/// * `Ok(None)` means anonymous. Public reads continue; mutations get 401.
/// * `Err(_)` means the session authority could not answer. The handler logs
///   the cause and returns a sanitized 500 without performing any mutation.
///
/// Returning a user is necessary but not sufficient: mutations additionally
/// call `require_teacher`, so an adapter cannot grant access by accident.
pub trait ExamAuth: Send + Sync {
    fn resolve_actor(&self, headers: &HeaderMap) -> Result<Option<SessionUser>, AuthBackendError>;
}

/// Fail-closed default authorization: every caller is anonymous.
///
/// Headers are ignored. Use this adapter only for public read-only deployments
/// or tests; all mutations return 401.
#[derive(Clone, Copy, Debug, Default)]
pub struct DenyAllAuth;

impl ExamAuth for DenyAllAuth {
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

impl<D, C> ExamAuth for SignedSessionAuth<D, C>
where
    D: AccountDirectory + Send + Sync + 'static,
    C: Fn() -> i64 + Send + Sync,
{
    fn resolve_actor(&self, headers: &HeaderMap) -> Result<Option<SessionUser>, AuthBackendError> {
        // A non-UTF-8 Cookie header is treated as absent rather than searched
        // leniently. The auth core rejects duplicate session cookies.
        let cookie_header = headers
            .get(header::COOKIE)
            .and_then(|value| value.to_str().ok());
        self.signer
            .resolve_cookie_session(cookie_header, (self.now_ms)(), self.directory.as_ref())
            .map_err(|error: AuthError| {
                error!(
                    error = %error,
                    "exam authorization backend unavailable; failing closed"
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

/// Shared handler state.
///
/// `global_form_url_fallback` mirrors the legacy `GOOGLE_FORM_URL` fallback
/// used only when the `settings` row is empty. It affects `hasForm` and is never
/// serialized.
pub struct ExamApi<A> {
    store: Store,
    auth: Arc<A>,
    global_form_url_fallback: Arc<str>,
}

impl<A> Clone for ExamApi<A> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            auth: Arc::clone(&self.auth),
            global_form_url_fallback: Arc::clone(&self.global_form_url_fallback),
        }
    }
}

impl<A: ExamAuth> ExamApi<A> {
    /// Builds handler state. Authentication is required, never defaulted open.
    pub fn new(store: Store, auth: A, global_form_url_fallback: impl Into<String>) -> Self {
        Self {
            store,
            auth: Arc::new(auth),
            global_form_url_fallback: Arc::from(global_form_url_fallback.into()),
        }
    }

    /// Builds handler state from an already shared authorization adapter.
    pub fn from_shared_auth(
        store: Store,
        auth: Arc<A>,
        global_form_url_fallback: impl Into<String>,
    ) -> Self {
        Self {
            store,
            auth,
            global_form_url_fallback: Arc::from(global_form_url_fallback.into()),
        }
    }

    /// Builds the exam sub-router.
    ///
    /// The caller nests this under `/api`, for example
    /// `Router::new().nest("/exams", api.router())`. Path syntax is Axum 0.8
    /// (`/exams/{id}`).
    pub fn router(self) -> Router
    where
        A: 'static,
    {
        Router::new()
            .route("/exams", get(list_exams::<A>).post(create_exam::<A>))
            .route("/exams/{id}", delete(delete_exam::<A>))
            .route("/exams/{id}/shuffle-pin", post(shuffle_pin::<A>))
            .with_state(self)
    }
}

impl ExamApi<DenyAllAuth> {
    /// Convenience constructor for a public-only deployment.
    ///
    /// Reads return sanitized public projections and all mutations return 401.
    pub fn deny_all(store: Store, global_form_url_fallback: impl Into<String>) -> Self {
        Self::new(store, DenyAllAuth, global_form_url_fallback)
    }
}

/// Client-safe handler error with the legacy `{message, code?}` body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExamApiError {
    status: StatusCode,
    message: &'static str,
    code: Option<&'static str>,
}

impl ExamApiError {
    fn new(status: StatusCode, message: &'static str, code: Option<&'static str>) -> Self {
        Self {
            status,
            message,
            code,
        }
    }

    fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal server error",
            Some("internal_error"),
        )
    }

    fn teacher_required() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Akses guru diperlukan.", None)
    }

    fn exam_not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "Jadwal ujian tidak ditemukan.", None)
    }

    fn invalid_json() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "Format permintaan tidak valid.",
            None,
        )
    }

    fn validation(message: &'static str) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message, None)
    }
}

#[derive(Debug, Serialize)]
struct ErrorBody<'a> {
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'a str>,
}

impl IntoResponse for ExamApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            message: self.message,
            code: self.code,
        };
        decorate((self.status, Json(body)).into_response())
    }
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

fn json_response(status: StatusCode, value: impl Serialize) -> Response {
    decorate((status, Json(value)).into_response())
}

fn resolve_actor<A: ExamAuth>(
    api: &ExamApi<A>,
    headers: &HeaderMap,
) -> Result<Option<SessionUser>, ExamApiError> {
    api.auth.resolve_actor(headers).map_err(|_| {
        error!("exam authorization backend unavailable; failing closed");
        ExamApiError::internal()
    })
}

fn authorize_teacher<A: ExamAuth>(
    api: &ExamApi<A>,
    headers: &HeaderMap,
) -> Result<(), ExamApiError> {
    let actor = resolve_actor(api, headers)?;
    require_teacher(actor.as_ref())
        .map(|_| ())
        .map_err(|_| ExamApiError::teacher_required())
}

async fn resolve_global_form_url<A: ExamAuth>(api: &ExamApi<A>) -> Result<String, ExamApiError> {
    let repository = ExamRepository::new(&api.store);
    match repository.load_global_form_url().await {
        Ok(url) if !url.is_empty() => Ok(url),
        Ok(_) => Ok(api.global_form_url_fallback.to_string()),
        Err(error) => {
            error!(error = %error, "failed to load the global form URL");
            Err(ExamApiError::internal())
        }
    }
}

async fn list_exams<A: ExamAuth>(State(api): State<ExamApi<A>>, headers: HeaderMap) -> Response {
    let actor = match resolve_actor(&api, &headers) {
        Ok(actor) => actor,
        Err(error) => return error.into_response(),
    };
    let repository = ExamRepository::new(&api.store);
    let (exams, db_global_form_url) = match repository.list_with_global_form_url().await {
        Ok(pair) => pair,
        Err(error) => return repository_failure(error),
    };
    let global_form_url = if db_global_form_url.is_empty() {
        api.global_form_url_fallback.to_string()
    } else {
        db_global_form_url
    };

    match actor.as_ref() {
        Some(user) if user.role.is_teacher() => {
            let exams: Vec<TeacherExam> = exams
                .iter()
                .map(|exam| exam.teacher(&global_form_url))
                .collect();
            json_response(StatusCode::OK, ListResponse { exams })
        }
        _ => {
            let exams: Vec<PublicExam> = exams
                .iter()
                .map(|exam| exam.public(&global_form_url))
                .collect();
            json_response(StatusCode::OK, ListResponse { exams })
        }
    }
}

#[derive(Debug, Serialize)]
struct ListResponse<T> {
    exams: Vec<T>,
}

#[derive(Debug, Serialize)]
struct OkResponse {
    ok: bool,
}

#[derive(Debug, Serialize)]
struct ExamResponse<T> {
    exam: T,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateExamRequest {
    #[serde(default)]
    subject: String,
    #[serde(default)]
    date: String,
    #[serde(default)]
    start_time: String,
    #[serde(default)]
    end_time: String,
    #[serde(default, deserialize_with = "deserialize_optional_number")]
    duration: Option<f64>,
    #[serde(default)]
    pin: String,
    #[serde(default)]
    url: String,
}

/// Mirrors the legacy `Number(value)` coercion: numeric strings are accepted,
/// missing or non-numeric values become `None`, which fails duration
/// validation with the documented message.
fn deserialize_optional_number<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
        _ => None,
    })
}

async fn create_exam<A: ExamAuth>(
    State(api): State<ExamApi<A>>,
    headers: HeaderMap,
    payload: Result<Json<CreateExamRequest>, JsonRejection>,
) -> Response {
    // Authorization precedes body parsing so an anonymous caller cannot use
    // validation responses to probe request shape.
    if let Err(error) = authorize_teacher(&api, &headers) {
        return error.into_response();
    }

    let Json(request) = match payload {
        Ok(payload) => payload,
        Err(_) => return ExamApiError::invalid_json().into_response(),
    };

    let new_exam = match NewExam::from_request(
        &request.subject,
        &request.date,
        &request.start_time,
        &request.end_time,
        request.duration.unwrap_or(f64::NAN),
        &request.pin,
        &request.url,
    ) {
        Ok(new_exam) => new_exam,
        Err(error) => return ExamApiError::validation(error.message()).into_response(),
    };

    let global_form_url = match resolve_global_form_url(&api).await {
        Ok(url) => url,
        Err(error) => return error.into_response(),
    };
    let repository = ExamRepository::new(&api.store);
    match repository.create(&new_exam).await {
        Ok(exam) => json_response(StatusCode::CREATED, exam.teacher(&global_form_url)),
        Err(ExamRepositoryError::Validation(error)) => {
            ExamApiError::validation(error.message()).into_response()
        }
        Err(error) => repository_failure(error),
    }
}

async fn delete_exam<A: ExamAuth>(
    State(api): State<ExamApi<A>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(error) = authorize_teacher(&api, &headers) {
        return error.into_response();
    }

    let repository = ExamRepository::new(&api.store);
    match repository.delete(&id).await {
        Ok(true) => json_response(StatusCode::OK, OkResponse { ok: true }),
        Ok(false) => ExamApiError::exam_not_found().into_response(),
        Err(error) => repository_failure(error),
    }
}

async fn shuffle_pin<A: ExamAuth>(
    State(api): State<ExamApi<A>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(error) = authorize_teacher(&api, &headers) {
        return error.into_response();
    }

    let global_form_url = match resolve_global_form_url(&api).await {
        Ok(url) => url,
        Err(error) => return error.into_response(),
    };
    let repository = ExamRepository::new(&api.store);
    match repository.shuffle_pin(&id).await {
        Ok(Some(exam)) => json_response(
            StatusCode::OK,
            ExamResponse {
                exam: TeacherExam::from_exam(&exam, &global_form_url),
            },
        ),
        Ok(None) => ExamApiError::exam_not_found().into_response(),
        Err(error) => repository_failure(error),
    }
}

fn repository_failure(error: ExamRepositoryError) -> Response {
    error!(error = %error, "exam repository operation failed");
    ExamApiError::internal().into_response()
}
