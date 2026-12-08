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
//! - All failures are sanitized: repository and crypto details never reach the
//!   client, and no response includes the session secret or a password hash.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    body::Bytes,
    extract::State,
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::{
    accounts::{AccountRepository, PasswordUpgradeOutcome},
    auth::{
        cookie, csrf::CsrfPolicy, guards, password, session::SessionSigner, AccountRecord,
        AuthConfig, AuthError, SessionUser,
    },
    error::ApiError,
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

const LOGIN_CACHE_TTL_MS: i64 = 2 * 24 * 60 * 60 * 1_000;
const LOGIN_CACHE_MAX_ENTRIES: usize = 1_024;

type LoginCacheMap = HashMap<(String, i64), ([u8; 32], i64)>;

#[derive(Clone, Default)]
struct VerifiedLoginCache {
    entries: Arc<Mutex<LoginCacheMap>>,
}

impl VerifiedLoginCache {
    fn digest(password: &str) -> [u8; 32] {
        Sha256::digest(password.as_bytes()).into()
    }

    fn verify(&self, account_id: &str, session_version: i64, password: &str, now_ms: i64) -> bool {
        let candidate = Self::digest(password);
        let Ok(mut guard) = self.entries.lock() else {
            return false;
        };
        let key = (account_id.to_owned(), session_version);
        let Some((stored_digest, verified_at_ms)) = guard.get(&key).copied() else {
            return false;
        };
        if now_ms.saturating_sub(verified_at_ms) > LOGIN_CACHE_TTL_MS {
            guard.remove(&key);
            return false;
        }
        stored_digest == candidate
    }

    fn insert(&self, account_id: &str, session_version: i64, password: &str, now_ms: i64) {
        let digest = Self::digest(password);
        let Ok(mut guard) = self.entries.lock() else {
            return;
        };
        if guard.len() >= LOGIN_CACHE_MAX_ENTRIES {
            guard.retain(|_, (_, ts)| now_ms.saturating_sub(*ts) <= LOGIN_CACHE_TTL_MS);
            if guard.len() >= LOGIN_CACHE_MAX_ENTRIES {
                guard.clear();
            }
        }
        guard.insert((account_id.to_owned(), session_version), (digest, now_ms));
    }
}

/// Injected dependencies for the auth HTTP handlers.
#[derive(Clone)]
pub struct AuthState {
    repository: AccountRepository,
    signer: SessionSigner,
    csrf: CsrfPolicy,
    cookie_secure: bool,
    clock: Arc<dyn Clock>,
    login_cache: VerifiedLoginCache,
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
            clock: Arc::new(SystemClock),
            login_cache: VerifiedLoginCache::default(),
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

    /// Installs a synthetic pre-upgrade hook. Local tests only.
    #[cfg(feature = "test-local")]
    pub fn with_before_password_upgrade_hook(mut self, hook: BeforePasswordUpgradeHook) -> Self {
        self.before_password_upgrade = Some(hook);
        self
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
/// Ordering follows the documented contract: JSON parse, credential check,
/// conditional password-hash upgrade, then token issuance. A weaker stored
/// hash is replaced only after the password verifies and only while the
/// account is still active at the same `session_version`; a concurrent reset
/// or revocation abandons the upgrade and the login. Malformed JSON is 400 and
/// every credential failure is the same 401.
async fn login(State(state): State<AuthState>, body: Bytes) -> Response {
    let request: LoginRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(_) => return malformed_request(),
    };

    let normalized = password::normalize_username(&request.username);

    let (account, password_upgrade) =
        match authenticate(&state, &normalized, &request.password).await {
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
    state: &AuthState,
    normalized: &str,
    supplied_password: &str,
) -> Result<Authentication, ()> {
    // Bound attacker-controlled input before hashing or querying.
    if supplied_password.len() > password::MAX_LOGIN_PASSWORD_BYTES {
        dummy_verify_off_thread(String::new()).await;
        return Ok(Authentication::Rejected);
    }
    if normalized.is_empty() || normalized.len() > password::MAX_LOGIN_USERNAME_BYTES {
        dummy_verify_off_thread(supplied_password.to_owned()).await;
        return Ok(Authentication::Rejected);
    }

    let account = state
        .repository
        .find_account_by_username(normalized)
        .await
        .map_err(|_| ())?;

    let Some(account) = account.filter(|account| account.active) else {
        dummy_verify_off_thread(supplied_password.to_owned()).await;
        return Ok(Authentication::Rejected);
    };

    let now_ms = state.clock.now_ms();
    if state.login_cache.verify(
        &account.id,
        account.session_version,
        supplied_password,
        now_ms,
    ) {
        return Ok(Authentication::Verified {
            account,
            password_upgrade: None,
        });
    }

    // Argon2id intentionally costs ~20 MiB and several milliseconds. Running
    // it on a Tokio worker stalls unrelated requests, so credential hashing
    // must stay on the blocking pool.
    let password_hash = account.password_hash.clone();
    let supplied_password_owned = supplied_password.to_owned();
    let verification = password::bounded_blocking(move || {
        password::verify_password_and_upgrade(&password_hash, &supplied_password_owned)
    })
    .await
    .map_err(|_| ())?;
    if !verification.verified {
        return Ok(Authentication::Rejected);
    }

    // A required rehash that could not be produced must not silently skip the
    // upgrade; the caller cannot prove the new policy was applied.
    if verification.rehash_required && verification.upgraded_hash.is_none() {
        return Err(());
    }

    state.login_cache.insert(
        &account.id,
        account.session_version,
        supplied_password,
        now_ms,
    );

    Ok(Authentication::Verified {
        account,
        password_upgrade: verification.upgraded_hash,
    })
}

/// Runs the unknown/inactive-account dummy hash on the blocking pool so it
/// keeps the same timing shape without occupying a runtime worker.
async fn dummy_verify_off_thread(supplied_password: String) {
    let _ = password::bounded_blocking(move || password::dummy_verify(&supplied_password)).await;
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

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
