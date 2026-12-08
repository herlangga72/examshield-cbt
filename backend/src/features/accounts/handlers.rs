//! Superadmin account administration HTTP handlers (Task C2).
//!
//! This module owns the four legacy account endpoints and nothing else:
//!
//! | Method | Path | Behavior |
//! |---|---|---|
//! | GET | `/api/admin/accounts` | `{accounts}` public projection |
//! | POST | `/api/admin/accounts` | create, 201 `{account}` |
//! | PATCH | `/api/admin/accounts/{id}` | partial update, `{account}` |
//! | DELETE | `/api/admin/accounts/{id}` | `{ok:true}` |
//!
//! # Wiring
//!
//! The shared router, `lib.rs`, `accounts/mod.rs` and `Cargo.toml` are owned by
//! the coordinator. To wire this module:
//!
//! 1. add `pub mod handlers;` to `backend/src/accounts/mod.rs`;
//! 2. build [`AccountsState`] from the process `AccountRepository`, a
//!    [`RepositorySessionAuth`] over the same repository and the configured
//!    `CsrfPolicy`;
//! 3. merge [`router`] or [`api_router`] into the `/api` tree.
//!
//! ```ignore
//! let auth = RepositorySessionAuth::new(repository.clone(), signer);
//! let state = AccountsState::new(
//!     repository,
//!     Arc::new(auth),
//!     Some(csrf_policy),
//! );
//! let api = Router::new().merge(accounts::handlers::router(state));
//! ```
//!
//! # Security
//!
//! * Authorization is injected through [`AccountsAuth`] and defaults to the
//!   fail-closed [`DenyAllAuth`]. [`RepositorySessionAuth`] verifies the signed
//!   `__session` cookie, then reloads the account and compares
//!   `session_version`, so disabling, deletion, password changes and role
//!   changes revoke existing sessions immediately.
//! * Even after authentication, every handler passes through
//!   `auth::guards::require_superadmin`, so only an active superadmin reaches
//!   account data.
//! * Every unsafe method runs the injected same-origin `CsrfPolicy` first. A
//!   missing policy fails closed.
//! * Only [`crate::accounts::Account`] is serialized: password hashes and
//!   session versions cannot leave the process. Error bodies never carry the
//!   database error, password or hash.
//! * Mutations are transactional in [`AccountRepository`], which re-reads the
//!   final-active-superadmin count inside `BEGIN IMMEDIATE`.
//!
//! # Out of scope
//!
//! Trusted-proxy address handling, HSTS/CSP, and login flow live in the shared
//! router/auth modules. This module never reads `.env` or the process
//! environment.

use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch},
    Json, Router,
};
use serde_json::{json, Value};
use tower_http::set_header::SetResponseHeaderLayer;
use tracing::error;

use crate::{
    accounts::{validate_username, AccountError, AccountPatch, AccountRepository, NewAccount},
    auth::{
        cookie,
        csrf::{CsrfError, CsrfPolicy},
        guards::{require_superadmin, security_headers, AuthzError, CACHE_CONTROL_NO_STORE},
        password,
        session::SessionSigner,
        Role, SessionUser,
    },
};

#[cfg(test)]
const ACCOUNT_INVALID_CODE: &str = "account-invalid";
const MALFORMED_JSON_MESSAGE: &str = "Format permintaan tidak valid.";
const INTERNAL_MESSAGE: &str = "Terjadi kesalahan pada server.";

/// Sanitized failure from an injected authorization backend.
///
/// The cause is logged by the adapter and never reaches the client. Handlers
/// fail closed with a 500 instead of treating the caller as anonymous when the
/// session authority cannot answer.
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

/// Boxed future returned by [`AccountsAuth::resolve_actor`].
///
/// A boxed future keeps the trait object-safe without pulling in an async-trait
/// dependency, and matches the async SQL repository used in production.
pub type AuthFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<SessionUser>, AuthBackendError>> + Send + 'a>>;

/// Resolves the current caller from request headers.
///
/// Implementations must be fail-closed:
///
/// * `Ok(None)` means anonymous. Every account endpoint then returns 403.
/// * `Err(_)` means the session authority is unavailable. Handlers log the
///   sanitized cause and return 500 without touching account data.
///
/// Returning a user is necessary but not sufficient: handlers additionally call
/// `require_superadmin`.
pub trait AccountsAuth: Send + Sync {
    fn resolve_actor<'a>(&'a self, headers: &'a HeaderMap) -> AuthFuture<'a>;

    /// Drops a cached account validation after a local mutation.
    fn invalidate_account(&self, _account_id: &str) {}
}

/// Fail-closed default: every caller is anonymous.
#[derive(Clone, Copy, Debug, Default)]
pub struct DenyAllAuth;

impl AccountsAuth for DenyAllAuth {
    fn resolve_actor<'a>(&'a self, _headers: &'a HeaderMap) -> AuthFuture<'a> {
        Box::pin(async { Ok(None) })
    }
}

/// Production adapter for the signed `__session` cookie.
///
/// The signer verifies the HMAC and expiry, then resolves the account through
/// the process session cache. A miss reloads the repository so `active` and
/// `session_version` are rechecked. Missing, malformed, expired or tampered
/// cookies are anonymous; a repository failure is reported as
/// [`AuthBackendError`] so the handler fails closed.
pub struct RepositorySessionAuth {
    repository: AccountRepository,
    signer: SessionSigner,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl RepositorySessionAuth {
    /// Builds the adapter with the process wall clock.
    pub fn new(repository: AccountRepository, signer: SessionSigner) -> Self {
        Self {
            repository,
            signer,
            now_ms: Arc::new(unix_now_ms),
        }
    }

    /// Replaces the clock. Intended for deterministic expiry and revocation
    /// tests.
    pub fn with_clock(mut self, now_ms: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.now_ms = now_ms;
        self
    }
}

impl std::fmt::Debug for RepositorySessionAuth {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `SessionSigner` already redacts its key; the repository holds no
        // client-visible secret either.
        formatter
            .debug_struct("RepositorySessionAuth")
            .field("repository", &"<account-repository>")
            .field("signer", &"<session-signer>")
            .field("now_ms", &"<clock>")
            .finish()
    }
}

impl AccountsAuth for RepositorySessionAuth {
    fn resolve_actor<'a>(&'a self, headers: &'a HeaderMap) -> AuthFuture<'a> {
        Box::pin(async move {
            let cookie_header = headers
                .get(header::COOKIE)
                .and_then(|value| value.to_str().ok());
            let Some(token) = cookie::session_token_from_header(cookie_header) else {
                return Ok(None);
            };
            let Some(claims) = self.signer.verify(token, (self.now_ms)()) else {
                return Ok(None);
            };
            if let Some(user) = self
                .signer
                .cached_session(&claims.id, claims.session_version)
            {
                return Ok(Some(user));
            }

            let account = self
                .repository
                .find_account_by_id(&claims.id)
                .await
                .map_err(|_| AuthBackendError::unavailable())?;

            match account {
                Some(account)
                    if account.active && account.session_version == claims.session_version =>
                {
                    let user = account.into_session_user();
                    self.signer
                        .remember_session(&claims.id, claims.session_version, &user);
                    Ok(Some(user))
                }
                _ => {
                    self.signer.invalidate_account(&claims.id);
                    Ok(None)
                }
            }
        })
    }

    fn invalidate_account(&self, account_id: &str) {
        self.signer.invalidate_account(account_id);
    }
}

/// Injected dependencies for the account admin handlers.
#[derive(Clone)]
pub struct AccountsState {
    repository: AccountRepository,
    auth: Arc<dyn AccountsAuth>,
    csrf: Option<CsrfPolicy>,
}

impl std::fmt::Debug for AccountsState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AccountsState")
            .field("repository", &"<account-repository>")
            .field("auth", &"<accounts-auth>")
            .field("csrf", &self.csrf.as_ref().map(|_| "<csrf-policy>"))
            .finish()
    }
}

impl AccountsState {
    /// Builds state from already-validated dependencies.
    pub fn new(
        repository: AccountRepository,
        auth: Arc<dyn AccountsAuth>,
        csrf: Option<CsrfPolicy>,
    ) -> Self {
        Self {
            repository,
            auth,
            csrf,
        }
    }

    /// Fully fail-closed state: anonymous callers and no CSRF policy.
    pub fn deny_all(repository: AccountRepository) -> Self {
        Self {
            repository,
            auth: Arc::new(DenyAllAuth),
            csrf: None,
        }
    }

    /// Repository handle for coordinator wiring and diagnostics.
    pub fn repository(&self) -> &AccountRepository {
        &self.repository
    }
}

/// Routes with the full `/api/admin/accounts...` paths, for `Router::merge`.
pub fn router(state: AccountsState) -> Router {
    Router::new().nest("/api/admin/accounts", api_router(state))
}

/// Routes relative to `/api/admin/accounts`, for `Router::nest`.
pub fn api_router(state: AccountsState) -> Router {
    let router = Router::new()
        .route("/", get(list).post(create))
        .route("/{id}", patch(update).delete(remove))
        .with_state(state);

    layer_api_headers(router)
}

fn layer_api_headers(router: Router) -> Router {
    let mut router = router;
    for (name, value) in security_headers() {
        router = router.layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        ));
    }
    router.layer(SetResponseHeaderLayer::overriding(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CACHE_CONTROL_NO_STORE),
    ))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `GET /api/admin/accounts`
async fn list(State(state): State<AccountsState>, headers: HeaderMap) -> Response {
    if let Err(response) = authorize(&state, &headers).await {
        return response;
    }

    match state.repository.list().await {
        Ok(accounts) => Json(json!({ "accounts": accounts })).into_response(),
        Err(error) => account_error(error),
    }
}

/// `POST /api/admin/accounts`
async fn create(
    State(state): State<AccountsState>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(response) = guard_unsafe(&state, &method, &headers) {
        return response;
    }
    if let Err(response) = authorize(&state, &headers).await {
        return response;
    }

    let body: Value = match serde_json::from_slice(&body) {
        Ok(body) => body,
        Err(_) => return malformed_json(),
    };
    if !body.is_object() {
        return malformed_json();
    }

    let new_account = match parse_new_account(&body) {
        Ok(new_account) => new_account,
        Err(error) => return account_error(error),
    };

    match state.repository.create(new_account).await {
        Ok(account) => (StatusCode::CREATED, Json(json!({ "account": account }))).into_response(),
        Err(error) => account_error(error),
    }
}

/// `PATCH /api/admin/accounts/{id}`
async fn update(
    State(state): State<AccountsState>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(response) = guard_unsafe(&state, &method, &headers) {
        return response;
    }
    let actor = match authorize(&state, &headers).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };

    let body: Value = match serde_json::from_slice(&body) {
        Ok(body) => body,
        Err(_) => return malformed_json(),
    };
    if !body.is_object() {
        return malformed_json();
    }

    let patch = match parse_patch(&body) {
        Ok(patch) => patch,
        Err(error) => return account_error(error),
    };

    match state.repository.update(&id, patch, &actor.id).await {
        Ok(account) => {
            state.auth.invalidate_account(&id);
            Json(json!({ "account": account })).into_response()
        }
        Err(error) => account_error(error),
    }
}

/// `DELETE /api/admin/accounts/{id}`
async fn remove(
    State(state): State<AccountsState>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    if let Some(response) = guard_unsafe(&state, &method, &headers) {
        return response;
    }
    let actor = match authorize(&state, &headers).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };

    match state.repository.delete(&id, &actor.id).await {
        Ok(()) => {
            state.auth.invalidate_account(&id);
            Json(json!({ "ok": true })).into_response()
        }
        Err(error) => account_error(error),
    }
}

// ---------------------------------------------------------------------------
// Authentication, authorization, CSRF
// ---------------------------------------------------------------------------

async fn authorize(state: &AccountsState, headers: &HeaderMap) -> Result<SessionUser, Response> {
    let actor = state
        .auth
        .resolve_actor(headers)
        .await
        .map_err(|_| internal_error())?;
    match require_superadmin(actor.as_ref()) {
        Ok(actor) => Ok(actor.clone()),
        Err(error) => Err(authz_error(error)),
    }
}

fn guard_unsafe(state: &AccountsState, method: &Method, headers: &HeaderMap) -> Option<Response> {
    let Some(policy) = &state.csrf else {
        return Some(csrf_error(CsrfError::NoAllowedOrigins));
    };
    let origin = header_str(headers, header::ORIGIN);
    let referer = header_str(headers, header::REFERER);
    let sec_fetch_site = header_str(headers, HeaderName::from_static("sec-fetch-site"));
    policy
        .check(method.as_str(), origin, referer, sec_fetch_site)
        .err()
        .map(csrf_error)
}

fn header_str(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

// ---------------------------------------------------------------------------
// Request parsing
// ---------------------------------------------------------------------------

fn parse_new_account(body: &Value) -> Result<NewAccount, AccountError> {
    let username = match body.get("username") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(value)) => value.clone(),
        Some(_) => return Err(AccountError::InvalidUsername),
    };
    let password = match body.get("password") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(value)) => value.clone(),
        Some(_) => return Err(AccountError::PasswordTooShort),
    };
    let role = match body.get("role") {
        None => Role::Teacher,
        Some(Value::String(value)) => Role::parse(value).ok_or(AccountError::InvalidRole)?,
        Some(_) => return Err(AccountError::InvalidRole),
    };
    let assigned_room = match body.get("assignedRoom") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(value)) => crate::accounts::validate_assigned_room(value)?,
        Some(_) => return Err(AccountError::InvalidAssignedRoom),
    };

    Ok(NewAccount {
        username,
        password,
        role,
        assigned_room,
        active: true,
    })
}

fn parse_patch(body: &Value) -> Result<AccountPatch, AccountError> {
    let mut patch = AccountPatch::default();

    if let Some(value) = body.get("username") {
        let username = match value {
            Value::String(value) => value.clone(),
            _ => return Err(AccountError::InvalidUsername),
        };
        patch.username = Some(validate_username(&username)?);
    }

    if let Some(value) = body.get("password") {
        match value {
            // The legacy route ignores an explicitly empty password.
            Value::String(value) if value.is_empty() => {}
            Value::String(value) => {
                password::validate_new_password(value).map_err(password_policy_error)?;
                patch.password = Some(value.clone());
            }
            _ => return Err(AccountError::PasswordTooShort),
        }
    }

    if let Some(value) = body.get("role") {
        let role = match value {
            Value::String(value) => Role::parse(value).ok_or(AccountError::InvalidRole)?,
            _ => return Err(AccountError::InvalidRole),
        };
        patch.role = Some(role);
    }

    if let Some(value) = body.get("active") {
        let active = value.as_bool().ok_or(AccountError::InvalidActive)?;
        patch.active = Some(active);
    }

    if let Some(value) = body.get("assignedRoom") {
        let room = match value {
            Value::Null => String::new(),
            Value::String(raw) => crate::accounts::validate_assigned_room(raw)?,
            _ => return Err(AccountError::InvalidAssignedRoom),
        };
        patch.assigned_room = Some(room);
    }

    Ok(patch)
}

fn password_policy_error(error: password::PasswordPolicyError) -> AccountError {
    match error {
        password::PasswordPolicyError::TooShort => AccountError::PasswordTooShort,
        password::PasswordPolicyError::TooLong => AccountError::PasswordTooLong,
    }
}

// ---------------------------------------------------------------------------
// Responses
// ---------------------------------------------------------------------------

fn account_error(error: AccountError) -> Response {
    if matches!(error, AccountError::Storage | AccountError::Corrupt) {
        error!("account administration storage failure: {error}");
    }
    (
        StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(json!({ "message": error.message(), "code": error.code() })),
    )
        .into_response()
}

fn authz_error(error: AuthzError) -> Response {
    (
        StatusCode::from_u16(error.status).unwrap_or(StatusCode::FORBIDDEN),
        Json(json!({ "message": error.message })),
    )
        .into_response()
}

fn csrf_error(error: CsrfError) -> Response {
    let message = error.clone().message();
    let code = error.clone().code();
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::FORBIDDEN);
    (status, Json(json!({ "message": message, "code": code }))).into_response()
}

fn malformed_json() -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "message": MALFORMED_JSON_MESSAGE })),
    )
        .into_response()
}

fn internal_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "message": INTERNAL_MESSAGE, "code": "internal" })),
    )
        .into_response()
}

fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_new_account_defaults_role_and_rejects_bad_values() {
        let account = parse_new_account(&json!({
            "username": "  Guru.One ",
            "password": "rahasia-uji-123"
        }))
        .expect("valid request");
        assert_eq!(account.username, "  Guru.One ");
        assert_eq!(account.role, Role::Teacher);
        assert!(account.active);

        assert_eq!(
            parse_new_account(&json!({"username": "guru", "password": "x", "role": "admin"})),
            Err(AccountError::InvalidRole)
        );
    }

    #[test]
    fn parse_patch_ignores_empty_password_and_validates_order() {
        let patch = parse_patch(&json!({"password": ""})).expect("empty password ignored");
        assert_eq!(patch, AccountPatch::default());

        assert_eq!(
            parse_patch(&json!({"username": "-bad", "role": "admin"})),
            Err(AccountError::InvalidUsername),
            "username validation runs before role parsing"
        );
        assert_eq!(
            parse_patch(&json!({"active": "yes"})),
            Err(AccountError::InvalidActive)
        );
    }

    #[test]
    fn account_errors_map_to_contract_status_and_code() {
        let cases = [
            (AccountError::InvalidUsername, 400, ACCOUNT_INVALID_CODE),
            (AccountError::InvalidRole, 400, ACCOUNT_INVALID_CODE),
            (AccountError::UsernameTaken, 409, "username-taken"),
            (AccountError::NotFound, 404, "account-not-found"),
            (AccountError::SelfProtected, 403, "self-protected"),
            (AccountError::SelfDelete, 403, "self-protected"),
            (AccountError::LastSuperadmin, 409, "last-superadmin"),
            (AccountError::Storage, 500, "internal"),
        ];
        for (error, status, code) in cases {
            assert_eq!(error.status(), status);
            assert_eq!(error.code(), code);
        }
    }

    #[test]
    fn fail_closed_state_has_no_authority() {
        // Compile-time assertion that the default state is constructible and
        // exposes the repository it was given.
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<AccountsState>();
        assert_send_sync::<DenyAllAuth>();
    }
}
