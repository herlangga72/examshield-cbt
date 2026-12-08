//! Standalone Axum teacher attempt mutation handlers (Task D3).
//!
//! This module owns the four teacher-only attempt mutations:
//!
//! | Method | Path | Behavior |
//! |---|---|---|
//! | POST | `/api/attempts/{id}/extend` | add 1-120 minutes, revive expired |
//! | POST | `/api/attempts/{id}/force-end` | finish with the teacher reason |
//! | POST | `/api/attempts/{id}/teacher-unlock` | clear strikes, rotate code |
//! | POST | `/api/attempts/{id}/unlock-code` | rotate code, keep strikes |
//!
//! # Wiring
//!
//! The shared router, `lib.rs` and `attempts/mod.rs` are owned by the
//! coordinator. To wire this module:
//!
//! 1. add `pub mod teacher_handlers;` to `backend/src/attempts/mod.rs`;
//! 2. build a [`TeacherApi`] with the process `Store`, a [`TeacherAuth`]
//!    adapter, and a fail-closed [`CsrfPolicy`];
//! 3. merge [`TeacherApi::router`] into the `/api` router.
//!
//! ```rust,ignore
//! let csrf = CsrfPolicy::new(config.allowed_origins.clone())?;
//! let auth = SignedSessionTeacherAuth::new(signer, directory, unix_now_ms);
//! let api = TeacherApi::new(store.clone(), auth, csrf);
//! let routes = api.router(); // full `/api/attempts/...` paths
//! ```
//!
//! # Security
//!
//! * Every route is a state-changing `POST`. A same-origin CSRF guard runs
//!   before authorization, so a forged cross-origin request never reaches the
//!   account store or the transaction.
//! * [`TeacherAuth`] is injected and fails closed. [`DenyAllTeacherAuth`]
//!   returns no actor, every handler then applies
//!   [`crate::auth::guards::require_teacher`], and an unavailable backend is a
//!   sanitized 500 rather than an implicit allow.
//! * [`SignedSessionTeacherAuth`] verifies the `__session` HMAC, reloads the
//!   account, and enforces `active` plus `session_version` on every request.
//! * The clock and unlock-code generator are injected. Tests never sleep and
//!   never depend on `OsRng`; production uses [`SystemClock`] and
//!   [`SecureUnlockCodes`].
//! * Responses return the closed [`TeacherAttemptBody`] projection. It includes
//!   the teacher-only `unlockCode` but never `clientId` or session material.
//!
//! # Atomicity
//!
//! Every mutation goes through [`AttemptRepository`], which applies the pure
//! lifecycle transition, the guarded attempt update and the audit log insert in
//! one `BEGIN IMMEDIATE` transaction. A denied or replayed request therefore
//! never leaves a misleading audit row, and an accepted event always has
//! exactly one durable log entry.
//!
//! # Out of scope
//!
//! The student `/unlock` endpoint lives in
//! [`crate::attempts::student_handlers`]. This module never reads `.env` or the
//! process environment.

use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use rand_core::{OsRng, RngCore};
use serde::Serialize;
use serde_json::{json, Value};
use tracing::error;

use crate::{
    attempts::{
        cache::AttemptCache,
        lifecycle::AttemptError,
        model::{
            effective_status, is_locked_with, normalize_exam_room, remaining_seconds,
            rotate_unlock_code, Attempt, AttemptStatus,
        },
        repository::{AttemptRepository, AttemptRepositoryError},
    },
    auth::{
        csrf::{CsrfError, CsrfPolicy},
        guards::{require_teacher, security_headers, CACHE_CONTROL_NO_STORE},
        session::SessionSigner,
        AccountDirectory, AuthError, SessionUser,
    },
    exams::time::format_utc_iso,
    settings::{PolicyCache, SupervisionPolicy},
    storage::Store,
    webhook::{dispatch_events, EventWebhookDispatcher},
};

/// Sanitized failure from the injected authorization backend.
///
/// The real cause is logged by the adapter but never reaches the client.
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
/// * `Ok(None)` means anonymous; the handler returns the documented 401.
/// * `Err(_)` means the session authority could not answer; the handler logs
///   the cause and returns a sanitized 500 without touching the database.
///
/// Returning a user is necessary but not sufficient: every handler additionally
/// calls `require_teacher`, so only `teacher` and `superadmin` pass.
pub trait TeacherAuth: Send + Sync {
    fn resolve_actor(&self, headers: &HeaderMap) -> Result<Option<SessionUser>, AuthBackendError>;
}

/// Fail-closed default authorization: every caller is anonymous.
///
/// Use this adapter for tests or when no session authority is configured. All
/// teacher mutations then return the documented 401.
#[derive(Clone, Copy, Debug, Default)]
pub struct DenyAllTeacherAuth;

impl TeacherAuth for DenyAllTeacherAuth {
    fn resolve_actor(&self, _headers: &HeaderMap) -> Result<Option<SessionUser>, AuthBackendError> {
        Ok(None)
    }
}

/// Production adapter for the signed `__session` cookie.
///
/// The signer verifies the HMAC and expiry, then reloads the account through
/// the directory to enforce `active` and `session_version` on every request.
pub struct SignedSessionTeacherAuth<D, C> {
    signer: SessionSigner,
    directory: Arc<D>,
    now_ms: C,
}

impl<D, C> SignedSessionTeacherAuth<D, C> {
    pub fn new(signer: SessionSigner, directory: Arc<D>, now_ms: C) -> Self {
        Self {
            signer,
            directory,
            now_ms,
        }
    }
}

impl<D, C> TeacherAuth for SignedSessionTeacherAuth<D, C>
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
                    "teacher authorization backend unavailable; failing closed"
                );
                AuthBackendError::unavailable()
            })
    }
}

/// Wall clock in Unix milliseconds for [`SignedSessionTeacherAuth::new`].
pub fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Clock abstraction so tests advance deadlines without sleeping.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

/// Production wall clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        unix_now_ms()
    }
}

/// Source of rotated six-digit unlock codes.
///
/// Implementations must return digits; [`rotate_unlock_code`] normalizes the
/// value, enforces six digits, and falls back to a deterministic increment when
/// the source keeps returning the previous code.
pub trait UnlockCodeSource: Send + Sync {
    fn next_code(&self) -> String;
}

/// Cryptographically secure production code source.
#[derive(Clone, Copy, Debug, Default)]
pub struct SecureUnlockCodes;

impl UnlockCodeSource for SecureUnlockCodes {
    fn next_code(&self) -> String {
        let mut rng = OsRng;
        let limit = 1_000_000_u32;
        // Rejection sampling keeps all million values equally likely.
        let zone = u32::MAX - (u32::MAX % limit);
        loop {
            let value = rng.next_u32();
            if value < zone {
                return format!("{:06}", value % limit);
            }
        }
    }
}

/// Shared state for the teacher attempt endpoints.
///
/// Cheap to clone: the store clones internally, and the auth, clock and code
/// source sit behind `Arc`.
pub struct TeacherApi<A> {
    store: Store,
    auth: Arc<A>,
    csrf: CsrfPolicy,
    clock: Arc<dyn Clock>,
    codes: Arc<dyn UnlockCodeSource>,
    webhook: Option<Arc<dyn EventWebhookDispatcher>>,
    policy: PolicyCache,
    cache: AttemptCache,
}

impl<A> Clone for TeacherApi<A> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            auth: Arc::clone(&self.auth),
            csrf: self.csrf.clone(),
            clock: Arc::clone(&self.clock),
            codes: Arc::clone(&self.codes),
            webhook: self.webhook.as_ref().map(Arc::clone),
            policy: self.policy.clone(),
            cache: self.cache.clone(),
        }
    }
}

impl<A: TeacherAuth> TeacherApi<A> {
    /// Builds handler state. Authentication and a non-empty origin allowlist
    /// are required, never defaulted open.
    pub fn new(store: Store, auth: A, csrf: CsrfPolicy) -> Self {
        Self {
            store,
            auth: Arc::new(auth),
            csrf,
            clock: Arc::new(SystemClock),
            codes: Arc::new(SecureUnlockCodes),
            webhook: None,
            policy: PolicyCache::new(),
            cache: AttemptCache::new(),
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Shares the process policy cache with this API.
    pub fn with_policy(mut self, policy: PolicyCache) -> Self {
        self.policy = policy;
        self
    }

    /// Shares the process heartbeat snapshot cache.
    pub fn with_attempt_cache(mut self, cache: AttemptCache) -> Self {
        self.cache = cache;
        self
    }

    fn repository(&self) -> AttemptRepository {
        AttemptRepository::new(self.store.clone())
            .with_policy(self.policy.clone())
            .with_attempt_cache(self.cache.clone())
    }

    pub fn with_unlock_codes(mut self, codes: Arc<dyn UnlockCodeSource>) -> Self {
        self.codes = codes;
        self
    }

    /// Injects the best-effort webhook dispatcher.
    ///
    /// Committed audit events are enqueued before the response is written.
    /// Delivery is never awaited and cannot change the request outcome.
    pub fn with_webhook_dispatcher<D>(mut self, dispatcher: Arc<D>) -> Self
    where
        D: EventWebhookDispatcher + 'static,
    {
        self.webhook = Some(dispatcher);
        self
    }

    /// Injects an optional dispatcher, for router wiring that may disable
    /// delivery when the TLS client cannot be constructed.
    pub fn with_optional_webhook_dispatcher<D>(mut self, dispatcher: Option<Arc<D>>) -> Self
    where
        D: EventWebhookDispatcher + 'static,
    {
        self.webhook = dispatcher.map(|dispatcher| dispatcher as Arc<dyn EventWebhookDispatcher>);
        self
    }

    /// Builds the teacher sub-router with full `/api/attempts/...` paths.
    ///
    /// Axum 0.8 path syntax is used (`{id}`).
    pub fn router(self) -> Router
    where
        A: 'static,
    {
        let mut router = Router::new()
            .route("/api/attempts/{id}/extend", post(extend::<A>))
            .route("/api/attempts/{id}/force-end", post(force_end::<A>))
            .route(
                "/api/attempts/{id}/teacher-unlock",
                post(teacher_unlock::<A>),
            )
            .route("/api/attempts/{id}/unlock-code", post(unlock_code::<A>))
            .with_state(self);

        for (name, value) in security_headers() {
            router = router.layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            ));
        }
        // Attempt payloads include live codes and counters; never cache them.
        router.layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static(CACHE_CONTROL_NO_STORE),
        ))
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    fn rotated_code(&self, previous: Option<&str>) -> String {
        let codes = Arc::clone(&self.codes);
        rotate_unlock_code(previous.unwrap_or(""), move || codes.next_code())
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn extend<A: TeacherAuth>(
    State(api): State<TeacherApi<A>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    payload: Result<Json<Value>, JsonRejection>,
) -> Response {
    let actor = match guard(&api, &headers) {
        Ok(actor) => actor,
        Err(error) => return error.into_response(),
    };

    let Json(body) = match payload {
        Ok(payload) => payload,
        Err(_) => return TeacherApiError::invalid_json().into_response(),
    };

    // Legacy `Number(body.minutes)`: numeric strings and booleans coerce, while
    // fractional or non-numeric values become a failed range check.
    let minutes = coerce_number_as_integer(body.get("minutes")).unwrap_or(i64::MIN);
    let reason = field_string(&body, "reason");

    let repository = api.repository();
    if let Err(error) = ensure_room_access(&repository, &id, &actor).await {
        return error.into_response();
    }
    match repository.extend(&id, minutes, &reason, api.now()).await {
        Ok(result) => {
            dispatch_webhook(&api, &result.events);
            let policy = api.policy.get(&api.store).await;
            let body =
                TeacherAttemptBody::from_attempt_with_policy(&result.attempt, api.now(), &policy);
            json_response(StatusCode::OK, json!({ "ok": true, "attempt": body }))
        }
        Err(error) => repository_failure(error, api.webhook.as_ref()),
    }
}

async fn force_end<A: TeacherAuth>(
    State(api): State<TeacherApi<A>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let actor = match guard(&api, &headers) {
        Ok(actor) => actor,
        Err(error) => return error.into_response(),
    };

    let repository = api.repository();
    if let Err(error) = ensure_room_access(&repository, &id, &actor).await {
        return error.into_response();
    }
    match repository.force_end(&id, api.now()).await {
        Ok(result) => {
            dispatch_webhook(&api, &result.events);
            let policy = api.policy.get(&api.store).await;
            let body =
                TeacherAttemptBody::from_attempt_with_policy(&result.attempt, api.now(), &policy);
            json_response(StatusCode::OK, json!({ "ok": true, "attempt": body }))
        }
        Err(error) => repository_failure(error, api.webhook.as_ref()),
    }
}

async fn teacher_unlock<A: TeacherAuth>(
    State(api): State<TeacherApi<A>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let actor = match guard(&api, &headers) {
        Ok(actor) => actor,
        Err(error) => return error.into_response(),
    };

    let repository = api.repository();
    // The pre-read only supplies the previous code to the rotation helper. The
    // state decision and code write still happen under the repository's
    // serialized transaction.
    let previous = match repository.get(&id).await {
        Ok(attempt) => attempt,
        Err(error) => return repository_failure(error, api.webhook.as_ref()),
    };
    if let Some(room) = actor.scoped_room() {
        if previous
            .as_ref()
            .is_some_and(|attempt| !room_matches(&attempt.exam_room, room))
        {
            return TeacherApiError::forbidden_room().into_response();
        }
    }
    let code = api.rotated_code(
        previous
            .as_ref()
            .and_then(|item| item.unlock_code.as_deref()),
    );

    match repository.teacher_unlock(&id, &code, api.now()).await {
        Ok(result) => {
            dispatch_webhook(&api, &result.events);
            let policy = api.policy.get(&api.store).await;
            let body =
                TeacherAttemptBody::from_attempt_with_policy(&result.attempt, api.now(), &policy);
            json_response(StatusCode::OK, json!({ "ok": true, "attempt": body }))
        }
        Err(error) => repository_failure(error, api.webhook.as_ref()),
    }
}

async fn unlock_code<A: TeacherAuth>(
    State(api): State<TeacherApi<A>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let actor = match guard(&api, &headers) {
        Ok(actor) => actor,
        Err(error) => return error.into_response(),
    };

    let repository = api.repository();
    let previous = match repository.get(&id).await {
        Ok(attempt) => attempt,
        Err(error) => return repository_failure(error, api.webhook.as_ref()),
    };
    if let Some(room) = actor.scoped_room() {
        if previous
            .as_ref()
            .is_some_and(|attempt| !room_matches(&attempt.exam_room, room))
        {
            return TeacherApiError::forbidden_room().into_response();
        }
    }
    let code = api.rotated_code(
        previous
            .as_ref()
            .and_then(|item| item.unlock_code.as_deref()),
    );

    match repository.refresh_unlock_code(&id, &code, api.now()).await {
        Ok(result) => {
            dispatch_webhook(&api, &result.events);
            let policy = api.policy.get(&api.store).await;
            let body =
                TeacherAttemptBody::from_attempt_with_policy(&result.attempt, api.now(), &policy);
            json_response(StatusCode::OK, json!({ "ok": true, "attempt": body }))
        }
        Err(error) => repository_failure(error, api.webhook.as_ref()),
    }
}

// ---------------------------------------------------------------------------
// Guards
// ---------------------------------------------------------------------------

/// CSRF first, then authorization.
///
/// A forged cross-origin request is rejected before the account directory is
/// consulted. A same-origin request with no valid session gets the documented
/// teacher 401.
fn guard<A: TeacherAuth>(
    api: &TeacherApi<A>,
    headers: &HeaderMap,
) -> Result<SessionUser, TeacherApiError> {
    check_csrf(api, headers)?;

    let actor = api.auth.resolve_actor(headers).map_err(|_| {
        error!("teacher authorization backend unavailable; failing closed");
        TeacherApiError::internal()
    })?;
    require_teacher(actor.as_ref())
        .cloned()
        .map_err(|_| TeacherApiError::teacher_required())
}

async fn ensure_room_access(
    repository: &AttemptRepository,
    attempt_id: &str,
    actor: &SessionUser,
) -> Result<(), TeacherApiError> {
    let Some(room) = actor.scoped_room() else {
        return Ok(());
    };
    let existing = repository
        .get(attempt_id)
        .await
        .map_err(|_| TeacherApiError::internal())?;
    if existing.is_some_and(|attempt| !room_matches(&attempt.exam_room, room)) {
        return Err(TeacherApiError::forbidden_room());
    }
    Ok(())
}

/// Compares a stored room (possibly written before normalization) with the
/// already-normalized room assigned to the actor.
fn room_matches(stored_room: &str, assigned_room: &str) -> bool {
    normalize_exam_room(stored_room) == assigned_room
}

fn check_csrf<A: TeacherAuth>(
    api: &TeacherApi<A>,
    headers: &HeaderMap,
) -> Result<(), TeacherApiError> {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    api.csrf
        .check(
            "POST",
            header("origin"),
            header("referer"),
            header("sec-fetch-site"),
        )
        .map_err(|error: CsrfError| {
            let status = error.clone().status();
            TeacherApiError::new(
                StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN),
                error.clone().message(),
                Some(error.code()),
            )
        })
}

// ---------------------------------------------------------------------------
// Response projection
// ---------------------------------------------------------------------------

/// Closed teacher-facing attempt shape.
///
/// Timestamps are ISO-8601 UTC strings, matching the legacy contract, while
/// `deadline` stays Unix milliseconds. `clientId`, session data and PINs are
/// deliberately absent.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TeacherAttemptBody {
    pub id: String,
    pub exam_id: String,
    pub subject: String,
    pub student_name: String,
    pub nisn: String,
    pub exam_room: String,
    pub status: AttemptStatus,
    pub deadline: i64,
    pub remaining_seconds: i64,
    pub violations: u32,
    pub strikes: u32,
    pub unlock_count: u32,
    pub extension_count: u32,
    pub ended_at: Option<String>,
    pub exit_reason: Option<String>,
    pub started_at: String,
    pub created_at: String,
    pub updated_at: String,
    pub resume_count: u32,
    pub extended_ms: i64,
    pub last_extended_at: Option<String>,
    pub last_extension_reason: Option<String>,
    pub locked: bool,
    pub unlock_code: Option<String>,
    pub last_violation_at: Option<String>,
    pub last_violation_reason: Option<String>,
}

impl TeacherAttemptBody {
    pub fn from_attempt(attempt: &Attempt, now: i64) -> Self {
        Self::from_attempt_with_policy(attempt, now, &SupervisionPolicy::default())
    }

    /// Renders with the configured strike threshold.
    pub fn from_attempt_with_policy(
        attempt: &Attempt,
        now: i64,
        policy: &SupervisionPolicy,
    ) -> Self {
        Self {
            id: attempt.id.clone(),
            exam_id: attempt.exam_id.clone(),
            subject: attempt.subject.clone(),
            student_name: attempt.student_name.clone(),
            nisn: attempt.nisn.clone(),
            exam_room: attempt.exam_room.clone(),
            status: effective_status(attempt, now),
            deadline: attempt.deadline,
            remaining_seconds: remaining_seconds(attempt, now),
            violations: attempt.violations,
            strikes: attempt.strikes,
            unlock_count: attempt.unlock_count,
            extension_count: attempt.extension_count,
            ended_at: attempt.ended_at.map(format_utc_iso),
            exit_reason: attempt.exit_reason.clone(),
            started_at: format_utc_iso(attempt.started_at),
            created_at: format_utc_iso(attempt.created_at),
            updated_at: format_utc_iso(attempt.updated_at),
            resume_count: attempt.resume_count,
            extended_ms: attempt.extended_ms,
            last_extended_at: attempt.last_extended_at.map(format_utc_iso),
            last_extension_reason: attempt.last_extension_reason.clone(),
            locked: is_locked_with(attempt, policy),
            unlock_code: attempt.unlock_code.clone(),
            last_violation_at: attempt.last_violation_at.map(format_utc_iso),
            last_violation_reason: attempt.last_violation_reason.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TeacherApiError {
    status: StatusCode,
    message: &'static str,
    code: Option<&'static str>,
}

impl TeacherApiError {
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
            "Terjadi kesalahan pada server.",
            None,
        )
    }

    fn teacher_required() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Akses guru diperlukan.", None)
    }

    fn forbidden_room() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "Akses ditolak: siswa ini berada di ruang ujian lain.",
            Some("room-forbidden"),
        )
    }

    fn invalid_json() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "Format permintaan tidak valid.",
            None,
        )
    }
}

#[derive(Debug, Serialize)]
struct ErrorBody<'a> {
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'a str>,
}

impl IntoResponse for TeacherApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                message: self.message,
                code: self.code,
            }),
        )
            .into_response()
    }
}

fn repository_failure(
    error: AttemptRepositoryError,
    webhook: Option<&Arc<dyn EventWebhookDispatcher>>,
) -> Response {
    match error {
        AttemptRepositoryError::Domain(domain) => {
            // A domain error may represent a committed transition plus its
            // audit rows. Enqueue exactly once before mapping the error.
            let _ = dispatch_events(webhook, &domain.events);
            domain_failure(domain).into_response()
        }
        other => {
            error!(error = %other, "teacher attempt repository operation failed");
            TeacherApiError::internal().into_response()
        }
    }
}

fn dispatch_webhook<A>(api: &TeacherApi<A>, events: &[crate::attempts::lifecycle::AttemptEvent]) {
    let _ = dispatch_events(api.webhook.as_ref(), events);
}

fn domain_failure(error: AttemptError) -> TeacherApiError {
    TeacherApiError::new(
        StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        error.message,
        Some(error.code),
    )
}

fn json_response(status: StatusCode, value: impl Serialize) -> Response {
    (status, Json(value)).into_response()
}

// ---------------------------------------------------------------------------
// Request helpers
// ---------------------------------------------------------------------------

/// Mirrors `String(value ?? '')` for JSON request fields.
fn field_string(body: &Value, key: &str) -> String {
    match body.get(key) {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Null) | None => String::new(),
        Some(Value::Bool(value)) => value.to_string(),
        Some(Value::Number(value)) => value.to_string(),
        Some(other) => other.to_string(),
    }
}

/// Mirrors `Number(value)` followed by `Number.isInteger` for the `minutes`
/// field. Missing, null, non-finite, fractional and non-numeric values return
/// `None`, which the lifecycle reports as `invalid-minutes`.
fn coerce_number_as_integer(value: Option<&Value>) -> Option<i64> {
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

    let number = match value {
        Some(Value::Number(number)) => number.as_f64()?,
        // JavaScript `Number("")` is 0, `Number("   ")` is 0, and numeric
        // strings are accepted.
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                0.0
            } else {
                text.parse::<f64>().ok()?
            }
        }
        Some(Value::Bool(true)) => 1.0,
        Some(Value::Bool(false)) | Some(Value::Null) | None => 0.0,
        Some(Value::Array(values)) if values.is_empty() => 0.0,
        Some(Value::Array(values)) if values.len() == 1 => {
            coerce_number_as_integer(values.first()).map(|value| value as f64)?
        }
        Some(Value::Array(_)) | Some(Value::Object(_)) => return None,
    };

    if !number.is_finite()
        || number.fract() != 0.0
        || number.abs() > MAX_SAFE_INTEGER
        || number < i64::MIN as f64
        || number > i64::MAX as f64
    {
        return None;
    }
    Some(number as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attempts::{
        lifecycle::{INVALID_MINUTES_MESSAGE, TEACHER_UNLOCK_REASON, UNLOCK_CODE_REFRESH_REASON},
        model::MAX_VIOLATION_REASON_LENGTH,
    };

    #[test]
    fn minutes_coercion_matches_javascript_number_semantics() {
        assert_eq!(coerce_number_as_integer(Some(&json!(5))), Some(5));
        assert_eq!(coerce_number_as_integer(Some(&json!("5"))), Some(5));
        assert_eq!(coerce_number_as_integer(Some(&json!(" 5 "))), Some(5));
        assert_eq!(coerce_number_as_integer(Some(&json!(true))), Some(1));
        assert_eq!(coerce_number_as_integer(Some(&json!(false))), Some(0));
        assert_eq!(coerce_number_as_integer(Some(&json!(null))), Some(0));
        assert_eq!(coerce_number_as_integer(None), Some(0));
        assert_eq!(coerce_number_as_integer(Some(&json!(5.5))), None);
        assert_eq!(coerce_number_as_integer(Some(&json!("abc"))), None);
        assert_eq!(coerce_number_as_integer(Some(&json!([]))), Some(0));
        assert_eq!(coerce_number_as_integer(Some(&json!([5]))), Some(5));
    }

    #[test]
    fn teacher_reason_limit_is_two_hundred_characters() {
        // The lifecycle truncates with the same shared constant this module
        // imports, so the two layers cannot drift.
        assert_eq!(MAX_VIOLATION_REASON_LENGTH, 200);
        assert_eq!(TEACHER_UNLOCK_REASON, "Kunci layar dibuka oleh guru");
        assert_eq!(
            UNLOCK_CODE_REFRESH_REASON,
            "Kode kunci layar diperbarui oleh guru"
        );
        assert_eq!(
            INVALID_MINUTES_MESSAGE,
            "Tambahan waktu harus antara 1 dan 120 menit."
        );
    }
}
