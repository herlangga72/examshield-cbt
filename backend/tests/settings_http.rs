//! Standalone HTTP contract tests for settings and audit-log endpoints.
//!
//! These tests drive the real Axum adapter in `src/settings/handlers.rs`
//! through `tower::ServiceExt::oneshot` against an isolated local libSQL
//! database. Authentication uses the real [`SignedSessionAuth`] adapter and
//! HMAC-signed `__session` cookies; CSRF uses the real [`CsrfPolicy`]. No
//! `.env` file, Turso database, deployed service, network request, or webhook
//! delivery is touched.
//!
//! Coverage:
//! - `GET/POST /api/settings` role, JSON, validation, CSRF, and headers;
//! - `GET/POST /api/admin/settings` superadmin-only access and projection;
//! - `GET /api/logs` limit clamping, ordering, and teacher-only access;
//! - `GET /api/teacher/violations` legacy page shape and truncation;
//! - signed-cookie rejection, revocation-adjacent tampering, and fail-closed
//!   500 behavior when the account directory is unavailable;
//! - `DenyAllAuth` never grants access;
//! - both the full-path router and the `/api`-relative router.

#![cfg(feature = "test-local")]
#![allow(dead_code, unused_imports)]

mod auth {
    pub use examshield_backend::auth::*;
}

mod storage {
    pub use examshield_backend::storage::*;
}

#[path = "../src/audit/mod.rs"]
mod audit;
#[path = "../src/features/settings/mod.rs"]
mod settings;

use std::{collections::HashMap, sync::Arc};

use axum::{
    body::Body,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

use auth::{csrf::CsrfPolicy, session::SessionSigner, AccountDirectory, AccountRecord, Role};
use examshield_backend::{
    config::SecretString,
    storage::{run_embedded_migrations, SqlValue, Store},
};
use settings::handlers::{DenyAllAuth, SettingsApi, SignedSessionAuth};

const SESSION_SECRET: &str = "0123456789abcdef0123456789abcdef";
const ALLOWED_ORIGIN: &str = "https://exam.example.com";
const NOW_MS: i64 = 1_700_000_000_000;

const VALID_WEBHOOK: &str = "https://script.google.com/macros/s/AKfycb-example/exec";
const VALID_FORM: &str = "https://docs.google.com/forms/d/e/example/viewform";
const INVALID_WEBHOOK_MESSAGE: &str =
    "URL webhook harus berupa https://script.google.com/macros/... dari Apps Script.";
const INVALID_FORM_MESSAGE: &str = "URL Google Form tidak valid.";
const TEACHER_DENIED_MESSAGE: &str = "Akses guru diperlukan.";
const SUPERADMIN_DENIED_MESSAGE: &str = "Akses superadmin diperlukan.";
const CSRF_MESSAGE: &str = "Permintaan lintas asal ditolak.";
const SERVER_ERROR_MESSAGE: &str = "Terjadi kesalahan pada server.";

fn now_ms() -> i64 {
    NOW_MS
}

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

struct MemoryDirectory {
    accounts: HashMap<String, AccountRecord>,
}

impl MemoryDirectory {
    fn with(accounts: impl IntoIterator<Item = AccountRecord>) -> Self {
        Self {
            accounts: accounts
                .into_iter()
                .map(|account| (account.id.clone(), account))
                .collect(),
        }
    }
}

impl AccountDirectory for MemoryDirectory {
    type Error = std::convert::Infallible;

    fn find_by_username(&self, username: &str) -> Result<Option<AccountRecord>, Self::Error> {
        Ok(self
            .accounts
            .values()
            .find(|account| account.username == username)
            .cloned())
    }

    fn find_by_id(&self, id: &str) -> Result<Option<AccountRecord>, Self::Error> {
        Ok(self.accounts.get(id).cloned())
    }
}

/// A directory failure must never be converted into an anonymous session.
struct BrokenDirectory;

impl AccountDirectory for BrokenDirectory {
    type Error = &'static str;

    fn find_by_username(&self, _username: &str) -> Result<Option<AccountRecord>, Self::Error> {
        Err("database credentials leaked here")
    }

    fn find_by_id(&self, _id: &str) -> Result<Option<AccountRecord>, Self::Error> {
        Err("database credentials leaked here")
    }
}

fn account(id: &str, username: &str, role: Role) -> AccountRecord {
    AccountRecord {
        id: id.to_owned(),
        username: username.to_owned(),
        role,
        assigned_room: String::new(),
        active: true,
        session_version: 0,
        password_hash: String::new(),
    }
}

struct Fixture {
    _dir: TempDir,
    store: Store,
    signer: SessionSigner,
    teacher: AccountRecord,
    admin: AccountRecord,
    router: Router,
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let store = Store::open_local(dir.path().join("settings-http.db"))
            .await
            .expect("open isolated local database");
        run_embedded_migrations(&store)
            .await
            .expect("apply committed migrations");

        let teacher = account("teacher-1", "guru", Role::Teacher);
        let admin = account("admin-1", "admin", Role::Superadmin);
        let directory = MemoryDirectory::with([teacher.clone(), admin.clone()]);
        let signer = SessionSigner::new(SecretString::new(SESSION_SECRET)).expect("signer");
        let csrf = CsrfPolicy::new([ALLOWED_ORIGIN]).expect("csrf policy");
        let auth = SignedSessionAuth::new(signer.clone(), Arc::new(directory), now_ms);
        let router = SettingsApi::from_store(store.clone(), auth, csrf).router();

        Self {
            _dir: dir,
            store,
            signer,
            teacher,
            admin,
            router,
        }
    }

    fn cookie_for(&self, account: &AccountRecord) -> String {
        let token = self
            .signer
            .sign(account, NOW_MS)
            .expect("sign session token");
        format!("__session={token}")
    }

    fn teacher_cookie(&self) -> String {
        self.cookie_for(&self.teacher)
    }

    fn admin_cookie(&self) -> String {
        self.cookie_for(&self.admin)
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
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .expect("request"),
        None => builder.body(Body::empty()).expect("request"),
    }
}

fn get(uri: &str, headers: &[(&str, &str)]) -> Request<Body> {
    request(Method::GET, uri, headers, None)
}

fn post(uri: &str, headers: &[(&str, &str)], body: Value) -> Request<Body> {
    request(Method::POST, uri, headers, Some(body))
}

fn session_header(cookie: &str) -> Vec<(&str, &str)> {
    vec![(header::COOKIE.as_str(), cookie)]
}

fn mutation_header(cookie: &str) -> Vec<(&str, &str)> {
    vec![
        (header::COOKIE.as_str(), cookie),
        (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
    ]
}

fn assert_security_headers(reply: &Reply) {
    assert_eq!(
        reply
            .headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store"),
        "authenticated responses must not be cached"
    );
    assert_eq!(
        reply
            .headers
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        reply
            .headers
            .get("x-frame-options")
            .and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
}

fn sorted_keys(value: &Value) -> Vec<&str> {
    let mut keys = value
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    keys.sort_unstable();
    keys
}

#[allow(clippy::too_many_arguments)]
async fn insert_log(
    store: &Store,
    id: &str,
    created_at: &str,
    kind: &str,
    reason: &str,
    total_violations: i64,
    attempt_id: &str,
    student_name: &str,
) {
    store
        .execute(
            "INSERT INTO logs (\
                 id, attempt_id, kind, reason, total_violations, student_name, \
                 nisn, subject, \"timestamp\", created_at\
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            &[
                SqlValue::Text(id.to_owned()),
                SqlValue::Text(attempt_id.to_owned()),
                SqlValue::Text(kind.to_owned()),
                SqlValue::Text(reason.to_owned()),
                SqlValue::Integer(total_violations),
                SqlValue::Text(student_name.to_owned()),
                SqlValue::Text("0099999999".to_owned()),
                SqlValue::Text("Matematika".to_owned()),
                SqlValue::Text("15/11/2026, 21.30.00".to_owned()),
                SqlValue::Text(created_at.to_owned()),
            ],
        )
        .await
        .expect("insert audit row");
}

// ---------------------------------------------------------------------------
// GET /api/settings
// ---------------------------------------------------------------------------

#[tokio::test]
async fn settings_read_requires_a_signed_teacher_session() {
    let fixture = Fixture::new().await;

    let anonymous = send(&fixture.router, get("/api/settings", &[])).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous.body["message"], TEACHER_DENIED_MESSAGE);
    assert!(anonymous.body.get("code").is_none());
    assert_security_headers(&anonymous);

    let tampered = send(
        &fixture.router,
        get(
            "/api/settings",
            &[(header::COOKIE.as_str(), "__session=forged.token")],
        ),
    )
    .await;
    assert_eq!(tampered.status, StatusCode::UNAUTHORIZED);

    let teacher = send(
        &fixture.router,
        get("/api/settings", &session_header(&fixture.teacher_cookie())),
    )
    .await;
    assert_eq!(teacher.status, StatusCode::OK);
    assert_eq!(
        sorted_keys(&teacher.body["settings"]),
        vec!["googleFormUrl", "initialized", "updatedAt", "webhookUrl"]
    );
    assert_eq!(teacher.body["settings"]["googleFormUrl"], "");
    assert_eq!(teacher.body["settings"]["webhookUrl"], "");
    assert_eq!(teacher.body["settings"]["initialized"], true);
    assert!(teacher.body["settings"]["updatedAt"].is_string());
    assert_security_headers(&teacher);

    let superadmin = send(
        &fixture.router,
        get("/api/settings", &session_header(&fixture.admin_cookie())),
    )
    .await;
    assert_eq!(superadmin.status, StatusCode::OK);
}

// ---------------------------------------------------------------------------
// POST /api/settings
// ---------------------------------------------------------------------------

#[tokio::test]
async fn teacher_webhook_update_requires_csrf_and_validates_the_allowlist() {
    let fixture = Fixture::new().await;

    let missing_origin = send(
        &fixture.router,
        post(
            "/api/settings",
            &session_header(&fixture.teacher_cookie()),
            json!({ "webhookUrl": VALID_WEBHOOK }),
        ),
    )
    .await;
    assert_eq!(missing_origin.status, StatusCode::FORBIDDEN);
    assert_eq!(missing_origin.body["message"], CSRF_MESSAGE);
    assert_eq!(missing_origin.body["code"], "csrf-rejected");
    assert_security_headers(&missing_origin);

    let wrong_origin = send(
        &fixture.router,
        post(
            "/api/settings",
            &[
                (header::COOKIE.as_str(), &fixture.teacher_cookie()),
                (header::ORIGIN.as_str(), "https://evil.example"),
            ],
            json!({ "webhookUrl": VALID_WEBHOOK }),
        ),
    )
    .await;
    assert_eq!(wrong_origin.status, StatusCode::FORBIDDEN);
    assert_eq!(wrong_origin.body["code"], "csrf-rejected");

    let cross_site = send(
        &fixture.router,
        post(
            "/api/settings",
            &[
                (header::COOKIE.as_str(), &fixture.teacher_cookie()),
                (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
                ("sec-fetch-site", "cross-site"),
            ],
            json!({ "webhookUrl": VALID_WEBHOOK }),
        ),
    )
    .await;
    assert_eq!(cross_site.status, StatusCode::FORBIDDEN);

    let invalid = send(
        &fixture.router,
        post(
            "/api/settings",
            &mutation_header(&fixture.teacher_cookie()),
            json!({ "webhookUrl": "https://evil.example/macros/s/x/exec" }),
        ),
    )
    .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid.body["message"], INVALID_WEBHOOK_MESSAGE);
    assert!(invalid.body.get("code").is_none());

    let malformed = send(
        &fixture.router,
        request(
            Method::POST,
            "/api/settings",
            &mutation_header(&fixture.teacher_cookie()),
            Some(Value::Null),
        ),
    )
    .await;
    // `null` is valid JSON and clears the webhook.
    assert_eq!(malformed.status, StatusCode::OK);
    assert_eq!(malformed.body["settings"]["webhookUrl"], "");

    let updated = send(
        &fixture.router,
        post(
            "/api/settings",
            &mutation_header(&fixture.teacher_cookie()),
            json!({ "webhookUrl": VALID_WEBHOOK }),
        ),
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK);
    assert_eq!(updated.body["settings"]["webhookUrl"], VALID_WEBHOOK);
    assert_eq!(
        sorted_keys(&updated.body["settings"]),
        vec!["googleFormUrl", "initialized", "updatedAt", "webhookUrl"]
    );
    assert_security_headers(&updated);

    let persisted = send(
        &fixture.router,
        get("/api/settings", &session_header(&fixture.teacher_cookie())),
    )
    .await;
    assert_eq!(persisted.body["settings"]["webhookUrl"], VALID_WEBHOOK);
}

#[tokio::test]
async fn anonymous_and_non_teacher_mutations_are_rejected_before_body_parsing() {
    let fixture = Fixture::new().await;

    let anonymous = send(
        &fixture.router,
        post(
            "/api/settings",
            &[(header::ORIGIN.as_str(), ALLOWED_ORIGIN)],
            json!({ "webhookUrl": VALID_WEBHOOK }),
        ),
    )
    .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous.body["message"], TEACHER_DENIED_MESSAGE);

    let admin_update = send(
        &fixture.router,
        post(
            "/api/settings",
            &mutation_header(&fixture.admin_cookie()),
            json!({ "webhookUrl": VALID_WEBHOOK }),
        ),
    )
    .await;
    // Superadmins satisfy the teacher guard.
    assert_eq!(admin_update.status, StatusCode::OK);
}

// ---------------------------------------------------------------------------
// /api/admin/settings
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_settings_are_superadmin_only_with_the_legacy_projection() {
    let fixture = Fixture::new().await;

    let anonymous = send(&fixture.router, get("/api/admin/settings", &[])).await;
    assert_eq!(anonymous.status, StatusCode::FORBIDDEN);
    assert_eq!(anonymous.body["message"], SUPERADMIN_DENIED_MESSAGE);

    let teacher = send(
        &fixture.router,
        get(
            "/api/admin/settings",
            &session_header(&fixture.teacher_cookie()),
        ),
    )
    .await;
    assert_eq!(teacher.status, StatusCode::FORBIDDEN);
    assert_eq!(teacher.body["message"], SUPERADMIN_DENIED_MESSAGE);

    let teacher_update = send(
        &fixture.router,
        post(
            "/api/admin/settings",
            &mutation_header(&fixture.teacher_cookie()),
            json!({ "googleFormUrl": VALID_FORM }),
        ),
    )
    .await;
    assert_eq!(teacher_update.status, StatusCode::FORBIDDEN);

    let admin = send(
        &fixture.router,
        get(
            "/api/admin/settings",
            &session_header(&fixture.admin_cookie()),
        ),
    )
    .await;
    assert_eq!(admin.status, StatusCode::OK);
    assert_eq!(
        sorted_keys(&admin.body["settings"]),
        vec!["googleFormUrl", "webhookUrl"]
    );
    assert_security_headers(&admin);

    let missing_csrf = send(
        &fixture.router,
        post(
            "/api/admin/settings",
            &session_header(&fixture.admin_cookie()),
            json!({ "googleFormUrl": VALID_FORM }),
        ),
    )
    .await;
    assert_eq!(missing_csrf.status, StatusCode::FORBIDDEN);
    assert_eq!(missing_csrf.body["code"], "csrf-rejected");

    let invalid = send(
        &fixture.router,
        post(
            "/api/admin/settings",
            &mutation_header(&fixture.admin_cookie()),
            json!({ "googleFormUrl": "ftp://example.test/form" }),
        ),
    )
    .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid.body["message"], INVALID_FORM_MESSAGE);

    let updated = send(
        &fixture.router,
        post(
            "/api/admin/settings",
            &mutation_header(&fixture.admin_cookie()),
            json!({ "googleFormUrl": VALID_FORM }),
        ),
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK);
    assert_eq!(
        sorted_keys(&updated.body["settings"]),
        vec!["googleFormUrl"]
    );
    assert_eq!(updated.body["settings"]["googleFormUrl"], VALID_FORM);

    let cleared = send(
        &fixture.router,
        post(
            "/api/admin/settings",
            &mutation_header(&fixture.admin_cookie()),
            json!({ "googleFormUrl": "" }),
        ),
    )
    .await;
    assert_eq!(cleared.status, StatusCode::OK);
    assert_eq!(cleared.body["settings"]["googleFormUrl"], "");
}

// ---------------------------------------------------------------------------
// GET /api/logs
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Supervision policy
// ---------------------------------------------------------------------------

fn policy_body(strikes: u32) -> Value {
    json!({
        "policy": {
            "strikesBeforeLockdown": strikes,
            "awayIgnoreMs": 2_000,
            "awayLockMs": 9_000,
            "maxViolationReasonLength": 120,
            "attemptResumeGraceMs": 500,
            "violationDedupeMs": 4_000
        }
    })
}

#[tokio::test]
async fn public_policy_read_is_anonymous_and_returns_defaults() {
    let fixture = Fixture::new().await;

    let public = send(&fixture.router, get("/api/policy", &[])).await;
    assert_eq!(public.status, StatusCode::OK);
    assert_eq!(
        sorted_keys(&public.body["policy"]),
        vec![
            "attemptResumeGraceMs",
            "awayIgnoreMs",
            "awayLockMs",
            "maxViolationReasonLength",
            "strikesBeforeLockdown",
            "violationDedupeMs",
        ]
    );
    assert_eq!(public.body["policy"]["strikesBeforeLockdown"], 3);
    assert_eq!(public.body["policy"]["awayIgnoreMs"], 1_200);
    assert_eq!(public.body["policy"]["awayLockMs"], 6_000);
    assert_eq!(public.body["policy"]["maxViolationReasonLength"], 200);
    assert_eq!(public.body["policy"]["attemptResumeGraceMs"], 1_500);
    assert_eq!(public.body["policy"]["violationDedupeMs"], 3_000);
}

#[tokio::test]
async fn policy_updates_are_superadmin_only_and_reach_the_public_route() {
    let fixture = Fixture::new().await;

    let anonymous = send(
        &fixture.router,
        post("/api/admin/policy", &[], policy_body(4)),
    )
    .await;
    assert_eq!(anonymous.status, StatusCode::FORBIDDEN);

    let teacher = send(
        &fixture.router,
        post(
            "/api/admin/policy",
            &mutation_header(&fixture.teacher_cookie()),
            policy_body(4),
        ),
    )
    .await;
    assert_eq!(teacher.status, StatusCode::FORBIDDEN);
    assert_eq!(teacher.body["message"], SUPERADMIN_DENIED_MESSAGE);

    let admin_read = send(
        &fixture.router,
        get(
            "/api/admin/policy",
            &session_header(&fixture.admin_cookie()),
        ),
    )
    .await;
    assert_eq!(admin_read.status, StatusCode::OK);
    assert_eq!(admin_read.body["policy"]["strikesBeforeLockdown"], 3);

    let updated = send(
        &fixture.router,
        post(
            "/api/admin/policy",
            &mutation_header(&fixture.admin_cookie()),
            policy_body(4),
        ),
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK);
    assert_eq!(updated.body["policy"]["strikesBeforeLockdown"], 4);
    assert_security_headers(&updated);

    let public = send(&fixture.router, get("/api/policy", &[])).await;
    assert_eq!(public.status, StatusCode::OK);
    assert_eq!(public.body["policy"]["strikesBeforeLockdown"], 4);
    assert_eq!(public.body["policy"]["awayLockMs"], 9_000);

    // The write is persisted, not only cached in the serving process.
    let repository = settings::SettingsRepository::new(fixture.store.clone());
    let stored = repository.get_policy().await.expect("read stored policy");
    assert_eq!(stored.strikes_before_lockdown, 4);
    assert_eq!(stored.max_violation_reason_length, 120);
}

#[tokio::test]
async fn invalid_policy_is_rejected_with_the_legacy_message() {
    let fixture = Fixture::new().await;

    let zero_strikes = send(
        &fixture.router,
        post(
            "/api/admin/policy",
            &mutation_header(&fixture.admin_cookie()),
            policy_body(0),
        ),
    )
    .await;
    assert_eq!(zero_strikes.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        zero_strikes.body["message"],
        "Kebijakan pengawasan tidak valid."
    );

    let mut lock_below_ignore = policy_body(3);
    lock_below_ignore["policy"]["awayLockMs"] = json!(1_000);
    let inverted = send(
        &fixture.router,
        post(
            "/api/admin/policy",
            &mutation_header(&fixture.admin_cookie()),
            lock_below_ignore,
        ),
    )
    .await;
    assert_eq!(inverted.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        inverted.body["message"],
        "Kebijakan pengawasan tidak valid."
    );
}

#[tokio::test]
async fn logs_require_teacher_and_clamp_the_limit() {
    let fixture = Fixture::new().await;
    insert_log(
        &fixture.store,
        "log-old",
        "2026-11-15T10:00:00.000Z",
        "violation",
        "Pindah tab",
        2,
        "attempt-1",
        "Budi",
    )
    .await;
    insert_log(
        &fixture.store,
        "log-new",
        "2026-11-15T12:00:00.000Z",
        "unlock",
        "Kode buka",
        0,
        "attempt-2",
        "Siti",
    )
    .await;
    insert_log(
        &fixture.store,
        "log-mid",
        "2026-11-15T11:00:00.000Z",
        "extend",
        "Waktu ditambah 10 menit",
        1,
        "attempt-3",
        "Andi",
    )
    .await;

    let anonymous = send(&fixture.router, get("/api/logs", &[])).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous.body["message"], TEACHER_DENIED_MESSAGE);
    assert_security_headers(&anonymous);

    let all = send(
        &fixture.router,
        get("/api/logs", &session_header(&fixture.teacher_cookie())),
    )
    .await;
    assert_eq!(all.status, StatusCode::OK);
    assert_eq!(all.body["limit"], 200);
    let ids: Vec<&str> = all.body["logs"]
        .as_array()
        .expect("logs")
        .iter()
        .map(|log| log["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, vec!["log-new", "log-mid", "log-old"]);
    assert_eq!(all.body["logs"][0]["studentName"], "Siti");
    assert_eq!(all.body["logs"][0]["violationType"], "Kode buka");
    assert_eq!(all.body["logs"][0]["attemptId"], "attempt-2");

    let limited = send(
        &fixture.router,
        get(
            "/api/logs?limit=2",
            &session_header(&fixture.teacher_cookie()),
        ),
    )
    .await;
    assert_eq!(limited.status, StatusCode::OK);
    assert_eq!(limited.body["limit"], 2);
    assert_eq!(limited.body["logs"].as_array().map(Vec::len), Some(2));

    let zero = send(
        &fixture.router,
        get(
            "/api/logs?limit=0",
            &session_header(&fixture.teacher_cookie()),
        ),
    )
    .await;
    assert_eq!(zero.body["limit"], 1);
    assert_eq!(zero.body["logs"].as_array().map(Vec::len), Some(1));

    let huge = send(
        &fixture.router,
        get(
            "/api/logs?limit=5000",
            &session_header(&fixture.teacher_cookie()),
        ),
    )
    .await;
    assert_eq!(huge.body["limit"], 1000);

    let invalid = send(
        &fixture.router,
        get(
            "/api/logs?limit=not-a-number",
            &session_header(&fixture.teacher_cookie()),
        ),
    )
    .await;
    assert_eq!(invalid.body["limit"], 200);

    let encoded = send(
        &fixture.router,
        get(
            "/api/logs?limit=%32",
            &session_header(&fixture.teacher_cookie()),
        ),
    )
    .await;
    assert_eq!(encoded.body["limit"], 2);

    let admin = send(
        &fixture.router,
        get("/api/logs", &session_header(&fixture.admin_cookie())),
    )
    .await;
    assert_eq!(admin.status, StatusCode::OK);
}

// ---------------------------------------------------------------------------
// GET /api/teacher/violations
// ---------------------------------------------------------------------------

#[tokio::test]
async fn violations_returns_the_legacy_page_shape_and_truncation_flag() {
    let fixture = Fixture::new().await;
    for index in 0..500 {
        insert_log(
            &fixture.store,
            &format!("log-{index:03}"),
            &format!("2026-11-15T10:00:{:02}.000Z", index % 60),
            "violation",
            "Pindah tab",
            1,
            &format!("attempt-{index}"),
            "Budi",
        )
        .await;
    }

    let anonymous = send(&fixture.router, get("/api/teacher/violations", &[])).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);

    let page = send(
        &fixture.router,
        get(
            "/api/teacher/violations",
            &session_header(&fixture.teacher_cookie()),
        ),
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.body["logLimit"], 500);
    assert_eq!(page.body["truncated"], true);
    assert_eq!(page.body["logs"].as_array().map(Vec::len), Some(500));
    assert_security_headers(&page);
}

// ---------------------------------------------------------------------------
// Fail-closed authority and router integration
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unavailable_session_directory_fails_closed_without_leaking_causes() {
    let fixture = Fixture::new().await;
    let auth = SignedSessionAuth::new(fixture.signer.clone(), Arc::new(BrokenDirectory), now_ms);
    let csrf = CsrfPolicy::new([ALLOWED_ORIGIN]).expect("csrf policy");
    let router = SettingsApi::from_store(fixture.store.clone(), auth, csrf).router();

    let reply = send(
        &router,
        get("/api/settings", &session_header(&fixture.teacher_cookie())),
    )
    .await;
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(reply.body["message"], SERVER_ERROR_MESSAGE);
    assert_eq!(reply.body["code"], "internal");
    assert!(!reply.text.contains("database credentials"));
    assert!(!reply.text.contains(SESSION_SECRET));
    assert_security_headers(&reply);
}

#[tokio::test]
async fn deny_all_authority_never_grants_access() {
    let fixture = Fixture::new().await;
    let csrf = CsrfPolicy::new([ALLOWED_ORIGIN]).expect("csrf policy");
    let router = SettingsApi::from_store(fixture.store.clone(), DenyAllAuth, csrf).router();

    for uri in ["/api/settings", "/api/logs", "/api/teacher/violations"] {
        let reply = send(&router, get(uri, &[])).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{uri}");
        assert_eq!(reply.body["message"], TEACHER_DENIED_MESSAGE, "{uri}");
    }
    let admin = send(&router, get("/api/admin/settings", &[])).await;
    assert_eq!(admin.status, StatusCode::FORBIDDEN);
    assert_eq!(admin.body["message"], SUPERADMIN_DENIED_MESSAGE);

    let mutation = send(
        &router,
        post(
            "/api/settings",
            &[(header::ORIGIN.as_str(), ALLOWED_ORIGIN)],
            json!({ "webhookUrl": VALID_WEBHOOK }),
        ),
    )
    .await;
    assert_eq!(mutation.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn api_router_nests_under_the_api_prefix() {
    let fixture = Fixture::new().await;
    let directory = MemoryDirectory::with([fixture.teacher.clone(), fixture.admin.clone()]);
    let auth = SignedSessionAuth::new(fixture.signer.clone(), Arc::new(directory), now_ms);
    let csrf = CsrfPolicy::new([ALLOWED_ORIGIN]).expect("csrf policy");
    let router = Router::new().nest(
        "/api",
        SettingsApi::from_store(fixture.store.clone(), auth, csrf).api_router(),
    );

    let settings = send(
        &router,
        get("/api/settings", &session_header(&fixture.teacher_cookie())),
    )
    .await;
    assert_eq!(settings.status, StatusCode::OK);

    let logs = send(
        &router,
        get(
            "/api/logs?limit=1",
            &session_header(&fixture.teacher_cookie()),
        ),
    )
    .await;
    assert_eq!(logs.status, StatusCode::OK);
    assert_eq!(logs.body["limit"], 1);
}

#[tokio::test]
async fn malformed_json_is_rejected_after_authorization_and_csrf() {
    let fixture = Fixture::new().await;
    let builder = Request::builder()
        .method(Method::POST)
        .uri("/api/settings")
        .header(header::COOKIE, fixture.teacher_cookie())
        .header(header::ORIGIN, ALLOWED_ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    let request = builder
        .body(Body::from("{not-json"))
        .expect("malformed request");

    let reply = send(&fixture.router, request).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.body["message"], "Format permintaan tidak valid.");
    assert!(reply.body.get("code").is_none());
}
