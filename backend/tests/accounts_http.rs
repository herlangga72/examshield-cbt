//! Task C2 superadmin account HTTP contract tests.
//!
//! These tests drive the real Axum handlers through `tower::Service::oneshot`
//! against an isolated local libSQL database. They never read `.env`, contact
//! Turso, or touch a deployed service.
//!
//! `backend/src/lib.rs` and `backend/src/accounts/mod.rs` are owned by the
//! coordinator, so the production modules are wired with `#[path]` exactly like
//! the existing `tests/accounts.rs` and `tests/auth_http.rs` suites. Adding
//! `pub mod handlers;` to `backend/src/accounts/mod.rs` and merging
//! [`handlers::router`] into the shared `/api` router requires no test changes.
//!
//! Coverage:
//! - superadmin-only access, anonymous and teacher denial, tampered cookies;
//! - same-origin CSRF enforcement for POST, PATCH and DELETE;
//! - create/list/patch/delete success shapes and normalized usernames;
//! - validation statuses and `account-invalid` / `username-taken` codes;
//! - public projections never expose password hashes or session versions;
//! - self demotion/disable/delete protection and final-active-superadmin
//!   protection;
//! - real session revocation after password change, role change, disable and
//!   delete through the SQL repository;
//! - API security headers and `cache-control: no-store` on every response.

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

#[path = "../src/accounts/handlers.rs"]
mod handlers;

use std::{future::Future, pin::Pin, sync::Arc};

use accounts::{Account, AccountRepository, NewAccount};
use auth::{AccountRecord, Role, SessionUser};
use axum::{
    body::Body,
    http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode},
    Router,
};
use config::SecretString;
use handlers::{AccountsAuth, AccountsState, AuthBackendError, AuthFuture, RepositorySessionAuth};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use storage::{run_embedded_migrations, Store};
use tempfile::TempDir;
use tower::ServiceExt;

const PASSWORD: &str = "ContractGuru!23";
const CHANGED_PASSWORD: &str = "ContractGuru!24";
const SESSION_SECRET: &str = "0123456789abcdef0123456789abcdef";
const ALLOWED_ORIGIN: &str = "https://exam.example.com";
const OTHER_ORIGIN: &str = "https://evil.example.net";
const NOW_MS: i64 = 1_760_000_000_000;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

struct Fixture {
    _dir: TempDir,
    repo: AccountRepository,
    signer: auth::session::SessionSigner,
    router: Router,
}

async fn base_repository() -> (TempDir, AccountRepository) {
    let dir = TempDir::new().expect("temp dir");
    let store = Store::open_local(dir.path().join("accounts-http.db"))
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");
    (dir, AccountRepository::new(store))
}

fn signer() -> auth::session::SessionSigner {
    auth::session::SessionSigner::new(SecretString::new(SESSION_SECRET))
        .expect("strong test secret")
}

async fn real_fixture() -> Fixture {
    let (dir, repo) = base_repository().await;
    let signer = signer();
    let auth =
        RepositorySessionAuth::new(repo.clone(), signer.clone()).with_clock(Arc::new(|| NOW_MS));
    let state = AccountsState::new(
        repo.clone(),
        Arc::new(auth),
        Some(auth::csrf::CsrfPolicy::new([ALLOWED_ORIGIN]).expect("valid CSRF policy")),
    );
    let router = handlers::router(state);
    Fixture {
        _dir: dir,
        repo,
        signer,
        router,
    }
}

/// Builds a router whose injected auth always yields `actor`.
///
/// Used only to exercise the final-active-superadmin branch: a real signed
/// actor is itself an active superadmin, so with a second target the count is
/// never one. The trait is server-injected and trusted; tests stand in for the
/// process wiring.
async fn injected_fixture(actor: Option<SessionUser>) -> Fixture {
    let (dir, repo) = base_repository().await;
    let signer = signer();
    let state = AccountsState::new(
        repo.clone(),
        Arc::new(FixedAuth(actor)),
        Some(auth::csrf::CsrfPolicy::new([ALLOWED_ORIGIN]).expect("valid CSRF policy")),
    );
    let router = handlers::router(state);
    Fixture {
        _dir: dir,
        repo,
        signer,
        router,
    }
}

struct FixedAuth(Option<SessionUser>);

impl AccountsAuth for FixedAuth {
    fn resolve_actor<'a>(&'a self, _headers: &'a HeaderMap) -> AuthFuture<'a> {
        let actor = self.0.clone();
        Box::pin(async move { Ok(actor) })
    }
}

// ---------------------------------------------------------------------------
// Account and token helpers
// ---------------------------------------------------------------------------

async fn create_account(fixture: &Fixture, username: &str, password: &str, role: Role) -> Account {
    fixture
        .repo
        .create(NewAccount::with_role(username, password, role))
        .await
        .expect("create account")
}

async fn create_superadmin(fixture: &Fixture, username: &str) -> Account {
    create_account(fixture, username, PASSWORD, Role::Superadmin).await
}

async fn token_for(fixture: &Fixture, id: &str) -> String {
    let record: AccountRecord = fixture
        .repo
        .find_account_by_id(id)
        .await
        .expect("lookup account")
        .expect("account exists");
    fixture.signer.sign(&record, NOW_MS).expect("sign session")
}

fn session_user(account: &Account) -> SessionUser {
    SessionUser {
        id: account.id.clone(),
        username: account.username.clone(),
        role: account.role,
    }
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

fn request(
    method: Method,
    path: &str,
    body: Option<&Value>,
    token: Option<&str>,
    origin: Option<&str>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        builder = builder.header(header::COOKIE, format!("{}= {}", auth::COOKIE_NAME, token));
    }
    if let Some(origin) = origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(body).expect("serialize request"),
            ))
            .expect("request"),
        None => builder.body(Body::empty()).expect("request"),
    }
}

async fn get(fixture: &Fixture, token: Option<&str>) -> Reply {
    send(
        &fixture.router,
        request(Method::GET, "/api/admin/accounts", None, token, None),
    )
    .await
}

async fn post(fixture: &Fixture, token: Option<&str>, origin: Option<&str>, body: &Value) -> Reply {
    send(
        &fixture.router,
        request(
            Method::POST,
            "/api/admin/accounts",
            Some(body),
            token,
            origin,
        ),
    )
    .await
}

async fn post_raw(fixture: &Fixture, token: &str, raw: &str) -> Reply {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/admin/accounts")
        .header(header::COOKIE, format!("{}= {}", auth::COOKIE_NAME, token))
        .header(header::ORIGIN, ALLOWED_ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(raw.to_owned()))
        .expect("request");
    send(&fixture.router, request).await
}

async fn patch(
    fixture: &Fixture,
    token: &str,
    origin: Option<&str>,
    id: &str,
    body: &Value,
) -> Reply {
    send(
        &fixture.router,
        request(
            Method::PATCH,
            &format!("/api/admin/accounts/{id}"),
            Some(body),
            Some(token),
            origin,
        ),
    )
    .await
}

async fn delete(fixture: &Fixture, token: &str, origin: Option<&str>, id: &str) -> Reply {
    send(
        &fixture.router,
        request(
            Method::DELETE,
            &format!("/api/admin/accounts/{id}"),
            None,
            Some(token),
            origin,
        ),
    )
    .await
}

fn assert_contract_headers(reply: &Reply) {
    assert_eq!(
        reply.headers.get("x-content-type-options"),
        Some(&HeaderValue::from_static("nosniff"))
    );
    assert_eq!(
        reply.headers.get("x-frame-options"),
        Some(&HeaderValue::from_static("DENY"))
    );
    assert_eq!(
        reply.headers.get("cache-control"),
        Some(&HeaderValue::from_static("no-store"))
    );
    assert_eq!(
        reply.headers.get("referrer-policy"),
        Some(&HeaderValue::from_static("strict-origin-when-cross-origin"))
    );
}

fn assert_no_secret(text: &str) {
    let lower = text.to_ascii_lowercase();
    assert!(
        !lower.contains("password_hash") && !lower.contains("passwordhash"),
        "response leaked a password hash field: {text}"
    );
    assert!(
        !lower.contains("session_version") && !lower.contains("sessionversion"),
        "response leaked a session version field: {text}"
    );
    assert!(
        !text.contains("$argon2"),
        "response leaked an Argon2 hash: {text}"
    );
    assert!(
        !text.contains(PASSWORD) && !text.contains(CHANGED_PASSWORD),
        "response leaked a plaintext password: {text}"
    );
}

// ---------------------------------------------------------------------------
// Authorization
// ---------------------------------------------------------------------------

#[tokio::test]
async fn anonymous_and_teacher_callers_are_denied_with_403() {
    let fixture = real_fixture().await;
    let teacher = create_account(&fixture, "guru.satu", PASSWORD, Role::Teacher).await;
    let teacher_token = token_for(&fixture, &teacher.id).await;

    let anonymous = get(&fixture, None).await;
    assert_eq!(anonymous.status, StatusCode::FORBIDDEN);
    assert_eq!(anonymous.body["message"], "Akses superadmin diperlukan.");
    assert_contract_headers(&anonymous);

    let denied = get(&fixture, Some(&teacher_token)).await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(denied.body["message"], "Akses superadmin diperlukan.");
    assert_contract_headers(&denied);
}

#[tokio::test]
async fn tampered_or_unknown_sessions_are_treated_as_anonymous() {
    let fixture = real_fixture().await;

    let tampered = get(&fixture, Some("not-a-signed-token")).await;
    assert_eq!(tampered.status, StatusCode::FORBIDDEN);
    assert_eq!(tampered.body["message"], "Akses superadmin diperlukan.");
}

#[tokio::test]
async fn unsafe_requests_require_a_same_origin_header() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let token = token_for(&fixture, &actor.id).await;
    let body = json!({"username": "guru.baru", "password": PASSWORD});

    let missing = post(&fixture, Some(&token), None, &body).await;
    assert_eq!(missing.status, StatusCode::FORBIDDEN);
    assert_eq!(missing.body["code"], "csrf-rejected");
    assert_contract_headers(&missing);

    let cross_site = post(&fixture, Some(&token), Some(OTHER_ORIGIN), &body).await;
    assert_eq!(cross_site.status, StatusCode::FORBIDDEN);
    assert_eq!(cross_site.body["code"], "csrf-rejected");

    let patch_missing = patch(&fixture, &token, None, &actor.id, &json!({"active": true})).await;
    assert_eq!(patch_missing.status, StatusCode::FORBIDDEN);
    assert_eq!(patch_missing.body["code"], "csrf-rejected");

    let delete_missing = delete(&fixture, &token, None, &actor.id).await;
    assert_eq!(delete_missing.status, StatusCode::FORBIDDEN);
    assert_eq!(delete_missing.body["code"], "csrf-rejected");

    // Anonymous unsafe requests are also rejected and never mutate.
    let anonymous = post(&fixture, None, Some(ALLOWED_ORIGIN), &body).await;
    assert_eq!(anonymous.status, StatusCode::FORBIDDEN);
    assert_eq!(anonymous.body["message"], "Akses superadmin diperlukan.");
    assert_eq!(fixture.repo.list().await.expect("list").len(), 1);
}

// ---------------------------------------------------------------------------
// List and create
// ---------------------------------------------------------------------------

#[tokio::test]
async fn superadmin_lists_public_accounts_in_insertion_order() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let teacher = create_account(&fixture, "guru.satu", PASSWORD, Role::Teacher).await;
    let token = token_for(&fixture, &actor.id).await;

    let reply = get(&fixture, Some(&token)).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_contract_headers(&reply);

    let accounts = reply.body["accounts"].as_array().expect("accounts array");
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0]["id"], actor.id);
    assert_eq!(accounts[1]["id"], teacher.id);
    for field in ["id", "username", "role", "active", "createdAt", "updatedAt"] {
        assert!(accounts[0].get(field).is_some(), "missing {field}");
    }
    assert_no_secret(&reply.text);
}

#[tokio::test]
async fn create_normalizes_username_and_defaults_to_teacher() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let token = token_for(&fixture, &actor.id).await;

    let reply = post(
        &fixture,
        Some(&token),
        Some(ALLOWED_ORIGIN),
        &json!({"username": "  Guru.Baru  ", "password": PASSWORD}),
    )
    .await;

    assert_eq!(reply.status, StatusCode::CREATED);
    assert_contract_headers(&reply);
    let account = &reply.body["account"];
    assert_eq!(account["username"], "guru.baru");
    assert_eq!(account["role"], "teacher");
    assert_eq!(account["active"], true);
    assert!(account["id"].as_str().is_some_and(|id| id.len() == 36));
    assert_no_secret(&reply.text);

    // The stored credential is an Argon2id hash, never the plaintext.
    let stored = fixture
        .repo
        .store()
        .query_one(
            "SELECT password_hash FROM accounts WHERE username = ?1",
            &[storage::SqlValue::Text("guru.baru".to_owned())],
        )
        .await
        .expect("query")
        .expect("row");
    let hash = stored.text("password_hash").expect("hash");
    assert_ne!(hash, PASSWORD);
    assert!(hash.starts_with("$argon2"));
    assert!(!reply.text.contains(hash));
}

#[tokio::test]
async fn create_accepts_an_explicit_superadmin_role() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let token = token_for(&fixture, &actor.id).await;

    let reply = post(
        &fixture,
        Some(&token),
        Some(ALLOWED_ORIGIN),
        &json!({"username": "root.two", "password": PASSWORD, "role": "superadmin"}),
    )
    .await;

    assert_eq!(reply.status, StatusCode::CREATED);
    assert_eq!(reply.body["account"]["role"], "superadmin");
}

#[tokio::test]
async fn create_validation_and_duplicate_errors_match_the_contract() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let existing = create_account(&fixture, "guru.satu", PASSWORD, Role::Teacher).await;
    let token = token_for(&fixture, &actor.id).await;

    let invalid_username = post(
        &fixture,
        Some(&token),
        Some(ALLOWED_ORIGIN),
        &json!({"username": "ab", "password": PASSWORD}),
    )
    .await;
    assert_eq!(invalid_username.status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid_username.body["code"], "account-invalid");
    assert_eq!(
        invalid_username.body["message"],
        "Username harus 3-32 karakter, hanya huruf kecil, angka, titik, garis bawah, atau strip."
    );

    let short_password = post(
        &fixture,
        Some(&token),
        Some(ALLOWED_ORIGIN),
        &json!({"username": "guru.dua", "password": "1234567"}),
    )
    .await;
    assert_eq!(short_password.status, StatusCode::BAD_REQUEST);
    assert_eq!(short_password.body["code"], "account-invalid");
    assert_eq!(
        short_password.body["message"],
        "Password minimal 8 karakter."
    );

    let invalid_role = post(
        &fixture,
        Some(&token),
        Some(ALLOWED_ORIGIN),
        &json!({"username": "guru.tiga", "password": PASSWORD, "role": "student"}),
    )
    .await;
    assert_eq!(invalid_role.status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid_role.body["code"], "account-invalid");
    assert_eq!(invalid_role.body["message"], "Role tidak valid.");

    let duplicate = post(
        &fixture,
        Some(&token),
        Some(ALLOWED_ORIGIN),
        &json!({"username": "  GURU.SATU ", "password": PASSWORD}),
    )
    .await;
    assert_eq!(duplicate.status, StatusCode::CONFLICT);
    assert_eq!(duplicate.body["code"], "username-taken");
    assert_eq!(duplicate.body["message"], "Username sudah dipakai.");

    for reply in [
        &invalid_username,
        &short_password,
        &invalid_role,
        &duplicate,
    ] {
        assert_contract_headers(reply);
        assert_no_secret(&reply.text);
    }

    let accounts = fixture.repo.list().await.expect("list");
    assert_eq!(accounts.len(), 2);
    assert!(accounts.iter().any(|account| account.id == existing.id));
}

#[tokio::test]
async fn malformed_json_is_a_plain_400_without_a_code() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let token = token_for(&fixture, &actor.id).await;

    let reply = post_raw(&fixture, &token, "{not-json").await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.body["message"], "Format permintaan tidak valid.");
    assert!(reply.body.get("code").is_none());
    assert_contract_headers(&reply);
}

// ---------------------------------------------------------------------------
// Patch
// ---------------------------------------------------------------------------

#[tokio::test]
async fn patch_updates_username_role_and_active_state() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let teacher = create_account(&fixture, "guru.satu", PASSWORD, Role::Teacher).await;
    let token = token_for(&fixture, &actor.id).await;

    let reply = patch(
        &fixture,
        &token,
        Some(ALLOWED_ORIGIN),
        &teacher.id,
        &json!({"username": "  GURU.DUA ", "role": "superadmin", "active": false}),
    )
    .await;

    assert_eq!(reply.status, StatusCode::OK);
    assert_contract_headers(&reply);
    assert_eq!(reply.body["account"]["id"], teacher.id);
    assert_eq!(reply.body["account"]["username"], "guru.dua");
    assert_eq!(reply.body["account"]["role"], "superadmin");
    assert_eq!(reply.body["account"]["active"], false);
    assert_no_secret(&reply.text);
}

#[tokio::test]
async fn patch_rejects_invalid_role_active_username_and_missing_account() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let teacher = create_account(&fixture, "guru.satu", PASSWORD, Role::Teacher).await;
    let token = token_for(&fixture, &actor.id).await;

    let invalid_role = patch(
        &fixture,
        &token,
        Some(ALLOWED_ORIGIN),
        &teacher.id,
        &json!({"role": "admin"}),
    )
    .await;
    assert_eq!(invalid_role.status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid_role.body["code"], "account-invalid");
    assert_eq!(invalid_role.body["message"], "Role tidak valid.");

    let invalid_active = patch(
        &fixture,
        &token,
        Some(ALLOWED_ORIGIN),
        &teacher.id,
        &json!({"active": "false"}),
    )
    .await;
    assert_eq!(invalid_active.status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid_active.body["code"], "account-invalid");
    assert_eq!(invalid_active.body["message"], "Status aktif tidak valid.");

    let invalid_username = patch(
        &fixture,
        &token,
        Some(ALLOWED_ORIGIN),
        &teacher.id,
        &json!({"username": "-bad"}),
    )
    .await;
    assert_eq!(invalid_username.status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid_username.body["code"], "account-invalid");

    let missing = patch(
        &fixture,
        &token,
        Some(ALLOWED_ORIGIN),
        "00000000-0000-4000-8000-000000000000",
        &json!({"active": true}),
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(missing.body["code"], "account-not-found");
    assert_eq!(missing.body["message"], "Akun tidak ditemukan.");

    for reply in [&invalid_role, &invalid_active, &invalid_username, &missing] {
        assert_contract_headers(reply);
        assert_no_secret(&reply.text);
    }
}

#[tokio::test]
async fn patch_empty_password_is_ignored_and_keeps_existing_sessions() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let token = token_for(&fixture, &actor.id).await;

    let reply = patch(
        &fixture,
        &token,
        Some(ALLOWED_ORIGIN),
        &actor.id,
        &json!({"password": ""}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);

    // No material change means no session-version bump.
    let still_valid = get(&fixture, Some(&token)).await;
    assert_eq!(still_valid.status, StatusCode::OK);
}

#[tokio::test]
async fn patch_password_change_revokes_the_old_session_and_accepts_the_new_one() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let old_token = token_for(&fixture, &actor.id).await;

    let reply = patch(
        &fixture,
        &old_token,
        Some(ALLOWED_ORIGIN),
        &actor.id,
        &json!({"password": CHANGED_PASSWORD}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_no_secret(&reply.text);

    let revoked = get(&fixture, Some(&old_token)).await;
    assert_eq!(revoked.status, StatusCode::FORBIDDEN);

    let new_token = token_for(&fixture, &actor.id).await;
    let allowed = get(&fixture, Some(&new_token)).await;
    assert_eq!(allowed.status, StatusCode::OK);
}

#[tokio::test]
async fn disabling_another_superadmin_revokes_its_session_immediately() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let victim = create_superadmin(&fixture, "root.two").await;
    let actor_token = token_for(&fixture, &actor.id).await;
    let victim_token = token_for(&fixture, &victim.id).await;

    assert_eq!(
        get(&fixture, Some(&victim_token)).await.status,
        StatusCode::OK
    );

    let reply = patch(
        &fixture,
        &actor_token,
        Some(ALLOWED_ORIGIN),
        &victim.id,
        &json!({"active": false}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body["account"]["active"], false);

    let revoked = get(&fixture, Some(&victim_token)).await;
    assert_eq!(revoked.status, StatusCode::FORBIDDEN);
    // The actor remains active and authorized.
    assert_eq!(
        get(&fixture, Some(&actor_token)).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn promoting_a_teacher_bumps_the_session_version() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let teacher = create_account(&fixture, "guru.satu", PASSWORD, Role::Teacher).await;
    let actor_token = token_for(&fixture, &actor.id).await;
    let teacher_token = token_for(&fixture, &teacher.id).await;

    let reply = patch(
        &fixture,
        &actor_token,
        Some(ALLOWED_ORIGIN),
        &teacher.id,
        &json!({"role": "superadmin"}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body["account"]["role"], "superadmin");

    // Role changes are material, so the pre-change signed session is revoked.
    assert_eq!(
        get(&fixture, Some(&teacher_token)).await.status,
        StatusCode::FORBIDDEN
    );

    let refreshed = token_for(&fixture, &teacher.id).await;
    assert_eq!(get(&fixture, Some(&refreshed)).await.status, StatusCode::OK);
}

#[tokio::test]
async fn self_demotion_and_self_disable_are_protected() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let token = token_for(&fixture, &actor.id).await;

    let demote = patch(
        &fixture,
        &token,
        Some(ALLOWED_ORIGIN),
        &actor.id,
        &json!({"role": "teacher"}),
    )
    .await;
    assert_eq!(demote.status, StatusCode::FORBIDDEN);
    assert_eq!(demote.body["code"], "self-protected");
    assert_eq!(
        demote.body["message"],
        "Anda tidak dapat menurunkan atau menonaktifkan akun sendiri."
    );

    let disable = patch(
        &fixture,
        &token,
        Some(ALLOWED_ORIGIN),
        &actor.id,
        &json!({"active": false}),
    )
    .await;
    assert_eq!(disable.status, StatusCode::FORBIDDEN);
    assert_eq!(disable.body["code"], "self-protected");
    assert_contract_headers(&disable);
}

#[tokio::test]
async fn the_final_active_superadmin_cannot_be_demoted_or_disabled() {
    let ghost = SessionUser {
        id: "ghost-actor".to_owned(),
        username: "operator".to_owned(),
        role: Role::Superadmin,
    };
    let fixture = injected_fixture(Some(ghost)).await;
    let only = create_superadmin(&fixture, "root.one").await;

    let demote = patch(
        &fixture,
        "unused",
        Some(ALLOWED_ORIGIN),
        &only.id,
        &json!({"role": "teacher"}),
    )
    .await;
    assert_eq!(demote.status, StatusCode::CONFLICT);
    assert_eq!(demote.body["code"], "last-superadmin");
    assert_eq!(
        demote.body["message"],
        "Harus tersisa minimal satu superadmin aktif."
    );

    let disable = patch(
        &fixture,
        "unused",
        Some(ALLOWED_ORIGIN),
        &only.id,
        &json!({"active": false}),
    )
    .await;
    assert_eq!(disable.status, StatusCode::CONFLICT);
    assert_eq!(disable.body["code"], "last-superadmin");
    assert_contract_headers(&disable);
}

// ---------------------------------------------------------------------------
// Delete
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_returns_ok_and_removes_the_account() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let teacher = create_account(&fixture, "guru.satu", PASSWORD, Role::Teacher).await;
    let token = token_for(&fixture, &actor.id).await;

    let reply = delete(&fixture, &token, Some(ALLOWED_ORIGIN), &teacher.id).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, json!({"ok": true}));
    assert_contract_headers(&reply);

    assert!(fixture
        .repo
        .get(&teacher.id)
        .await
        .expect("lookup")
        .is_none());
}

#[tokio::test]
async fn delete_revokes_the_deleted_superadmin_session() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let victim = create_superadmin(&fixture, "root.two").await;
    let actor_token = token_for(&fixture, &actor.id).await;
    let victim_token = token_for(&fixture, &victim.id).await;

    let reply = delete(&fixture, &actor_token, Some(ALLOWED_ORIGIN), &victim.id).await;
    assert_eq!(reply.status, StatusCode::OK);

    assert_eq!(
        get(&fixture, Some(&victim_token)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&fixture, Some(&actor_token)).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn delete_self_and_missing_and_final_superadmin_are_protected() {
    let fixture = real_fixture().await;
    let actor = create_superadmin(&fixture, "root.one").await;
    let token = token_for(&fixture, &actor.id).await;

    let self_delete = delete(&fixture, &token, Some(ALLOWED_ORIGIN), &actor.id).await;
    assert_eq!(self_delete.status, StatusCode::FORBIDDEN);
    assert_eq!(self_delete.body["code"], "self-protected");
    assert_eq!(
        self_delete.body["message"],
        "Anda tidak dapat menghapus akun sendiri."
    );

    let missing = delete(
        &fixture,
        &token,
        Some(ALLOWED_ORIGIN),
        "00000000-0000-4000-8000-000000000000",
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(missing.body["code"], "account-not-found");

    // A trusted injected actor that is not the target lets the handler reach
    // the final-active-superadmin invariant.
    let ghost = SessionUser {
        id: "ghost-actor".to_owned(),
        username: "operator".to_owned(),
        role: Role::Superadmin,
    };
    let ghost_fixture = injected_fixture(Some(ghost)).await;
    let only = create_superadmin(&ghost_fixture, "root.only").await;
    let final_delete = delete(&ghost_fixture, "unused", Some(ALLOWED_ORIGIN), &only.id).await;
    assert_eq!(final_delete.status, StatusCode::CONFLICT);
    assert_eq!(final_delete.body["code"], "last-superadmin");
    assert_eq!(
        final_delete.body["message"],
        "Harus tersedia minimal satu superadmin aktif."
    );
    assert_contract_headers(&final_delete);
}

// ---------------------------------------------------------------------------
// Fail-closed default auth
// ---------------------------------------------------------------------------

#[tokio::test]
async fn deny_all_auth_is_the_fail_closed_default() {
    let (dir, repo) = base_repository().await;
    let state = AccountsState::deny_all(repo.clone());
    let router = handlers::router(state);
    let fixture = Fixture {
        _dir: dir,
        repo,
        signer: signer(),
        router,
    };
    // Deny-all also has no CSRF policy, so unsafe requests are rejected before
    // authorization. Reads remain denied as anonymous.
    let reply = get(&fixture, None).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(reply.body["message"], "Akses superadmin diperlukan.");

    let unsafe_reply = post(
        &fixture,
        None,
        Some(ALLOWED_ORIGIN),
        &json!({"username": "guru.baru", "password": PASSWORD}),
    )
    .await;
    assert_eq!(unsafe_reply.status, StatusCode::FORBIDDEN);
    assert_eq!(unsafe_reply.body["code"], "csrf-rejected");
    assert_eq!(fixture.repo.list().await.expect("list").len(), 0);
}
