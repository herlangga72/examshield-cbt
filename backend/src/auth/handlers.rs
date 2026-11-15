//! HTTP login/logout/session handlers (Task C1).
//!
//! This module owns the three browser-facing auth endpoints:
//!
//! - `POST /api/login`
//! - `POST /api/logout`
//! - `GET /api/session`
//!
//! It is deliberately standalone: [`router`] returns an Axum router with the
//! full `/api/...` paths and [`api_router`] returns the same routes without the
//! `/api` prefix for `Router::nest`. State is injected explicitly through
//! [`AuthState`], so the coordinator can merge this router into the existing
//! application without this module reading process globals.
//!
//! Design notes:
//!
//! - The account repository is async while [`crate::auth::AccountDirectory`]
//!   is synchronous. Rather than block a Tokio worker inside the directory
//!   trait, login and session resolution call the async repository directly and
//!   reuse the existing primitives (`password::normalize_username`,
//!   `password::verify_password`, the dummy-hash path, `SessionSigner::sign` /
//!   `SessionSigner::verify`, and the cookie builders). The revocation check is
//!   identical to `SessionSigner::resolve_session`: reload the account, require
//!   `active`, and require the signed `session_version` to match.
//! - Login rate limiting uses the shared, Turso-backed
//!   [`SharedRateLimiter`] from [`crate::rate_limit`]. Both the address bucket
//!   and the address+username bucket are enforced across service instances.
//!   The limiter is injected explicitly through [`AuthState`]; there is no
//!   in-memory fallback. If it is not configured, login fails closed with a
//!   sanitized 503 instead of silently reverting to a per-instance limiter.
//! - Client addresses come from Axum `ConnectInfo`. Trusted-proxy /
//!   `X-Forwarded-For` handling remains router/infrastructure work.
//! - All failures are sanitized: repository and crypto details never reach the
//!   client, and no response includes the session secret or a password hash.

use std::{
    fmt,
    net::SocketAddr,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    body::Bytes,
    extract::{rejection::ExtensionRejection, ConnectInfo, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::{
    accounts::{AccountRepository, PasswordUpgradeOutcome},
    auth::{
        cookie, csrf::CsrfPolicy, guards, password, session::SessionSigner, AccountRecord,
        AuthConfig, AuthError, SessionUser,
    },
    error::ApiError,
    rate_limit::{RateLimitIdentity, RateLimitOutcome, RateLimitScope, SharedRateLimiter},
};

#[cfg(feature = "test-local")]
use std::{future::Future, pin::Pin};

/// Test-only seam that runs after credential verification and before the
/// conditional password upgrade. Synthetic races use it to commit a reset or
/// revocation at the exact point the compare-and-swap must observe. It is
/// compiled only for local tests and never wired in production.
#[cfg(feature = "test-local")]
pub type BeforePasswordUpgradeHook =
    Arc<dyn Fn(AccountRecord) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Body expected by `POST /api/login`.
#[derive(Debug, Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

/// Success body for `POST /api/login`.
#[derive(Debug, Serialize)]
struct LoginResponse {
    ok: bool,
    user: SessionUser,
}

/// Success body for `POST /api/logout`.
#[derive(Debug, Serialize)]
struct LogoutResponse {
    ok: bool,
}

/// Body for `GET /api/session`. `None` serializes as `null`.
#[derive(Debug, Serialize)]
struct SessionResponse {
    user: Option<SessionUser>,
}

/// Clock abstraction so expiry and revocation tests need no sleeping.
pub trait Clock: Send + Sync + fmt::Debug {
    fn now_ms(&self) -> i64;
}

/// Wall-clock implementation used by production wiring.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0)
    }
}

/// Injected dependencies for the auth HTTP handlers.
#[derive(Clone)]
pub struct AuthState {
    repository: AccountRepository,
    signer: SessionSigner,
    csrf: CsrfPolicy,
    cookie_secure: bool,
    shared_rate_limiter: Option<Arc<SharedRateLimiter>>,
    clock: Arc<dyn Clock>,
    #[cfg(feature = "test-local")]
    before_password_upgrade: Option<BeforePasswordUpgradeHook>,
}

impl fmt::Debug for AuthState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Repository internals and the CSRF allowlist are not secret, but the
        // state deliberately never renders the signing secret. `SessionSigner`
        // already implements a redacted `Debug`.
        f.debug_struct("AuthState")
            .field("repository", &"<account-repository>")
            .field("signer", &self.signer)
            .field("csrf", &"<csrf-policy>")
            .field("cookie_secure", &self.cookie_secure)
            .field("shared_rate_limiter", &"<shared-rate-limiter>")
            .field("clock", &"<clock>")
            .finish()
    }
}

impl AuthState {
    /// Builds state from already-validated auth objects.
    pub fn new(
        repository: AccountRepository,
        signer: SessionSigner,
        csrf: CsrfPolicy,
        cookie_secure: bool,
    ) -> Self {
        Self {
            repository,
            signer,
            csrf,
            cookie_secure,
            // Deliberately no fallback limiter: production wiring must inject
            // a shared, database-backed limiter (see `WIRING.md`).
            shared_rate_limiter: None,
            clock: Arc::new(SystemClock),
            #[cfg(feature = "test-local")]
            before_password_upgrade: None,
        }
    }

    /// Builds state from the fail-closed [`AuthConfig`] aggregate.
    ///
    /// This repeats the validation `AuthConfig::new` performed so a caller
    /// cannot accidentally pair the state with a weaker configuration.
    pub fn from_config(
        repository: AccountRepository,
        config: AuthConfig,
    ) -> Result<Self, AuthError> {
        let signer = config.signer()?;
        let csrf = config
            .csrf_policy()
            .map_err(|_| AuthError::InvalidOriginPolicy)?;
        Ok(Self::new(repository, signer, csrf, config.cookie_secure))
    }

    /// Replaces the clock. Intended for tests and deterministic expiry checks.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Injects the shared, database-backed login limiter.
    ///
    /// This is the only supported production configuration. Without it, the
    /// login handler fails closed rather than using a per-instance map that a
    /// second Cloud Run instance would not observe.
    pub fn with_shared_rate_limiter(mut self, limiter: Arc<SharedRateLimiter>) -> Self {
        self.shared_rate_limiter = Some(limiter);
        self
    }

    /// Installs a synthetic pre-upgrade hook. Local tests only.
    #[cfg(feature = "test-local")]
    pub fn with_before_password_upgrade_hook(mut self, hook: BeforePasswordUpgradeHook) -> Self {
        self.before_password_upgrade = Some(hook);
        self
    }

    /// The configured shared limiter, if the coordinator wired one.
    pub fn shared_rate_limiter(&self) -> Option<&SharedRateLimiter> {
        self.shared_rate_limiter.as_deref()
    }

    /// Repository handle, exposed so the coordinator can reuse the same store.
    pub fn repository(&self) -> &AccountRepository {
        &self.repository
    }
}

/// Routes with the full `/api/...` paths, for `Router::merge`.
pub fn router(state: AuthState) -> Router {
    Router::new().nest("/api", api_router(state))
}

/// Routes without the `/api` prefix, for `Router::nest("/api", ...)`.
pub fn api_router(state: AuthState) -> Router {
    let router = Router::new()
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/session", get(session))
        .with_state(state);

    layer_api_headers(router)
}

fn layer_api_headers(router: Router) -> Router {
    let mut router = router;
    for (name, value) in guards::SECURITY_HEADERS {
        router = router.layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        ));
    }
    router.layer(SetResponseHeaderLayer::overriding(
        header::CACHE_CONTROL,
        HeaderValue::from_static(guards::CACHE_CONTROL_NO_STORE),
    ))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `POST /api/login`
///
/// Ordering follows the documented contract: IP bucket, JSON parse, per-user
/// bucket, credential check, conditional password-hash upgrade, then token
/// issuance. A weaker stored hash is replaced only after the password verifies
/// and only while the account is still active at the same `session_version`;
/// a concurrent reset or revocation abandons the upgrade and the login.
/// Malformed JSON is 400 and every credential failure is the same 401.
///
/// A missing shared limiter and any storage failure both deny the request
/// (503 for storage, 503 for unconfigured state) before credentials are
/// checked, so a limiter outage can never be used to bypass the limit.
async fn login(
    State(state): State<AuthState>,
    connect: Result<ConnectInfo<SocketAddr>, ExtensionRejection>,
    body: Bytes,
) -> Response {
    let address = client_address(connect);
    let Some(limiter) = state.shared_rate_limiter.as_deref() else {
        tracing::error!("login rate limiter is not configured; denying login");
        return rate_limit_unavailable();
    };

    let ip_identity = RateLimitIdentity::new(&address);
    let ip_outcome = limiter
        .check(RateLimitScope::LoginByAddress, ip_identity)
        .await;
    if !ip_outcome.is_allowed() {
        return rate_limit_rejected(ip_outcome);
    }

    let request: LoginRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(_) => return malformed_request(),
    };

    let normalized = password::normalize_username(&request.username);
    let user_identity = RateLimitIdentity::new(&address).with_resource(&normalized);
    let user_outcome = limiter
        .check(RateLimitScope::LoginByUsername, user_identity)
        .await;
    if !user_outcome.is_allowed() {
        return rate_limit_rejected(user_outcome);
    }

    let (account, password_upgrade) =
        match authenticate(&state.repository, &normalized, &request.password).await {
            Ok(Authentication::Verified {
                account,
                password_upgrade,
            }) => (account, password_upgrade),
            Ok(Authentication::Rejected) => return invalid_credentials(),
            Err(()) => return ApiError::internal_message().into_response(),
        };

    if let Some(new_password_hash) = password_upgrade {
        // A synthetic hook may commit a reset or revocation here in local
        // tests. Production has no hook.
        #[cfg(feature = "test-local")]
        if let Some(hook) = &state.before_password_upgrade {
            hook(account.clone()).await;
        }

        // Compare-and-swap on the exact hash and security version that were
        // verified. If another writer reset the password, revoked the account,
        // disabled it, or replaced the hash first, nothing is written and no
        // session is issued from the now-stale credential check.
        match state
            .repository
            .upgrade_password_hash_if_current(
                &account.id,
                &account.password_hash,
                account.session_version,
                &new_password_hash,
            )
            .await
        {
            Ok(PasswordUpgradeOutcome::Applied) => {}
            Ok(PasswordUpgradeOutcome::SecurityStateChanged) => {
                tracing::warn!(
                    "password upgrade abandoned because the account security state changed"
                );
                return invalid_credentials();
            }
            Err(_) => {
                // The upgrade could not be confirmed against storage. Fail
                // closed rather than issue a session from an unverified
                // security state. The sanitized error carries no hash or
                // password.
                tracing::error!("password upgrade could not be confirmed; denying login");
                return ApiError::internal_message().into_response();
            }
        }
    }

    let token = match state.signer.sign(&account, state.clock.now_ms()) {
        Ok(token) => token,
        Err(_) => return ApiError::internal_message().into_response(),
    };

    // Both buckets are cleared only after a fully successful login, matching
    // the legacy behavior. A failed reset is logged without any identity and
    // never turns a successful credential check into an error.
    if let Err(error) = limiter
        .reset(RateLimitScope::LoginByAddress, ip_identity)
        .await
    {
        tracing::warn!(?error, "login address rate-limit reset failed");
    }
    if let Err(error) = limiter
        .reset(RateLimitScope::LoginByUsername, user_identity)
        .await
    {
        tracing::warn!(?error, "login username rate-limit reset failed");
    }

    let user = account.into_session_user();
    let cookie_header = cookie::session_cookie_header(&token, state.cookie_secure);
    with_cookies(
        (StatusCode::OK, Json(LoginResponse { ok: true, user })).into_response(),
        &[cookie_header],
    )
}

/// `POST /api/logout`
///
/// The legacy route accepted a cross-site request. The Rust target adds the
/// shared same-origin check before deleting both cookies.
async fn logout(State(state): State<AuthState>, method: Method, headers: HeaderMap) -> Response {
    if let Err(error) = check_csrf(&state, &method, &headers) {
        return csrf_rejected(error);
    }

    let cleared = cookie::cleared_session_cookie_headers(state.cookie_secure);
    with_cookies(
        (StatusCode::OK, Json(LogoutResponse { ok: true })).into_response(),
        &cleared,
    )
}

/// `GET /api/session`
///
/// Invalid, expired, tampered, disabled, deleted, and version-mismatched
/// sessions all produce `{"user":null}`. Repository failures fail closed with a
/// sanitized 500.
async fn session(State(state): State<AuthState>, headers: HeaderMap) -> Response {
    let cookie_header = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok());

    let Some(token) = cookie::session_token_from_header(cookie_header) else {
        return Json(SessionResponse { user: None }).into_response();
    };

    let Some(claims) = state.signer.verify(token, state.clock.now_ms()) else {
        return Json(SessionResponse { user: None }).into_response();
    };

    match state.repository.find_account_by_id(&claims.id).await {
        Ok(Some(account))
            if account.active && account.session_version == claims.session_version =>
        {
            Json(SessionResponse {
                user: Some(account.into_session_user()),
            })
            .into_response()
        }
        Ok(_) => Json(SessionResponse { user: None }).into_response(),
        Err(_) => ApiError::internal_message().into_response(),
    }
}

// ---------------------------------------------------------------------------
// Credential verification
// ---------------------------------------------------------------------------

/// Result of the async credential check.
enum Authentication {
    /// Password verified against the stored hash. `password_upgrade` is the
    /// fresh policy hash that must be conditionally persisted before a session
    /// is issued.
    Verified {
        account: AccountRecord,
        password_upgrade: Option<String>,
    },
    /// Every credential failure (unknown, inactive, oversized input, wrong
    /// password) after a dummy or real Argon2id verification.
    Rejected,
}

/// Async equivalent of [`password::verify_login`] over the SQL repository.
///
/// `Ok(Authentication::Rejected)` is returned for every credential failure
/// (unknown, inactive, oversized input, wrong password) after a dummy Argon2id
/// verification. `Err(())` marks a repository or hashing failure, which the
/// handler turns into a sanitized 500.
async fn authenticate(
    repository: &AccountRepository,
    normalized: &str,
    supplied_password: &str,
) -> Result<Authentication, ()> {
    // Bound attacker-controlled input before hashing or querying.
    if supplied_password.len() > password::MAX_LOGIN_PASSWORD_BYTES {
        password::dummy_verify("");
        return Ok(Authentication::Rejected);
    }
    if normalized.is_empty() || normalized.len() > password::MAX_LOGIN_USERNAME_BYTES {
        password::dummy_verify(supplied_password);
        return Ok(Authentication::Rejected);
    }

    let account = repository
        .find_account_by_username(normalized)
        .await
        .map_err(|_| ())?;

    let Some(account) = account.filter(|account| account.active) else {
        password::dummy_verify(supplied_password);
        return Ok(Authentication::Rejected);
    };

    let verification =
        password::verify_password_and_upgrade(&account.password_hash, supplied_password);
    if !verification.verified {
        return Ok(Authentication::Rejected);
    }

    // A required rehash that could not be produced must not silently skip the
    // upgrade; the caller cannot prove the new policy was applied.
    if verification.rehash_required && verification.upgraded_hash.is_none() {
        return Err(());
    }

    Ok(Authentication::Verified {
        account,
        password_upgrade: verification.upgraded_hash,
    })
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn client_address(connect: Result<ConnectInfo<SocketAddr>, ExtensionRejection>) -> String {
    connect
        .ok()
        .map(|ConnectInfo(address)| address.ip().to_string())
        .unwrap_or_default()
}

fn check_csrf(
    state: &AuthState,
    method: &Method,
    headers: &HeaderMap,
) -> Result<(), crate::auth::csrf::CsrfError> {
    let origin = header_str(headers, header::ORIGIN);
    let referer = header_str(headers, header::REFERER);
    let sec_fetch_site = header_str(headers, HeaderName::from_static("sec-fetch-site"));
    state
        .csrf
        .check(method.as_str(), origin, referer, sec_fetch_site)
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn invalid_credentials() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "message": "Username atau Password Guru Salah!" })),
    )
        .into_response()
}

fn malformed_request() -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "message": "Format permintaan tidak valid." })),
    )
        .into_response()
}

fn rate_limit_rejected(outcome: RateLimitOutcome) -> Response {
    match outcome {
        RateLimitOutcome::Limited(decision) => rate_limited(decision.retry_after_seconds),
        // Storage or clock failure: deny rather than allow login.
        RateLimitOutcome::Unavailable => rate_limit_unavailable(),
        // `is_allowed` already filtered this case; deny defensively.
        RateLimitOutcome::Allowed(_) => rate_limit_unavailable(),
    }
}

fn rate_limited(retry_after_seconds: u64) -> Response {
    let message = format!(
        "Terlalu banyak percobaan. Coba lagi dalam {} detik.",
        retry_after_seconds
    );
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({ "message": message })),
    )
        .into_response();

    if let Ok(value) = HeaderValue::from_str(&retry_after_seconds.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

/// Fail-closed response when the shared limiter is missing or unavailable.
///
/// No internal detail is exposed. `Retry-After` is always present so clients
/// back off instead of retrying immediately.
fn rate_limit_unavailable() -> Response {
    let mut response = (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(
            json!({ "message": "Layanan autentikasi sementara tidak tersedia. Coba lagi nanti." }),
        ),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

fn csrf_rejected(error: crate::auth::csrf::CsrfError) -> Response {
    let message = error.clone().message();
    let code = error.clone().code();
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::FORBIDDEN);
    (status, Json(json!({ "message": message, "code": code }))).into_response()
}

fn with_cookies(mut response: Response, cookies: &[String]) -> Response {
    for cookie in cookies {
        match HeaderValue::from_str(cookie) {
            Ok(value) => {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
            Err(_) => {
                // Cookie values are built from signed base64url tokens and
                // fixed attributes, so this is unreachable in practice. Failing
                // closed avoids emitting a malformed header.
                return ApiError::internal_message().into_response();
            }
        }
    }
    response
}
