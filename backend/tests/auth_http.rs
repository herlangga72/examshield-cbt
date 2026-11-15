//! Task C1 HTTP contract tests for login, logout, and session handlers.
//!
//! These tests drive the real Axum handlers through `tower::Service::oneshot`
//! against an isolated local libSQL database. They never read `.env`, contact
//! Turso, or touch a deployed service.
//!
//! The production modules are imported from the public `examshield_backend`
//! crate, so these tests run against exactly the code the service ships.
//!
//! Coverage:
//! - success status/JSON/cookie attributes for teacher login;
//! - malformed JSON, wrong password, unknown, and inactive accounts;
//! - per-username 429 with `Retry-After` and success bucket reset;
//! - shared counters across two independent instances of the same local DB;
//! - fail-closed behavior when the limiter is unconfigured or its storage is
//!   unavailable;
//! - bucket rows contain only opaque digests, never the address or username;
//! - session null/user shapes, tampered and expired cookies;
//! - revocation by disable, password change, and deletion;
//! - same-origin CSRF enforcement and cookie deletion on logout;
//! - secret redaction in state and response bodies;
//! - API security and `no-store` headers.

#![cfg(feature = "test-local")]
#![allow(dead_code, unused_imports)]

use examshield_backend::{accounts, auth, config, error, storage};

use auth::handlers;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use accounts::{AccountPatch, AccountRepository, NewAccount};
use auth::{AuthConfig, Role, SESSION_MAX_AGE_SECONDS};
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use config::SecretString;
use examshield_backend::rate_limit::{
    RateLimitHasher, RateLimitIdentity, RateLimitScope, SharedRateLimiter, SCHEMA_SQL,
};
use handlers::{router, AuthState, BeforePasswordUpgradeHook, Clock};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use storage::{migrate::split_statements, run_embedded_migrations, SqlValue, Store};
use tempfile::TempDir;
use tower::ServiceExt;

const PASSWORD: &str = "ContractGuru!23";
const CHANGED_PASSWORD: &str = "ContractGuru!24";
const SESSION_SECRET: &str = "0123456789abcdef0123456789abcdef";
const RATE_LIMIT_KEY: &[u8] = b"auth-http-rate-limit-key-0123456789abcdef";
const ALLOWED_ORIGIN: &str = "https://exam.example.com";
const CLIENT_IP: [u8; 4] = [10, 20, 30, 40];

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

struct FixedClock(i64);

impl std::fmt::Debug for FixedClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("FixedClock").field(&self.0).finish()
    }
}

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

struct Fixture {
    _dir: TempDir,
    db_path: PathBuf,
    store: Store,
    repo: AccountRepository,
    state: AuthState,
    router: Router,
    limiter: Arc<SharedRateLimiter>,
}

async fn fixture() -> Fixture {
    fixture_at(None, false).await
}

async fn fixture_at(clock_ms: Option<i64>, secure: bool) -> Fixture {
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("auth-http.db");
    let store = Store::open_local(&db_path)
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");
    // The migration registry is coordinator-owned, so these tests also apply
    // the committed rate-limit schema directly once. This keeps the login
    // contract verified even before the registry includes `0002`.
    ensure_rate_limit_schema(&store).await;

    let repo = AccountRepository::new(store.clone());
    let limiter = Arc::new(
        SharedRateLimiter::new(store.clone(), RATE_LIMIT_KEY).expect("build shared limiter"),
    );
    let state = build_state(&repo, secure, clock_ms).with_shared_rate_limiter(Arc::clone(&limiter));
    let router = router(state.clone());

    Fixture {
        _dir: dir,
        db_path,
        store,
        repo,
        state,
        router,
        limiter,
    }
}

async fn ensure_rate_limit_schema(store: &Store) {
    let existing = store
        .query_one(
            "SELECT count(*) AS total FROM sqlite_master \
             WHERE type = 'table' AND name = 'rate_limit_buckets'",
            &[],
        )
        .await
        .expect("inspect schema")
        .and_then(|row| row.integer("total"))
        .unwrap_or(0);
    if existing > 0 {
        return;
    }
    for statement in split_statements(SCHEMA_SQL).expect("split rate-limit schema") {
        store
            .execute(&statement, &[])
            .await
            .expect("apply rate-limit schema");
    }
}

fn build_state(repo: &AccountRepository, secure: bool, clock_ms: Option<i64>) -> AuthState {
    let config = AuthConfig::new(
        SecretString::new(SESSION_SECRET),
        secure,
        vec![ALLOWED_ORIGIN.to_owned()],
    )
    .expect("valid auth config");
    let state = AuthState::from_config(repo.clone(), config).expect("auth state");
    match clock_ms {
        Some(ms) => state.with_clock(Arc::new(FixedClock(ms))),
        None => state,
    }
}

async fn create_teacher(fixture: &Fixture, username: &str) -> String {
    fixture
        .repo
        .create(NewAccount::teacher(username, PASSWORD))
        .await
        .expect("create teacher")
        .id
}

async fn create_superadmin(fixture: &Fixture, username: &str) -> String {
    fixture
        .repo
        .create(NewAccount::with_role(username, PASSWORD, Role::Superadmin))
        .await
        .expect("create superadmin")
        .id
}

/// Inserts a row whose stored hash predates the current policy. The admin
/// repository always hashes with the current policy, so legacy rows are
/// seeded with a direct parameterized insert.
async fn insert_account_with_hash(
    fixture: &Fixture,
    id: &str,
    username: &str,
    password_hash: &str,
    active: bool,
    session_version: i64,
) {
    fixture
        .store
        .execute(
            "INSERT INTO accounts (id, username, password_hash, role, active, session_version) \
             VALUES (?1, ?2, ?3, 'teacher', ?4, ?5)",
            &[
                SqlValue::Text(id.to_owned()),
                SqlValue::Text(username.to_owned()),
                SqlValue::Text(password_hash.to_owned()),
                SqlValue::Integer(i64::from(active)),
                SqlValue::Integer(session_version),
            ],
        )
        .await
        .expect("insert synthetic legacy account");
}

async fn stored_security_state(fixture: &Fixture, id: &str) -> (String, i64, bool) {
    let row = fixture
        .store
        .query_one(
            "SELECT password_hash, session_version, active FROM accounts WHERE id = ?1",
            &[SqlValue::Text(id.to_owned())],
        )
        .await
        .expect("read stored account")
        .expect("stored account exists");
    let password_hash = row.text("password_hash").expect("hash").to_owned();
    let session_version = row.integer("session_version").expect("version");
    let active = row.integer("active").expect("active") == 1;
    (password_hash, session_version, active)
}

/// Produces an Argon2id PHC hash using the weaker parameters the legacy
/// Firestore service accepted, for the exact synthetic test password.
fn weak_legacy_hash(password: &str) -> String {
    legacy_hash_with_params(password, 8_192, 1, 1)
}

/// Produces an Argon2id PHC hash stronger than the current policy.
fn stronger_legacy_hash(password: &str) -> String {
    legacy_hash_with_params(password, 65_536, 3, 1)
}

fn legacy_hash_with_params(password: &str, memory_kib: u32, iterations: u32, lanes: u32) -> String {
    use argon2::{
        password_hash::{PasswordHasher, SaltString},
        Algorithm, Argon2, Params, Version,
    };

    let params = Params::new(memory_kib, iterations, lanes, None).expect("legacy params");
    let salt = SaltString::generate(&mut rand_core::OsRng);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password(password.as_bytes(), &salt)
        .expect("hash synthetic password")
        .to_string()
}

// ---------------------------------------------------------------------------
// HTTP helpers
// ---------------------------------------------------------------------------

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
    text: String,
}

async fn send(router: &Router, request: Request<Body>) -> Reply {
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("router response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("read body")
        .to_bytes();
    let text = String::from_utf8(bytes.to_vec()).expect("utf8 body");
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Reply {
        status,
        headers,
        body,
        text,
    }
}

fn login_request(username: &str, password: &str) -> Request<Body> {
    let body = json!({ "username": username, "password": password }).to_string();
    Request::builder()
        .method(Method::POST)
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(SocketAddr::from((CLIENT_IP, 50_000))))
        .body(Body::from(body))
        .expect("login request")
}

fn raw_login_request(body: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(SocketAddr::from((CLIENT_IP, 50_000))))
        .body(Body::from(body.to_owned()))
        .expect("raw login request")
}

fn session_request(cookie: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(Method::GET).uri("/api/session");
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    builder.body(Body::empty()).expect("session request")
}

fn logout_request(headers: &[(&str, &str)]) -> Request<Body> {
    let mut builder = Request::builder().method(Method::POST).uri("/api/logout");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Body::empty()).expect("logout request")
}

fn set_cookies(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().expect("cookie header ascii").to_owned())
        .collect()
}

fn session_cookie(headers: &HeaderMap) -> String {
    set_cookies(headers)
        .into_iter()
        .find(|cookie| cookie.starts_with("__session="))
        .map(|cookie| cookie.split(';').next().expect("cookie pair").to_owned())
        .expect("__session cookie")
}

fn retry_after(headers: &HeaderMap) -> u64 {
    headers[header::RETRY_AFTER]
        .to_str()
        .expect("retry-after header")
        .parse::<u64>()
        .expect("numeric retry-after")
}

fn tamper(token: &str) -> String {
    let mut bytes = token.as_bytes().to_vec();
    let last = bytes.last_mut().expect("non-empty token");
    *last = if *last == b'a' { b'b' } else { b'a' };
    String::from_utf8(bytes).expect("ascii token")
}

// ---------------------------------------------------------------------------
// Login success contract
// ---------------------------------------------------------------------------

#[tokio::test]
async fn valid_login_returns_contract_json_cookie_and_headers() {
    let fixture = fixture().await;
    create_teacher(&fixture, "guru").await;

    let reply = send(&fixture.router, login_request("  Guru  ", PASSWORD)).await;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body["ok"], true);
    assert_eq!(reply.body["user"]["username"], "guru");
    assert_eq!(reply.body["user"]["role"], "teacher");
    assert!(reply.body["user"]["id"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    assert!(!reply.text.contains("password"));
    assert!(!reply.text.contains("$argon2"));
    assert!(!reply.text.contains(SESSION_SECRET));

    let cookies = set_cookies(&reply.headers);
    assert_eq!(cookies.len(), 1, "login sets exactly one cookie");
    let cookie = &cookies[0];
    assert!(cookie.starts_with("__session="));
    assert!(cookie.contains("Max-Age=43200"));
    assert!(cookie.contains("Path=/"));
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Lax"));
    assert!(!cookie.contains("Secure"), "test config is insecure");

    assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(reply.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        reply.headers["referrer-policy"],
        "strict-origin-when-cross-origin"
    );
    assert_eq!(reply.headers["x-frame-options"], "DENY");
    assert!(reply.headers.contains_key("permissions-policy"));
}

#[tokio::test]
async fn production_configuration_marks_the_cookie_secure() {
    let fixture = fixture_at(None, true).await;
    create_teacher(&fixture, "guru").await;

    let reply = send(&fixture.router, login_request("guru", PASSWORD)).await;

    assert_eq!(reply.status, StatusCode::OK);
    let cookie = &set_cookies(&reply.headers)[0];
    assert!(cookie.ends_with("; Secure"), "unexpected cookie: {cookie}");
}

// ---------------------------------------------------------------------------
// Login failures
// ---------------------------------------------------------------------------

#[tokio::test]
async fn wrong_unknown_and_inactive_accounts_share_the_same_401() {
    let fixture = fixture().await;
    let teacher_id = create_teacher(&fixture, "guru").await;
    let admin_id = create_superadmin(&fixture, "admin").await;

    let wrong = send(&fixture.router, login_request("guru", "wrong-password")).await;
    let unknown = send(&fixture.router, login_request("nobody", PASSWORD)).await;

    fixture
        .repo
        .update(
            &teacher_id,
            AccountPatch {
                active: Some(false),
                ..AccountPatch::default()
            },
            &admin_id,
        )
        .await
        .expect("disable teacher");
    let inactive = send(&fixture.router, login_request("guru", PASSWORD)).await;

    for reply in [&wrong, &unknown, &inactive] {
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            reply.body,
            json!({ "message": "Username atau Password Guru Salah!" })
        );
        assert!(set_cookies(&reply.headers).is_empty());
    }
}

#[tokio::test]
async fn malformed_json_is_400_with_the_documented_message() {
    let fixture = fixture().await;

    for body in ["{", "[]", r#"{"username":"guru"}"#, ""] {
        let reply = send(&fixture.router, raw_login_request(body)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "body: {body}");
        assert_eq!(
            reply.body,
            json!({ "message": "Format permintaan tidak valid." })
        );
        assert!(set_cookies(&reply.headers).is_empty());
    }
}

#[tokio::test]
async fn per_username_bucket_returns_429_with_retry_after() {
    let fixture = fixture().await;
    create_teacher(&fixture, "guru").await;

    for attempt in 1..=5 {
        let reply = send(&fixture.router, login_request("guru", "wrong-password")).await;
        assert_eq!(
            reply.status,
            StatusCode::UNAUTHORIZED,
            "attempt {attempt} must not be limited"
        );
    }

    let limited = send(&fixture.router, login_request("guru", "wrong-password")).await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);

    let retry_after = limited.headers[header::RETRY_AFTER]
        .to_str()
        .expect("retry-after")
        .parse::<u64>()
        .expect("numeric retry-after");
    assert!(retry_after >= 1);

    let message = limited.body["message"].as_str().expect("message string");
    assert!(message.starts_with("Terlalu banyak percobaan. Coba lagi dalam "));
    assert!(message.ends_with(" detik."));
    assert!(message.contains(&retry_after.to_string()));
    assert!(set_cookies(&limited.headers).is_empty());
}

#[tokio::test]
async fn successful_login_resets_both_buckets() {
    let fixture = fixture().await;
    create_teacher(&fixture, "guru").await;

    for _ in 0..4 {
        let reply = send(&fixture.router, login_request("guru", "wrong-password")).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    }

    let success = send(&fixture.router, login_request("guru", PASSWORD)).await;
    assert_eq!(success.status, StatusCode::OK);

    for attempt in 1..=4 {
        let reply = send(&fixture.router, login_request("guru", "wrong-password")).await;
        assert_eq!(
            reply.status,
            StatusCode::UNAUTHORIZED,
            "post-reset attempt {attempt} must not be limited"
        );
    }
}

// ---------------------------------------------------------------------------
// Shared rate limiter (login only)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn login_limit_is_shared_across_independent_instances() {
    let fixture = fixture().await;
    create_teacher(&fixture, "guru").await;

    // A second Store connection and limiter simulate another Cloud Run
    // instance reading the same database file.
    let second_store = Store::open_local(&fixture.db_path)
        .await
        .expect("open second connection to the same database");
    let second_limiter = Arc::new(
        SharedRateLimiter::new(second_store.clone(), RATE_LIMIT_KEY)
            .expect("build second shared limiter"),
    );
    let second_router = router(
        build_state(&AccountRepository::new(second_store), false, None)
            .with_shared_rate_limiter(second_limiter),
    );

    // Five failures split across both instances still consume one shared
    // address+username bucket, so the sixth attempt is denied everywhere.
    for attempt in 1..=5 {
        let router = if attempt % 2 == 0 {
            &fixture.router
        } else {
            &second_router
        };
        let reply = send(router, login_request("guru", "wrong-password")).await;
        assert_eq!(
            reply.status,
            StatusCode::UNAUTHORIZED,
            "attempt {attempt} must not be limited"
        );
    }

    for router in [&fixture.router, &second_router] {
        let limited = send(router, login_request("guru", "wrong-password")).await;
        assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(retry_after(&limited.headers) >= 1);
        assert!(set_cookies(&limited.headers).is_empty());
    }
}

#[tokio::test]
async fn login_without_a_configured_limiter_fails_closed() {
    let fixture = fixture().await;
    create_teacher(&fixture, "guru").await;

    // `AuthState` has no fallback limiter: an unwired coordinator build must
    // deny login rather than silently enforce limits per instance.
    let unconfigured = router(build_state(&fixture.repo, false, None));
    let reply = send(&unconfigured, login_request("guru", PASSWORD)).await;

    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after(&reply.headers), 1);
    assert!(set_cookies(&reply.headers).is_empty());
    assert!(!reply.text.contains("rate_limit"));
    assert!(!reply.text.contains(SESSION_SECRET));
}

#[tokio::test]
async fn storage_failure_denies_login_and_preserves_retry_after() {
    let fixture = fixture().await;
    create_teacher(&fixture, "guru").await;

    fixture
        .store
        .execute("DROP TABLE rate_limit_buckets", &[])
        .await
        .expect("simulate missing rate-limit storage");

    let reply = send(&fixture.router, login_request("guru", PASSWORD)).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after(&reply.headers), 1);
    assert!(set_cookies(&reply.headers).is_empty());
    assert!(!reply.text.contains("no such table"));
    assert!(!reply.text.contains(SESSION_SECRET));
}

#[tokio::test]
async fn buckets_store_only_opaque_digests() {
    let fixture = fixture().await;
    create_teacher(&fixture, "guru").await;

    for _ in 0..3 {
        let reply = send(&fixture.router, login_request("guru", "wrong-password")).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    }

    let hasher = RateLimitHasher::new(RATE_LIMIT_KEY).expect("hasher");
    let address = CLIENT_IP
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(".");
    let expected = [
        hasher.bucket_hash(
            RateLimitScope::LoginByAddress,
            RateLimitIdentity::new(&address),
        ),
        hasher.bucket_hash(
            RateLimitScope::LoginByUsername,
            RateLimitIdentity::new(&address).with_resource("guru"),
        ),
    ];

    let rows = fixture
        .store
        .query("SELECT bucket_hash FROM rate_limit_buckets", &[])
        .await
        .expect("read buckets");
    assert_eq!(rows.len(), 2, "one address bucket and one username bucket");

    let stored = rows
        .iter()
        .map(|row| row.text("bucket_hash").expect("bucket hash").to_owned())
        .collect::<Vec<_>>();
    for hash in &stored {
        assert_eq!(hash.len(), 64);
        assert!(hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
    }
    for hash in expected {
        assert!(stored.contains(&hash), "expected digest is missing");
    }

    let joined = stored.join("\n");
    assert!(!joined.contains(&address), "raw address must not be stored");
    assert!(!joined.contains("guru"), "raw username must not be stored");
    assert!(!joined.contains(PASSWORD));
}

// ---------------------------------------------------------------------------
// Session resolution
// ---------------------------------------------------------------------------

#[tokio::test]
async fn session_returns_null_without_a_valid_cookie_and_user_with_one() {
    let fixture = fixture().await;
    create_teacher(&fixture, "guru").await;

    let anonymous = send(&fixture.router, session_request(None)).await;
    assert_eq!(anonymous.status, StatusCode::OK);
    assert_eq!(anonymous.body, json!({ "user": null }));
    assert_eq!(anonymous.headers[header::CACHE_CONTROL], "no-store");

    let login = send(&fixture.router, login_request("guru", PASSWORD)).await;
    let cookie = session_cookie(&login.headers);
    let token = cookie.trim_start_matches("__session=");

    let authenticated = send(&fixture.router, session_request(Some(&cookie))).await;
    assert_eq!(authenticated.status, StatusCode::OK);
    assert_eq!(authenticated.body["user"]["username"], "guru");
    assert_eq!(authenticated.body["user"]["role"], "teacher");
    assert_eq!(authenticated.body["user"]["id"], login.body["user"]["id"]);

    let tampered_cookie = format!("__session={}", tamper(token));
    let tampered = send(&fixture.router, session_request(Some(&tampered_cookie))).await;
    assert_eq!(tampered.body, json!({ "user": null }));

    let unrelated = send(
        &fixture.router,
        session_request(Some("other=value; __sessionx=abc")),
    )
    .await;
    assert_eq!(unrelated.body, json!({ "user": null }));

    let duplicate = send(
        &fixture.router,
        session_request(Some(&format!("{cookie}; {cookie}"))),
    )
    .await;
    assert_eq!(
        duplicate.body,
        json!({ "user": null }),
        "ambiguous duplicate cookies are rejected"
    );
}

#[tokio::test]
async fn expired_tokens_do_not_resolve() {
    let issued_at = 1_000_i64;
    let fixture = fixture_at(Some(issued_at), false).await;
    create_teacher(&fixture, "guru").await;

    let login = send(&fixture.router, login_request("guru", PASSWORD)).await;
    let cookie = session_cookie(&login.headers);

    let future = SESSION_MAX_AGE_SECONDS * 1_000 + issued_at + 5_000;
    let future_router = router(
        build_state(&fixture.repo, false, Some(future))
            .with_shared_rate_limiter(Arc::clone(&fixture.limiter)),
    );

    let reply = send(&future_router, session_request(Some(&cookie))).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, json!({ "user": null }));
}

#[tokio::test]
async fn disabling_or_changing_the_password_revokes_existing_sessions() {
    let fixture = fixture().await;
    let teacher_id = create_teacher(&fixture, "guru").await;
    let admin_id = create_superadmin(&fixture, "admin").await;

    let login = send(&fixture.router, login_request("guru", PASSWORD)).await;
    let cookie = session_cookie(&login.headers);

    fixture
        .repo
        .update(
            &teacher_id,
            AccountPatch {
                active: Some(false),
                ..AccountPatch::default()
            },
            &admin_id,
        )
        .await
        .expect("disable teacher");

    let disabled = send(&fixture.router, session_request(Some(&cookie))).await;
    assert_eq!(disabled.body, json!({ "user": null }));

    fixture
        .repo
        .update(
            &teacher_id,
            AccountPatch {
                active: Some(true),
                ..AccountPatch::default()
            },
            &admin_id,
        )
        .await
        .expect("re-enable teacher");

    let still_revoked = send(&fixture.router, session_request(Some(&cookie))).await;
    assert_eq!(
        still_revoked.body,
        json!({ "user": null }),
        "re-enabling does not restore the pre-disable session version"
    );

    let fresh_login = send(&fixture.router, login_request("guru", PASSWORD)).await;
    let fresh_cookie = session_cookie(&fresh_login.headers);

    fixture
        .repo
        .update(
            &teacher_id,
            AccountPatch {
                password: Some(CHANGED_PASSWORD.to_owned()),
                ..AccountPatch::default()
            },
            &admin_id,
        )
        .await
        .expect("change password");

    let after_password_change = send(&fixture.router, session_request(Some(&fresh_cookie))).await;
    assert_eq!(after_password_change.body, json!({ "user": null }));

    let old_password = send(&fixture.router, login_request("guru", PASSWORD)).await;
    assert_eq!(old_password.status, StatusCode::UNAUTHORIZED);
    let new_password = send(&fixture.router, login_request("guru", CHANGED_PASSWORD)).await;
    assert_eq!(new_password.status, StatusCode::OK);
}

#[tokio::test]
async fn deleting_an_account_revokes_its_session() {
    let fixture = fixture().await;
    let teacher_id = create_teacher(&fixture, "guru").await;
    let admin_id = create_superadmin(&fixture, "admin").await;

    let login = send(&fixture.router, login_request("guru", PASSWORD)).await;
    let cookie = session_cookie(&login.headers);

    fixture
        .repo
        .delete(&teacher_id, &admin_id)
        .await
        .expect("delete teacher");

    let reply = send(&fixture.router, session_request(Some(&cookie))).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, json!({ "user": null }));
}

// ---------------------------------------------------------------------------
// Logout and CSRF
// ---------------------------------------------------------------------------

#[tokio::test]
async fn logout_requires_a_same_origin_request() {
    let fixture = fixture().await;

    let missing = send(&fixture.router, logout_request(&[])).await;
    assert_eq!(missing.status, StatusCode::FORBIDDEN);
    assert_eq!(missing.body["code"], "csrf-rejected");
    assert_eq!(missing.body["message"], "Permintaan lintas asal ditolak.");
    assert!(set_cookies(&missing.headers).is_empty());

    let foreign = send(
        &fixture.router,
        logout_request(&[("origin", "https://evil.example.com")]),
    )
    .await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN);
    assert_eq!(foreign.body["code"], "csrf-rejected");

    let prefetch = send(
        &fixture.router,
        logout_request(&[("origin", ALLOWED_ORIGIN), ("sec-fetch-site", "cross-site")]),
    )
    .await;
    assert_eq!(prefetch.status, StatusCode::FORBIDDEN);
    assert_eq!(prefetch.body["code"], "csrf-rejected");
}

#[tokio::test]
async fn same_origin_logout_deletes_both_session_cookies() {
    let fixture = fixture().await;

    let reply = send(
        &fixture.router,
        logout_request(&[("origin", ALLOWED_ORIGIN)]),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, json!({ "ok": true }));
    assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");

    let cookies = set_cookies(&reply.headers);
    assert_eq!(cookies.len(), 2);
    assert!(cookies[0].starts_with("__session=;"));
    assert!(cookies[1].starts_with("examshield_session=;"));
    for cookie in &cookies {
        assert!(cookie.contains("Max-Age=0"));
        assert!(cookie.contains("Path=/"));
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("SameSite=Lax"));
        assert!(!cookie.contains("Secure"));
    }
}

#[tokio::test]
async fn allowlisted_referer_is_accepted_and_secure_logout_marks_cookies() {
    let fixture = fixture_at(None, true).await;

    let reply = send(
        &fixture.router,
        logout_request(&[("referer", "https://exam.example.com/teacher")]),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, json!({ "ok": true }));
    for cookie in set_cookies(&reply.headers) {
        assert!(cookie.ends_with("; Secure"), "unexpected cookie: {cookie}");
    }
}

// ---------------------------------------------------------------------------
// Secret handling
// ---------------------------------------------------------------------------

#[tokio::test]
async fn state_and_responses_never_render_the_session_secret() {
    let fixture = fixture().await;
    create_teacher(&fixture, "guru").await;

    let debug = format!("{:?}", fixture.state);
    assert!(!debug.contains(SESSION_SECRET));
    assert!(debug.contains("SessionSigner([redacted])"));

    let login = send(&fixture.router, login_request("guru", PASSWORD)).await;
    let cookie = session_cookie(&login.headers);
    let session = send(&fixture.router, session_request(Some(&cookie))).await;
    let logout = send(
        &fixture.router,
        logout_request(&[("origin", ALLOWED_ORIGIN)]),
    )
    .await;

    for reply in [&login, &session, &logout] {
        assert!(!reply.text.contains(SESSION_SECRET));
        assert!(!reply.text.contains(PASSWORD_HASH_MARKER));
    }
}

const PASSWORD_HASH_MARKER: &str = "$argon2id$";

// ---------------------------------------------------------------------------
// Login-time password-hash upgrade
// ---------------------------------------------------------------------------

#[tokio::test]
async fn login_upgrades_a_weaker_legacy_hash_after_success() {
    let fixture = fixture().await;
    let account_id = "legacy-upgrade-account";
    let legacy_hash = weak_legacy_hash(PASSWORD);
    insert_account_with_hash(&fixture, account_id, "legacy", &legacy_hash, true, 0).await;
    assert!(auth::password::password_needs_rehash(&legacy_hash));

    let reply = send(&fixture.router, login_request("legacy", PASSWORD)).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body["user"]["username"], "legacy");
    assert!(!reply.text.contains(PASSWORD_HASH_MARKER));
    assert!(!reply.text.contains(PASSWORD));

    let (stored_hash, session_version, active) = stored_security_state(&fixture, account_id).await;
    assert!(active);
    assert_ne!(stored_hash, legacy_hash, "weak hash was replaced");
    assert!(auth::password::verify_password(&stored_hash, PASSWORD));
    assert!(!auth::password::password_needs_rehash(&stored_hash));
    assert_eq!(
        session_version, 0,
        "a parameter-only rehash must not revoke sessions"
    );

    let cookie = session_cookie(&reply.headers);
    let session = send(&fixture.router, session_request(Some(&cookie))).await;
    assert_eq!(session.body["user"]["username"], "legacy");
}

#[tokio::test]
async fn login_with_a_current_policy_hash_does_not_rewrite_it() {
    let fixture = fixture().await;
    let account_id = "current-policy-account";
    let current_hash = auth::password::hash_password(PASSWORD).expect("current-policy hash");
    insert_account_with_hash(&fixture, account_id, "current", &current_hash, true, 0).await;

    let reply = send(&fixture.router, login_request("current", PASSWORD)).await;
    assert_eq!(reply.status, StatusCode::OK);

    let (stored_hash, session_version, _) = stored_security_state(&fixture, account_id).await;
    assert_eq!(
        stored_hash, current_hash,
        "current hash must be left intact"
    );
    assert_eq!(session_version, 0);
}

#[tokio::test]
async fn login_accepts_a_stronger_hash_without_downgrading_it() {
    let fixture = fixture().await;
    let account_id = "stronger-policy-account";
    let strong_hash = stronger_legacy_hash(PASSWORD);
    insert_account_with_hash(&fixture, account_id, "stronger", &strong_hash, true, 0).await;

    let reply = send(&fixture.router, login_request("stronger", PASSWORD)).await;
    assert_eq!(reply.status, StatusCode::OK);

    let (stored_hash, session_version, _) = stored_security_state(&fixture, account_id).await;
    assert_eq!(
        stored_hash, strong_hash,
        "a stronger-than-policy hash must never be downgraded"
    );
    assert_eq!(session_version, 0);
}

#[tokio::test]
async fn concurrent_password_reset_wins_over_the_upgrade_and_issues_no_session() {
    let fixture = fixture().await;
    let account_id = "legacy-reset-race";
    let legacy_hash = weak_legacy_hash(PASSWORD);
    insert_account_with_hash(&fixture, account_id, "legacyrace", &legacy_hash, true, 0).await;

    // Interpose the reset between successful verification and the conditional
    // upgrade write. This deterministically exercises the race the CAS exists
    // to lose safely.
    let repo = fixture.repo.clone();
    let id = account_id.to_owned();
    let hook: BeforePasswordUpgradeHook = Arc::new(move |_account| {
        let repo = repo.clone();
        let id = id.clone();
        Box::pin(async move {
            repo.update(
                &id,
                AccountPatch {
                    password: Some(CHANGED_PASSWORD.to_owned()),
                    ..AccountPatch::default()
                },
                &id,
            )
            .await
            .expect("concurrent password reset");
        })
    });
    let racing_router = router(
        build_state(&fixture.repo, false, None)
            .with_shared_rate_limiter(Arc::clone(&fixture.limiter))
            .with_before_password_upgrade_hook(hook),
    );

    let reply = send(&racing_router, login_request("legacyrace", PASSWORD)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        reply.body,
        json!({ "message": "Username atau Password Guru Salah!" })
    );
    assert!(
        set_cookies(&reply.headers).is_empty(),
        "a stale credential must not receive a session"
    );
    assert!(!reply.text.contains(PASSWORD_HASH_MARKER));

    let (stored_hash, session_version, active) = stored_security_state(&fixture, account_id).await;
    assert!(active);
    assert_eq!(
        session_version, 1,
        "only the reset changed the security version"
    );
    assert!(auth::password::verify_password(
        &stored_hash,
        CHANGED_PASSWORD
    ));
    assert!(!auth::password::verify_password(&stored_hash, PASSWORD));
}

#[tokio::test]
async fn concurrent_disable_wins_over_the_upgrade_and_issues_no_session() {
    let fixture = fixture().await;
    let account_id = "legacy-disable-race";
    let legacy_hash = weak_legacy_hash(PASSWORD);
    insert_account_with_hash(&fixture, account_id, "legacydisable", &legacy_hash, true, 0).await;

    let store = fixture.store.clone();
    let id = account_id.to_owned();
    let hook: BeforePasswordUpgradeHook = Arc::new(move |_account| {
        let store = store.clone();
        let id = id.clone();
        Box::pin(async move {
            store
                .execute(
                    "UPDATE accounts SET active = 0, \
                     session_version = session_version + 1 WHERE id = ?1",
                    &[SqlValue::Text(id)],
                )
                .await
                .expect("concurrent disable");
        })
    });
    let racing_router = router(
        build_state(&fixture.repo, false, None)
            .with_shared_rate_limiter(Arc::clone(&fixture.limiter))
            .with_before_password_upgrade_hook(hook),
    );

    let reply = send(&racing_router, login_request("legacydisable", PASSWORD)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert!(set_cookies(&reply.headers).is_empty());

    let (stored_hash, session_version, active) = stored_security_state(&fixture, account_id).await;
    assert!(!active);
    assert_eq!(session_version, 1);
    assert_eq!(
        stored_hash, legacy_hash,
        "a revoked account must not be upgraded"
    );
}

#[tokio::test]
async fn wrong_password_never_upgrades_a_weak_hash() {
    let fixture = fixture().await;
    let account_id = "legacy-wrong-password";
    let legacy_hash = weak_legacy_hash(PASSWORD);
    insert_account_with_hash(&fixture, account_id, "legacywrong", &legacy_hash, true, 0).await;

    let reply = send(
        &fixture.router,
        login_request("legacywrong", "not-the-password"),
    )
    .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert!(set_cookies(&reply.headers).is_empty());

    let (stored_hash, session_version, _) = stored_security_state(&fixture, account_id).await;
    assert_eq!(stored_hash, legacy_hash);
    assert_eq!(session_version, 0);
}

#[tokio::test]
async fn inactive_account_with_a_weak_hash_is_never_upgraded() {
    let fixture = fixture().await;
    let account_id = "legacy-inactive";
    let legacy_hash = weak_legacy_hash(PASSWORD);
    insert_account_with_hash(
        &fixture,
        account_id,
        "legacyinactive",
        &legacy_hash,
        false,
        0,
    )
    .await;

    let reply = send(&fixture.router, login_request("legacyinactive", PASSWORD)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert!(set_cookies(&reply.headers).is_empty());

    let (stored_hash, session_version, active) = stored_security_state(&fixture, account_id).await;
    assert!(!active);
    assert_eq!(stored_hash, legacy_hash);
    assert_eq!(session_version, 0);
}

#[tokio::test]
async fn unconfirmable_upgrade_fails_closed_without_issuing_a_session() {
    let fixture = fixture().await;
    let account_id = "legacy-storage-failure";
    let legacy_hash = weak_legacy_hash(PASSWORD);
    insert_account_with_hash(&fixture, account_id, "legacystorage", &legacy_hash, true, 0).await;

    let store = fixture.store.clone();
    let hook: BeforePasswordUpgradeHook = Arc::new(move |_account| {
        let store = store.clone();
        Box::pin(async move {
            store
                .execute("DROP TABLE accounts", &[])
                .await
                .expect("simulate storage failure during upgrade");
        })
    });
    let failing_router = router(
        build_state(&fixture.repo, false, None)
            .with_shared_rate_limiter(Arc::clone(&fixture.limiter))
            .with_before_password_upgrade_hook(hook),
    );

    let reply = send(&failing_router, login_request("legacystorage", PASSWORD)).await;
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        set_cookies(&reply.headers).is_empty(),
        "an unconfirmed upgrade must not issue a session"
    );
    assert!(!reply.text.contains(PASSWORD_HASH_MARKER));
    assert!(!reply.text.contains(PASSWORD));
    assert!(!reply.text.contains("accounts"));
    assert!(!reply.text.contains(SESSION_SECRET));
}
