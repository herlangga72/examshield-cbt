//! Task C1 HTTP contract tests for login, logout, and session handlers.
//!
//! These tests drive the real Axum handlers through `tower::Service::oneshot`
//! against an isolated local libSQL database. They never read `.env`, contact
//! Turso, or touch a deployed service.
//!
//! `backend/src/lib.rs` and `backend/src/auth/mod.rs` are owned by the
//! coordinator, so the production modules are wired with `#[path]` exactly like
//! the existing `tests/accounts.rs` suite. Adding
//! `pub mod handlers;` to `backend/src/auth/mod.rs` requires no test changes.
//!
//! Coverage:
//! - success status/JSON/cookie attributes for teacher login;
//! - malformed JSON, wrong password, unknown, and inactive accounts;
//! - per-username 429 with `Retry-After` and success bucket reset;
//! - session null/user shapes, tampered and expired cookies;
//! - revocation by disable, password change, and deletion;
//! - same-origin CSRF enforcement and cookie deletion on logout;
//! - secret redaction in state and response bodies;
//! - API security and `no-store` headers.

#![cfg(feature = "test-local")]
#![allow(dead_code, unused_imports)]

#[path = "../src/accounts/mod.rs"]
mod accounts;
#[path = "../src/auth/mod.rs"]
mod auth;
#[path = "../src/config.rs"]
mod config;
#[path = "../src/error.rs"]
mod error;
#[path = "../src/storage/mod.rs"]
mod storage;

#[path = "../src/auth/handlers.rs"]
mod handlers;

use std::{net::SocketAddr, sync::Arc};

use accounts::{AccountPatch, AccountRepository, NewAccount};
use auth::{AuthConfig, Role, SESSION_MAX_AGE_SECONDS};
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use config::SecretString;
use handlers::{router, AuthState, Clock};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use storage::{run_embedded_migrations, Store};
use tempfile::TempDir;
use tower::ServiceExt;

const PASSWORD: &str = "ContractGuru!23";
const CHANGED_PASSWORD: &str = "ContractGuru!24";
const SESSION_SECRET: &str = "0123456789abcdef0123456789abcdef";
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
    repo: AccountRepository,
    state: AuthState,
    router: Router,
}

async fn fixture() -> Fixture {
    fixture_at(None, false).await
}

async fn fixture_at(clock_ms: Option<i64>, secure: bool) -> Fixture {
    let dir = TempDir::new().expect("temp dir");
    let store = Store::open_local(dir.path().join("auth-http.db"))
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");

    let repo = AccountRepository::new(store);
    let state = build_state(&repo, secure, clock_ms);
    let router = router(state.clone());

    Fixture {
        _dir: dir,
        repo,
        state,
        router,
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
    let future_router = router(build_state(&fixture.repo, false, Some(future)));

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
