//! Task C1/D1 integration: the real combined router and startup dependencies.
//!
//! Every test uses an isolated local libSQL database and an in-process Axum
//! router. Nothing reads `.env`, connects to Turso, or touches a deployed
//! service. The production startup path is covered by [`verify_schema`] tests;
//! network startup itself still needs a deployed smoke test.
//!
//! Coverage:
//! - real login -> session -> teacher exam create/list/delete through one router;
//! - public exam projection redaction and teacher projection visibility;
//! - CSRF rejection for cookie-authenticated cross-origin mutations;
//! - disabled, deleted and session-version-revoked accounts fail closed;
//! - logout clears both cookies and enforces same-origin;
//! - login rate limiting keyed by the socket peer, not a spoofed header;
//! - health live/ready behavior and schema verification gating;
//! - configuration/state construction fails closed without secrets or origins.

#![cfg(feature = "test-local")]

use std::{
    net::SocketAddr,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use examshield_backend::{
    accounts::{AccountRepository, NewAccount},
    auth::Role,
    config::{Config, SecretString},
    router::{verify_schema, SchemaError},
    storage::{run_embedded_migrations, SqlValue, Store},
    AppState, Readiness,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

const PASSWORD: &str = "ContractGuru!23";
const SESSION_SECRET: &str = "0123456789abcdef0123456789abcdef";
const ALLOWED_ORIGIN: &str = "https://exam.example.com";
const FOREIGN_ORIGIN: &str = "https://attacker.example";
const EXIT_PIN: &str = "Guru-Exit-2468";
const GLOBAL_FORM_URL: &str = "https://docs.google.com/forms/d/e/global-fallback/viewform";
const EDGE_CLIENT_IP_HEADER: &str = "x-examshield-client-ip";
const EDGE_CLIENT_IP_SECRET: &str = "edge-test-secret-0123456789abcdef";
const PEER: SocketAddr = SocketAddr::new(
    std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 20, 30, 40)),
    50_000,
);
const ISO_CREATED: &str = "2026-11-15T00:00:00.000Z";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_millis() as i64
}

struct Harness {
    _dir: TempDir,
    store: Store,
    app: Router,
}

async fn harness() -> Harness {
    harness_with_config(Config {
        session_secret: Some(SecretString::new(SESSION_SECRET)),
        cookie_secure: false,
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        exit_pin: Some(SecretString::new(EXIT_PIN)),
        google_form_url: GLOBAL_FORM_URL.to_owned(),
        ..Config::default()
    })
    .await
}

async fn harness_with_config(mut config: Config) -> Harness {
    let dir = TempDir::new().expect("temp dir");
    let static_dir = dir.path().join("static");
    std::fs::create_dir_all(&static_dir).expect("static dir");
    std::fs::write(
        static_dir.join("index.html"),
        "<!doctype html><title>spa</title>",
    )
    .expect("index");

    let store = Store::open_local(dir.path().join("api-integration.db"))
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");

    config.static_dir = static_dir;
    let state = AppState::with_services(config, Readiness::ready(), store.clone())
        .expect("build integrated state");
    let app = examshield_backend::build_router(state);

    Harness {
        _dir: dir,
        store,
        app,
    }
}

impl Harness {
    async fn create_account(&self, username: &str, role: Role) {
        AccountRepository::new(self.store.clone())
            .create(NewAccount::with_role(username, PASSWORD, role))
            .await
            .expect("create account");
    }

    async fn set_active(&self, username: &str, active: bool) {
        self.store
            .execute(
                "UPDATE accounts SET active = ?1 WHERE username = ?2",
                &[
                    SqlValue::Integer(i64::from(active)),
                    SqlValue::Text(username.to_owned()),
                ],
            )
            .await
            .expect("update active");
    }

    async fn bump_session_version(&self, username: &str) {
        self.store
            .execute(
                "UPDATE accounts SET session_version = session_version + 1 WHERE username = ?1",
                &[SqlValue::Text(username.to_owned())],
            )
            .await
            .expect("bump session version");
    }

    async fn exam_count(&self) -> i64 {
        self.store
            .query_one("SELECT count(*) AS total FROM exams", &[])
            .await
            .expect("count exams")
            .and_then(|row| row.integer("total"))
            .expect("count")
    }

    async fn seed_attempt(&self, id: &str, deadline: i64, strikes: i64, unlock_code: Option<&str>) {
        self.store
            .execute(
                "INSERT INTO attempts (\
                     id, exam_id, subject, student_name, nisn, client_id, status, \
                     started_at, deadline, violations, strikes, unlock_count, unlock_code, \
                     resume_count, last_resume_at, created_at, updated_at\
                 ) VALUES (\
                     ?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7, ?8, 0, ?9, 0, ?10, \
                     0, ?7, ?11, ?11\
                 )",
                &[
                    SqlValue::Text(id.to_owned()),
                    SqlValue::Text("exam-integrated".to_owned()),
                    SqlValue::Text("Matematika Sintetis".to_owned()),
                    SqlValue::Text("Siti Aminah".to_owned()),
                    SqlValue::Text("0012345678".to_owned()),
                    SqlValue::Text("device-alpha-0001".to_owned()),
                    SqlValue::Text(ISO_CREATED.to_owned()),
                    SqlValue::Integer(deadline),
                    SqlValue::Integer(strikes),
                    unlock_code
                        .map(|code| SqlValue::Text(code.to_owned()))
                        .unwrap_or(SqlValue::Null),
                    SqlValue::Text(ISO_CREATED.to_owned()),
                ],
            )
            .await
            .expect("seed attempt");
    }

    async fn seed_log(&self, id: &str, attempt_id: &str, reason: &str) {
        self.store
            .execute(
                "INSERT INTO logs (\
                     id, attempt_id, kind, reason, total_violations, student_name, nisn, \
                     subject, \"timestamp\", created_at\
                 ) VALUES (?1, ?2, 'violation', ?3, 2, ?4, ?5, ?6, ?7, ?8)",
                &[
                    SqlValue::Text(id.to_owned()),
                    SqlValue::Text(attempt_id.to_owned()),
                    SqlValue::Text(reason.to_owned()),
                    SqlValue::Text("Siti Aminah".to_owned()),
                    SqlValue::Text("0012345678".to_owned()),
                    SqlValue::Text("Matematika Sintetis".to_owned()),
                    SqlValue::Text("15/11/2026, 07.00.00".to_owned()),
                    SqlValue::Text(ISO_CREATED.to_owned()),
                ],
            )
            .await
            .expect("seed audit log");
    }

    async fn seed_exam(&self, id: &str, pin: &str, url: &str, uses_global_url: bool) {
        self.store
            .execute(
                "INSERT INTO exams (\
                     id, subject, date, start_time, end_time, duration, pin, url, uses_global_url\
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                &[
                    SqlValue::Text(id.to_owned()),
                    SqlValue::Text("Matematika Sintetis".to_owned()),
                    SqlValue::Text("2026-11-16".to_owned()),
                    SqlValue::Text("08:00".to_owned()),
                    SqlValue::Text("10:00".to_owned()),
                    SqlValue::Integer(60),
                    SqlValue::Text(pin.to_owned()),
                    SqlValue::Text(url.to_owned()),
                    SqlValue::Integer(i64::from(uses_global_url)),
                ],
            )
            .await
            .expect("seed exam");
    }

    async fn set_global_form_url(&self, url: &str) {
        self.store
            .execute(
                "INSERT INTO settings (id, google_form_url) VALUES ('portal', ?1) \
                 ON CONFLICT(id) DO UPDATE SET google_form_url = excluded.google_form_url",
                &[SqlValue::Text(url.to_owned())],
            )
            .await
            .expect("set global form URL");
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
    text: String,
}

impl Reply {
    fn cookie(&self) -> String {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with("__session="))
            .and_then(|value| value.split(';').next())
            .map(str::to_owned)
            .expect("session cookie")
    }
}

fn request(
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        // Production supplies this through `into_make_service_with_connect_info`.
        .extension(ConnectInfo(PEER));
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

async fn send(app: &Router, request: Request<Body>) -> Reply {
    let response = app.clone().oneshot(request).await.expect("router response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("response body")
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
    request(
        Method::POST,
        "/api/login",
        &[],
        Some(json!({ "username": username, "password": password })),
    )
}

fn create_exam_request(cookie: &str, origin: &str) -> Request<Body> {
    request(
        Method::POST,
        "/api/exams",
        &[
            (header::COOKIE.as_str(), cookie),
            (header::ORIGIN.as_str(), origin),
        ],
        Some(json!({
            "subject": "Matematika Sintetis",
            "date": "2026-11-16",
            "startTime": "08:00",
            "endTime": "10:00",
            "duration": 60,
            "pin": "2468",
            "url": ""
        })),
    )
}

fn create_account_request(cookie: &str, origin: &str, username: &str) -> Request<Body> {
    request(
        Method::POST,
        "/api/admin/accounts",
        &[
            (header::COOKIE.as_str(), cookie),
            (header::ORIGIN.as_str(), origin),
        ],
        Some(json!({
            "username": username,
            "password": PASSWORD,
            "role": "teacher"
        })),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_then_teacher_exam_operations_run_through_the_combined_router() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;

    let login = send(&harness.app, login_request("guru", PASSWORD)).await;
    assert_eq!(login.status, StatusCode::OK, "{}", login.text);
    assert_eq!(login.body["ok"], json!(true));
    assert_eq!(login.body["user"]["username"], json!("guru"));
    assert_eq!(login.body["user"]["role"], json!("teacher"));
    let cookie = login.cookie();
    assert!(cookie.starts_with("__session="));

    let session = send(
        &harness.app,
        request(
            Method::GET,
            "/api/session",
            &[(header::COOKIE.as_str(), &cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(session.status, StatusCode::OK);
    assert_eq!(session.body["user"]["username"], json!("guru"));

    let created = send(&harness.app, create_exam_request(&cookie, ALLOWED_ORIGIN)).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text);
    assert_eq!(created.body["subject"], json!("Matematika Sintetis"));
    assert_eq!(created.body["pin"], json!("2468"));
    assert_eq!(created.body["usesGlobalUrl"], json!(true));
    let exam_id = created.body["id"].as_str().expect("exam id").to_owned();

    let public = send(&harness.app, request(Method::GET, "/api/exams", &[], None)).await;
    assert_eq!(public.status, StatusCode::OK);
    let exams = public.body["exams"].as_array().expect("exam list");
    assert_eq!(exams.len(), 1);
    assert!(exams[0].get("pin").is_none(), "public list leaked PIN");
    assert!(exams[0].get("url").is_none(), "public list leaked URL");
    assert!(
        exams[0].get("usesGlobalUrl").is_none(),
        "public list leaked URL policy"
    );

    let teacher_list = send(
        &harness.app,
        request(
            Method::GET,
            "/api/exams",
            &[(header::COOKIE.as_str(), &cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(teacher_list.status, StatusCode::OK);
    assert_eq!(teacher_list.body["exams"][0]["pin"], json!("2468"));

    let deleted = send(
        &harness.app,
        request(
            Method::DELETE,
            &format!("/api/exams/{exam_id}"),
            &[
                (header::COOKIE.as_str(), &cookie),
                (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
            ],
            None,
        ),
    )
    .await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.text);
    assert_eq!(deleted.body["ok"], json!(true));
    assert_eq!(harness.exam_count().await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_origin_cookie_mutation_is_rejected_before_persistence() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;

    let login = send(&harness.app, login_request("guru", PASSWORD)).await;
    let cookie = login.cookie();

    let rejected = send(&harness.app, create_exam_request(&cookie, FOREIGN_ORIGIN)).await;
    assert_eq!(rejected.status, StatusCode::FORBIDDEN, "{}", rejected.text);
    assert_eq!(rejected.body["code"], json!("csrf-rejected"));
    assert_eq!(harness.exam_count().await, 0);

    // A missing Origin is also rejected for an authenticated unsafe request.
    let missing = send(
        &harness.app,
        request(
            Method::POST,
            "/api/exams",
            &[(header::COOKIE.as_str(), &cookie)],
            Some(json!({
                "subject": "Fisika", "date": "2026-11-16", "startTime": "08:00",
                "endTime": "09:00", "duration": 60, "pin": "1234", "url": ""
            })),
        ),
    )
    .await;
    assert_eq!(missing.status, StatusCode::FORBIDDEN);
    assert_eq!(missing.body["code"], json!("csrf-rejected"));
    assert_eq!(harness.exam_count().await, 0);

    let allowed = send(&harness.app, create_exam_request(&cookie, ALLOWED_ORIGIN)).await;
    assert_eq!(allowed.status, StatusCode::CREATED, "{}", allowed.text);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_and_version_revoked_accounts_stop_resolving_immediately() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;

    let login = send(&harness.app, login_request("guru", PASSWORD)).await;
    let cookie = login.cookie();

    harness.set_active("guru", false).await;
    let session = send(
        &harness.app,
        request(
            Method::GET,
            "/api/session",
            &[(header::COOKIE.as_str(), &cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(session.body["user"], Value::Null);

    let denied = send(&harness.app, create_exam_request(&cookie, ALLOWED_ORIGIN)).await;
    assert_eq!(denied.status, StatusCode::UNAUTHORIZED, "{}", denied.text);
    assert_eq!(denied.body["message"], json!("Akses guru diperlukan."));
    assert_eq!(harness.exam_count().await, 0);

    harness.set_active("guru", true).await;
    harness.bump_session_version("guru").await;

    let revoked = send(
        &harness.app,
        request(
            Method::GET,
            "/api/session",
            &[(header::COOKIE.as_str(), &cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(revoked.body["user"], Value::Null);

    let denied = send(&harness.app, create_exam_request(&cookie, ALLOWED_ORIGIN)).await;
    assert_eq!(denied.status, StatusCode::UNAUTHORIZED);

    // A fresh login after the version bump is accepted again.
    let fresh = send(&harness.app, login_request("guru", PASSWORD)).await;
    assert_eq!(fresh.status, StatusCode::OK, "{}", fresh.text);
    let created = send(
        &harness.app,
        create_exam_request(&fresh.cookie(), ALLOWED_ORIGIN),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleted_account_cannot_resolve_or_mutate() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;
    let login = send(&harness.app, login_request("guru", PASSWORD)).await;
    let cookie = login.cookie();

    harness
        .store
        .execute(
            "DELETE FROM accounts WHERE username = ?1",
            &[SqlValue::Text("guru".to_owned())],
        )
        .await
        .expect("delete account");

    let session = send(
        &harness.app,
        request(
            Method::GET,
            "/api/session",
            &[(header::COOKIE.as_str(), &cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(session.body["user"], Value::Null);

    let denied = send(&harness.app, create_exam_request(&cookie, ALLOWED_ORIGIN)).await;
    assert_eq!(denied.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logout_requires_same_origin_and_clears_both_cookies() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;
    let login = send(&harness.app, login_request("guru", PASSWORD)).await;
    let cookie = login.cookie();

    let rejected = send(
        &harness.app,
        request(
            Method::POST,
            "/api/logout",
            &[
                (header::COOKIE.as_str(), &cookie),
                (header::ORIGIN.as_str(), FOREIGN_ORIGIN),
            ],
            None,
        ),
    )
    .await;
    assert_eq!(rejected.status, StatusCode::FORBIDDEN);
    assert_eq!(rejected.body["code"], json!("csrf-rejected"));

    let logged_out = send(
        &harness.app,
        request(
            Method::POST,
            "/api/logout",
            &[
                (header::COOKIE.as_str(), &cookie),
                (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
            ],
            None,
        ),
    )
    .await;
    assert_eq!(logged_out.status, StatusCode::OK, "{}", logged_out.text);
    assert_eq!(logged_out.body["ok"], json!(true));
    let cookies: Vec<_> = logged_out
        .headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    assert!(cookies.iter().any(|value| value.starts_with("__session=;")));
    assert!(cookies
        .iter()
        .any(|value| value.starts_with("examshield_session=;")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_rate_limit_uses_the_socket_peer_not_a_spoofed_forwarded_header() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;

    // No trusted proxy is configured, so each spoofed X-Forwarded-For value must
    // be ignored and all attempts share the real peer bucket.
    for attempt in 0..5 {
        let forwarded = format!("203.0.113.{attempt}");
        let reply = send(
            &harness.app,
            request(
                Method::POST,
                "/api/login",
                &[("x-forwarded-for", forwarded.as_str())],
                Some(json!({ "username": "guru", "password": "wrong-password" })),
            ),
        )
        .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{}", reply.text);
    }

    let limited = send(
        &harness.app,
        request(
            Method::POST,
            "/api/login",
            &[("x-forwarded-for", "203.0.113.99")],
            Some(json!({ "username": "guru", "password": "wrong-password" })),
        ),
    )
    .await;
    assert_eq!(
        limited.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        limited.text
    );
    assert!(limited.headers.contains_key(header::RETRY_AFTER));
    assert!(!limited.text.contains("wrong-password"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_and_static_behavior_survive_integration() {
    let harness = harness().await;

    let live = send(
        &harness.app,
        request(Method::GET, "/health/live", &[], None),
    )
    .await;
    assert_eq!(live.status, StatusCode::OK);
    assert_eq!(live.body["status"], json!("ok"));

    let ready = send(
        &harness.app,
        request(Method::GET, "/health/ready", &[], None),
    )
    .await;
    assert_eq!(ready.status, StatusCode::OK);
    assert_eq!(ready.body["status"], json!("ready"));

    let spa = send(
        &harness.app,
        request(Method::GET, "/teacher/monitoring", &[], None),
    )
    .await;
    assert_eq!(spa.status, StatusCode::OK);
    assert!(spa
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html")));

    let unknown = send(
        &harness.app,
        request(Method::GET, "/api/does-not-exist", &[], None),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.body["code"], json!("not_found"));
    assert!(!unknown.text.contains("spa"));

    // The unintegrated state keeps the readiness contract used by health tests.
    let health_only = examshield_backend::build_router(AppState::new(
        Config {
            static_dir: harness._dir.path().join("static"),
            ..Config::default()
        },
        Readiness::unavailable(),
    ));
    let not_ready = send(
        &health_only,
        request(Method::GET, "/health/ready", &[], None),
    )
    .await;
    assert_eq!(not_ready.status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn readiness_requires_a_verified_schema() {
    let dir = TempDir::new().expect("temp dir");
    let store = Store::open_local(dir.path().join("schema-check.db"))
        .await
        .expect("open isolated local database");

    // Empty database: verification must fail before migrations run.
    assert!(matches!(
        verify_schema(&store).await,
        Err(SchemaError::MissingTable | SchemaError::Unavailable)
    ));

    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");
    verify_schema(&store).await.expect("verified schema");

    // A ledger that no longer matches the committed checksums must fail closed.
    store
        .execute(
            "UPDATE schema_migrations SET checksum = 'tampered' WHERE version = '0001_initial'",
            &[],
        )
        .await
        .expect("tamper ledger");
    assert_eq!(
        verify_schema(&store).await.expect_err("checksum mismatch"),
        SchemaError::MigrationMismatch
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_construction_fails_closed_without_secret_or_origin() {
    let dir = TempDir::new().expect("temp dir");
    let store = Store::open_local(dir.path().join("state.db"))
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");

    let missing_secret = Config {
        static_dir: dir.path().join("static"),
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        ..Config::default()
    };
    assert!(AppState::with_services(missing_secret, Readiness::ready(), store.clone()).is_err());

    let missing_origin = Config {
        static_dir: dir.path().join("static"),
        session_secret: Some(SecretString::new(SESSION_SECRET)),
        exit_pin: Some(SecretString::new(EXIT_PIN)),
        ..Config::default()
    };
    assert!(AppState::with_services(missing_origin, Readiness::ready(), store.clone()).is_err());

    let weak_secret = Config {
        static_dir: dir.path().join("static"),
        session_secret: Some(SecretString::new("too-short")),
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        exit_pin: Some(SecretString::new(EXIT_PIN)),
        ..Config::default()
    };
    assert!(AppState::with_services(weak_secret, Readiness::ready(), store.clone()).is_err());

    let missing_exit_pin = Config {
        static_dir: dir.path().join("static"),
        session_secret: Some(SecretString::new(SESSION_SECRET)),
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        ..Config::default()
    };
    assert!(AppState::with_services(missing_exit_pin, Readiness::ready(), store).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_or_malformed_login_requests_are_bounded() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;

    let malformed = send(
        &harness.app,
        request(
            Method::POST,
            "/api/login",
            &[(header::CONTENT_TYPE.as_str(), "application/json")],
            None,
        ),
    )
    .await;
    assert_eq!(malformed.status, StatusCode::BAD_REQUEST);
    assert!(!malformed.text.contains("password"));

    let oversized = format!(
        "{{\"username\":\"guru\",\"password\":\"{}\"}}",
        "x".repeat(2 * 1024 * 1024)
    );
    let reply = send(
        &harness.app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/login")
            .header(header::CONTENT_TYPE, "application/json")
            .extension(ConnectInfo(PEER))
            .body(Body::from(oversized))
            .expect("request"),
    )
    .await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);

    let oversized_unlock = format!(
        "{{\"pin\":\"2468\",\"studentName\":\"Siti\",\"nisn\":\"001\",\"clientId\":\"device-alpha-0001\",\"pad\":\"{}\"}}",
        "x".repeat(2 * 1024 * 1024)
    );
    let oversized_unlock_len = oversized_unlock.len();
    let reply = send(
        &harness.app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/exams/exam-any/unlock")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, oversized_unlock_len.to_string())
            .extension(ConnectInfo(PEER))
            .body(Body::from(oversized_unlock))
            .expect("request"),
    )
    .await;
    assert_eq!(
        reply.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "{}",
        reply.text
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_trusted_proxy_supplies_the_forwarded_client_address() {
    let dir = TempDir::new().expect("temp dir");
    let static_dir = dir.path().join("static");
    std::fs::create_dir_all(&static_dir).expect("static dir");
    let store = Store::open_local(dir.path().join("proxy.db"))
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");
    let config = Config {
        static_dir,
        session_secret: Some(SecretString::new(SESSION_SECRET)),
        cookie_secure: false,
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        exit_pin: Some(SecretString::new(EXIT_PIN)),
        trusted_proxies: vec![
            examshield_backend::config::IpNet::parse("10.0.0.0/8").expect("trusted proxy")
        ],
        ..Config::default()
    };
    let state =
        AppState::with_services(config, Readiness::ready(), store.clone()).expect("build state");
    let app = examshield_backend::build_router(state);
    AccountRepository::new(store)
        .create(NewAccount::teacher("guru", PASSWORD))
        .await
        .expect("create account");

    // Each distinct forwarded client gets its own user bucket, while the
    // immediate peer is the trusted 10.20.30.40 configured above.
    for (index, forwarded) in ["198.51.100.1", "198.51.100.2", "198.51.100.3"]
        .into_iter()
        .enumerate()
    {
        let reply = send(
            &app,
            request(
                Method::POST,
                "/api/login",
                &[("x-forwarded-for", forwarded)],
                Some(json!({ "username": "guru", "password": "wrong-password" })),
            ),
        )
        .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "attempt {index}");
    }

    // The trusted forwarding chain is still rate limited on the IP bucket.
    let mut last = None;
    for _ in 0..18 {
        last = Some(
            send(
                &app,
                request(
                    Method::POST,
                    "/api/login",
                    &[("x-forwarded-for", "198.51.100.9")],
                    Some(json!({ "username": "guru", "password": "wrong-password" })),
                ),
            )
            .await,
        );
    }
    assert_eq!(
        last.expect("last response").status,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edge_authenticated_client_ip_header_supplies_distinct_buckets() {
    let harness = harness_with_config(Config {
        session_secret: Some(SecretString::new(SESSION_SECRET)),
        cookie_secure: false,
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        exit_pin: Some(SecretString::new(EXIT_PIN)),
        google_form_url: GLOBAL_FORM_URL.to_owned(),
        trusted_client_ip_header: Some(EDGE_CLIENT_IP_HEADER.to_owned()),
        trusted_client_ip_secret: Some(SecretString::new(EDGE_CLIENT_IP_SECRET)),
        ..Config::default()
    })
    .await;
    harness.create_account("guru", Role::Teacher).await;

    // Five distinct authenticated clients must each receive their own address
    // bucket, so the per-address limit is not reached.
    for attempt in 0..5 {
        let edge = format!("198.51.100.{attempt},{EDGE_CLIENT_IP_SECRET}");
        let reply = send(
            &harness.app,
            request(
                Method::POST,
                "/api/login",
                &[(EDGE_CLIENT_IP_HEADER, edge.as_str())],
                Some(json!({ "username": "guru", "password": "wrong-password" })),
            ),
        )
        .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "attempt {attempt}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spoofed_edge_header_without_the_secret_is_ignored() {
    let harness = harness_with_config(Config {
        session_secret: Some(SecretString::new(SESSION_SECRET)),
        cookie_secure: false,
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        exit_pin: Some(SecretString::new(EXIT_PIN)),
        google_form_url: GLOBAL_FORM_URL.to_owned(),
        trusted_client_ip_header: Some(EDGE_CLIENT_IP_HEADER.to_owned()),
        trusted_client_ip_secret: Some(SecretString::new(EDGE_CLIENT_IP_SECRET)),
        ..Config::default()
    })
    .await;
    harness.create_account("guru", Role::Teacher).await;

    // A client that guesses the header name but not the edge secret must not
    // be able to rotate its rate-limit identity.
    for attempt in 0..5 {
        let spoofed = format!("203.0.113.{attempt},wrong-secret");
        let reply = send(
            &harness.app,
            request(
                Method::POST,
                "/api/login",
                &[(EDGE_CLIENT_IP_HEADER, spoofed.as_str())],
                Some(json!({ "username": "guru", "password": "wrong-password" })),
            ),
        )
        .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "attempt {attempt}");
    }

    let limited = send(
        &harness.app,
        request(
            Method::POST,
            "/api/login",
            &[(EDGE_CLIENT_IP_HEADER, "203.0.113.99,wrong-secret")],
            Some(json!({ "username": "guru", "password": "wrong-password" })),
        ),
    )
    .await;
    assert_eq!(
        limited.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        limited.text
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edge_header_ignores_forwarded_headers_even_when_authenticated() {
    let harness = harness_with_config(Config {
        session_secret: Some(SecretString::new(SESSION_SECRET)),
        cookie_secure: false,
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        exit_pin: Some(SecretString::new(EXIT_PIN)),
        google_form_url: GLOBAL_FORM_URL.to_owned(),
        trusted_client_ip_header: Some(EDGE_CLIENT_IP_HEADER.to_owned()),
        trusted_client_ip_secret: Some(SecretString::new(EDGE_CLIENT_IP_SECRET)),
        ..Config::default()
    })
    .await;
    harness.create_account("guru", Role::Teacher).await;

    // The authenticated edge header is the only identity source. Rotating a
    // client-supplied X-Forwarded-For must not create fresh buckets.
    let edge = format!("198.51.100.7,{EDGE_CLIENT_IP_SECRET}");
    for attempt in 0..5 {
        let forwarded = format!("203.0.113.{attempt}");
        let reply = send(
            &harness.app,
            request(
                Method::POST,
                "/api/login",
                &[
                    (EDGE_CLIENT_IP_HEADER, edge.as_str()),
                    ("x-forwarded-for", forwarded.as_str()),
                ],
                Some(json!({ "username": "guru", "password": "wrong-password" })),
            ),
        )
        .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "attempt {attempt}");
    }

    let limited = send(
        &harness.app,
        request(
            Method::POST,
            "/api/login",
            &[
                (EDGE_CLIENT_IP_HEADER, edge.as_str()),
                ("x-forwarded-for", "203.0.113.99"),
            ],
            Some(json!({ "username": "guru", "password": "wrong-password" })),
        ),
    )
    .await;
    assert_eq!(
        limited.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        limited.text
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_authenticated_edge_header_falls_back_to_the_peer() {
    let harness = harness_with_config(Config {
        session_secret: Some(SecretString::new(SESSION_SECRET)),
        cookie_secure: false,
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        exit_pin: Some(SecretString::new(EXIT_PIN)),
        google_form_url: GLOBAL_FORM_URL.to_owned(),
        trusted_client_ip_header: Some(EDGE_CLIENT_IP_HEADER.to_owned()),
        trusted_client_ip_secret: Some(SecretString::new(EDGE_CLIENT_IP_SECRET)),
        ..Config::default()
    })
    .await;
    harness.create_account("guru", Role::Teacher).await;

    // Correct secret with a non-IP address fails closed to the socket peer,
    // so rotating the malformed address still shares one bucket.
    for attempt in 0..5 {
        let malformed = format!("not-an-ip-{attempt},{EDGE_CLIENT_IP_SECRET}");
        let reply = send(
            &harness.app,
            request(
                Method::POST,
                "/api/login",
                &[(EDGE_CLIENT_IP_HEADER, malformed.as_str())],
                Some(json!({ "username": "guru", "password": "wrong-password" })),
            ),
        )
        .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "attempt {attempt}");
    }

    let limited = send(
        &harness.app,
        request(
            Method::POST,
            "/api/login",
            &[(
                EDGE_CLIENT_IP_HEADER,
                "still-not-an-ip,edge-test-secret-0123456789abcdef",
            )],
            Some(json!({ "username": "guru", "password": "wrong-password" })),
        ),
    )
    .await;
    assert_eq!(
        limited.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        limited.text
    );
}

#[tokio::test]
async fn secret_values_never_appear_in_debug_output_or_responses() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;

    let rendered = format!("{:?}", harness.app);
    assert!(!rendered.contains(SESSION_SECRET));

    let login = send(&harness.app, login_request("guru", PASSWORD)).await;
    assert!(!login.text.contains(SESSION_SECRET));
    assert!(!login.text.contains(PASSWORD));
    assert!(!login.text.contains("password_hash"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn superadmin_account_crud_runs_through_the_combined_router() {
    let harness = harness().await;
    harness.create_account("admin", Role::Superadmin).await;
    harness.create_account("guru", Role::Teacher).await;

    let admin_login = send(&harness.app, login_request("admin", PASSWORD)).await;
    assert_eq!(admin_login.status, StatusCode::OK, "{}", admin_login.text);
    let admin_cookie = admin_login.cookie();

    // Non-superadmins are rejected even with a valid teacher session.
    let teacher_login = send(&harness.app, login_request("guru", PASSWORD)).await;
    let teacher_cookie = teacher_login.cookie();
    let denied = send(
        &harness.app,
        create_account_request(&teacher_cookie, ALLOWED_ORIGIN, "guru2"),
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.text);
    assert_eq!(
        denied.body["message"],
        json!("Akses superadmin diperlukan.")
    );

    // Anonymous requests are also rejected and never list accounts.
    let anonymous = send(
        &harness.app,
        request(Method::GET, "/api/admin/accounts", &[], None),
    )
    .await;
    assert_eq!(anonymous.status, StatusCode::FORBIDDEN);
    assert!(anonymous.body.get("accounts").is_none());

    // A cross-origin create is blocked before parsing or persistence.
    let cross_origin = send(
        &harness.app,
        create_account_request(&admin_cookie, FOREIGN_ORIGIN, "guru2"),
    )
    .await;
    assert_eq!(cross_origin.status, StatusCode::FORBIDDEN);
    assert_eq!(cross_origin.body["code"], json!("csrf-rejected"));

    let created = send(
        &harness.app,
        create_account_request(&admin_cookie, ALLOWED_ORIGIN, "guru2"),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text);
    let account = &created.body["account"];
    assert_eq!(account["username"], json!("guru2"));
    assert_eq!(account["role"], json!("teacher"));
    assert_eq!(account["active"], json!(true));
    assert!(account.get("password").is_none());
    assert!(account.get("passwordHash").is_none());
    assert!(account.get("sessionVersion").is_none());
    let account_id = account["id"].as_str().expect("account id").to_owned();

    let list = send(
        &harness.app,
        request(
            Method::GET,
            "/api/admin/accounts",
            &[(header::COOKIE.as_str(), &admin_cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(list.status, StatusCode::OK);
    let accounts = list.body["accounts"].as_array().expect("accounts");
    assert_eq!(accounts.len(), 3);
    assert!(accounts
        .iter()
        .all(|account| account.get("passwordHash").is_none()));

    // Disable the account, then prove the new session cannot log in.
    let disabled = send(
        &harness.app,
        request(
            Method::PATCH,
            &format!("/api/admin/accounts/{account_id}"),
            &[
                (header::COOKIE.as_str(), &admin_cookie),
                (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
            ],
            Some(json!({ "active": false })),
        ),
    )
    .await;
    assert_eq!(disabled.status, StatusCode::OK, "{}", disabled.text);
    assert_eq!(disabled.body["account"]["active"], json!(false));

    let blocked_login = send(&harness.app, login_request("guru2", PASSWORD)).await;
    assert_eq!(blocked_login.status, StatusCode::UNAUTHORIZED);

    let deleted = send(
        &harness.app,
        request(
            Method::DELETE,
            &format!("/api/admin/accounts/{account_id}"),
            &[
                (header::COOKIE.as_str(), &admin_cookie),
                (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
            ],
            None,
        ),
    )
    .await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.text);
    assert_eq!(deleted.body["ok"], json!(true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn teacher_attempt_mutations_run_through_the_combined_router() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;
    harness
        .seed_attempt("attempt-1", now_ms() + 600_000, 3, Some("111111"))
        .await;

    let login = send(&harness.app, login_request("guru", PASSWORD)).await;
    let cookie = login.cookie();

    let extend = |cookie: &str, origin: &str| {
        request(
            Method::POST,
            "/api/attempts/attempt-1/extend",
            &[
                (header::COOKIE.as_str(), cookie),
                (header::ORIGIN.as_str(), origin),
            ],
            Some(json!({ "minutes": 10, "reason": "Tambahan waktu" })),
        )
    };

    let extended = send(&harness.app, extend(&cookie, ALLOWED_ORIGIN)).await;
    assert_eq!(extended.status, StatusCode::OK, "{}", extended.text);
    assert_eq!(extended.body["ok"], json!(true));
    assert_eq!(extended.body["attempt"]["extensionCount"], json!(1));
    assert_eq!(extended.body["attempt"]["status"], json!("active"));

    // Cross-origin attempts are rejected before authorization or persistence.
    let cross_origin = send(&harness.app, extend(&cookie, FOREIGN_ORIGIN)).await;
    assert_eq!(cross_origin.status, StatusCode::FORBIDDEN);
    assert_eq!(cross_origin.body["code"], json!("csrf-rejected"));

    let anonymous = send(
        &harness.app,
        request(
            Method::POST,
            "/api/attempts/attempt-1/extend",
            &[(header::ORIGIN.as_str(), ALLOWED_ORIGIN)],
            Some(json!({ "minutes": 5 })),
        ),
    )
    .await;
    assert_eq!(
        anonymous.status,
        StatusCode::UNAUTHORIZED,
        "{}",
        anonymous.text
    );
    assert_eq!(anonymous.body["message"], json!("Akses guru diperlukan."));

    // The extension count did not advance from the rejected requests.
    let repository =
        examshield_backend::attempts::repository::AttemptRepository::new(harness.store.clone());
    let attempt = repository
        .get("attempt-1")
        .await
        .expect("read attempt")
        .expect("attempt exists");
    assert_eq!(attempt.extension_count, 1);
    assert_eq!(attempt.strikes, 3);

    let unlocked = send(
        &harness.app,
        request(
            Method::POST,
            "/api/attempts/attempt-1/teacher-unlock",
            &[
                (header::COOKIE.as_str(), &cookie),
                (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
            ],
            None,
        ),
    )
    .await;
    assert_eq!(unlocked.status, StatusCode::OK, "{}", unlocked.text);
    assert_eq!(unlocked.body["attempt"]["strikes"], json!(0));
    assert!(unlocked.body["attempt"]["unlockCode"].is_string());
    assert_ne!(unlocked.body["attempt"]["unlockCode"], json!("111111"));

    let ended = send(
        &harness.app,
        request(
            Method::POST,
            "/api/attempts/attempt-1/force-end",
            &[
                (header::COOKIE.as_str(), &cookie),
                (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
            ],
            None,
        ),
    )
    .await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.text);
    assert_eq!(ended.body["attempt"]["status"], json!("finished"));

    // Disabling the teacher revokes the signed session for teacher routes too.
    harness.set_active("guru", false).await;
    let revoked = send(&harness.app, extend(&cookie, ALLOWED_ORIGIN)).await;
    assert_eq!(revoked.status, StatusCode::UNAUTHORIZED, "{}", revoked.text);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_audit_and_violations_routes_enforce_roles_and_csrf() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;
    harness.create_account("admin", Role::Superadmin).await;
    harness.seed_log("log-1", "attempt-1", "Pindah tab").await;

    let teacher_login = send(&harness.app, login_request("guru", PASSWORD)).await;
    let teacher_cookie = teacher_login.cookie();
    let admin_login = send(&harness.app, login_request("admin", PASSWORD)).await;
    let admin_cookie = admin_login.cookie();

    // Anonymous reads fail closed with the legacy teacher error.
    let anonymous = send(
        &harness.app,
        request(Method::GET, "/api/settings", &[], None),
    )
    .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous.body["message"], json!("Akses guru diperlukan."));

    let teacher_settings = send(
        &harness.app,
        request(
            Method::GET,
            "/api/settings",
            &[(header::COOKIE.as_str(), &teacher_cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(
        teacher_settings.status,
        StatusCode::OK,
        "{}",
        teacher_settings.text
    );
    assert_eq!(
        teacher_settings.body["settings"]["googleFormUrl"],
        json!("")
    );
    assert_eq!(teacher_settings.body["settings"]["webhookUrl"], json!(""));

    let webhook = "https://script.google.com/macros/s/AKfycb-example/exec";
    let updated = send(
        &harness.app,
        request(
            Method::POST,
            "/api/settings",
            &[
                (header::COOKIE.as_str(), &teacher_cookie),
                (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
            ],
            Some(json!({ "webhookUrl": webhook })),
        ),
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK, "{}", updated.text);
    assert_eq!(updated.body["settings"]["webhookUrl"], json!(webhook));

    // Cross-origin and invalid webhook updates are rejected.
    let cross_origin = send(
        &harness.app,
        request(
            Method::POST,
            "/api/settings",
            &[
                (header::COOKIE.as_str(), &teacher_cookie),
                (header::ORIGIN.as_str(), FOREIGN_ORIGIN),
            ],
            Some(json!({ "webhookUrl": "https://attacker.example/hook" })),
        ),
    )
    .await;
    assert_eq!(cross_origin.status, StatusCode::FORBIDDEN);
    assert_eq!(cross_origin.body["code"], json!("csrf-rejected"));

    let invalid = send(
        &harness.app,
        request(
            Method::POST,
            "/api/settings",
            &[
                (header::COOKIE.as_str(), &teacher_cookie),
                (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
            ],
            Some(json!({ "webhookUrl": "http://script.google.com/macros/s/bad" })),
        ),
    )
    .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);

    // Teachers cannot read or write admin settings.
    let teacher_admin_read = send(
        &harness.app,
        request(
            Method::GET,
            "/api/admin/settings",
            &[(header::COOKIE.as_str(), &teacher_cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(teacher_admin_read.status, StatusCode::FORBIDDEN);
    assert_eq!(
        teacher_admin_read.body["message"],
        json!("Akses superadmin diperlukan.")
    );

    let teacher_admin_write = send(
        &harness.app,
        request(
            Method::POST,
            "/api/admin/settings",
            &[
                (header::COOKIE.as_str(), &teacher_cookie),
                (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
            ],
            Some(json!({ "googleFormUrl": "https://docs.google.com/forms/d/e/x/viewform" })),
        ),
    )
    .await;
    assert_eq!(teacher_admin_write.status, StatusCode::FORBIDDEN);

    let admin_settings = send(
        &harness.app,
        request(
            Method::GET,
            "/api/admin/settings",
            &[(header::COOKIE.as_str(), &admin_cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(
        admin_settings.status,
        StatusCode::OK,
        "{}",
        admin_settings.text
    );
    assert_eq!(
        admin_settings.body["settings"]["webhookUrl"],
        json!(webhook)
    );

    let form_url = "https://docs.google.com/forms/d/e/integration/viewform";
    let admin_updated = send(
        &harness.app,
        request(
            Method::POST,
            "/api/admin/settings",
            &[
                (header::COOKIE.as_str(), &admin_cookie),
                (header::ORIGIN.as_str(), ALLOWED_ORIGIN),
            ],
            Some(json!({ "googleFormUrl": form_url })),
        ),
    )
    .await;
    assert_eq!(
        admin_updated.status,
        StatusCode::OK,
        "{}",
        admin_updated.text
    );
    assert_eq!(
        admin_updated.body["settings"]["googleFormUrl"],
        json!(form_url)
    );
    assert!(
        admin_updated.body["settings"].get("webhookUrl").is_none(),
        "admin update response must only expose the form URL"
    );

    // The teacher read observes the shared settings row.
    let teacher_after = send(
        &harness.app,
        request(
            Method::GET,
            "/api/settings",
            &[(header::COOKIE.as_str(), &teacher_cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(
        teacher_after.body["settings"]["googleFormUrl"],
        json!(form_url)
    );
    assert_eq!(teacher_after.body["settings"]["webhookUrl"], json!(webhook));

    // Audit reads are teacher-visible, sanitized, and support the legacy limit.
    let logs = send(
        &harness.app,
        request(
            Method::GET,
            "/api/logs?limit=5",
            &[(header::COOKIE.as_str(), &teacher_cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(logs.status, StatusCode::OK, "{}", logs.text);
    assert_eq!(logs.body["limit"], json!(5));
    assert_eq!(logs.body["logs"].as_array().expect("logs").len(), 1);
    assert_eq!(logs.body["logs"][0]["violationType"], json!("Pindah tab"));
    assert_eq!(logs.body["logs"][0]["studentName"], json!("Siti Aminah"));
    assert!(logs.body["logs"][0].get("reason").is_none());

    let anonymous_logs = send(&harness.app, request(Method::GET, "/api/logs", &[], None)).await;
    assert_eq!(anonymous_logs.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        anonymous_logs.body["message"],
        json!("Akses guru diperlukan.")
    );

    let violations = send(
        &harness.app,
        request(
            Method::GET,
            "/api/teacher/violations",
            &[(header::COOKIE.as_str(), &teacher_cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(violations.status, StatusCode::OK, "{}", violations.text);
    assert_eq!(violations.body["logLimit"], json!(500));
    assert_eq!(violations.body["truncated"], json!(false));
    assert_eq!(violations.body["logs"].as_array().expect("logs").len(), 1);
}

fn unlock_request(exam_id: &str, pin: &str, extra_headers: &[(&str, &str)]) -> Request<Body> {
    unlock_request_for(exam_id, pin, "0012345678", extra_headers)
}

fn unlock_request_for(
    exam_id: &str,
    pin: &str,
    nisn: &str,
    extra_headers: &[(&str, &str)],
) -> Request<Body> {
    request(
        Method::POST,
        &format!("/api/exams/{exam_id}/unlock"),
        extra_headers,
        Some(json!({
            "pin": pin,
            "studentName": "Siti Aminah",
            "nisn": nisn,
            "clientId": "device-alpha-0001"
        })),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn student_unlock_heartbeat_and_exit_work_without_cookies() {
    let harness = harness().await;
    harness.seed_exam("exam-student", "2468", "", true).await;

    // No cookie, Origin, or Referer: the student surface is intentionally
    // non-cookie and must not be blocked by the browser CSRF policy.
    let unlocked = send(&harness.app, unlock_request("exam-student", "2468", &[])).await;
    assert_eq!(unlocked.status, StatusCode::OK, "{}", unlocked.text);
    assert_eq!(unlocked.body["ok"], json!(true));
    assert_eq!(unlocked.body["url"], json!(GLOBAL_FORM_URL));
    assert!(unlocked.body["exam"].get("pin").is_none());
    assert!(unlocked.body["exam"].get("url").is_none());
    assert!(unlocked.body["attempt"].get("clientId").is_none());
    let attempt_id = unlocked.body["attempt"]["id"]
        .as_str()
        .expect("attempt id")
        .to_owned();

    let heartbeat = send(
        &harness.app,
        request(
            Method::POST,
            &format!("/api/attempts/{attempt_id}/heartbeat"),
            &[],
            Some(json!({ "clientId": "device-alpha-0001" })),
        ),
    )
    .await;
    assert_eq!(heartbeat.status, StatusCode::OK, "{}", heartbeat.text);
    assert_eq!(heartbeat.body["ok"], json!(true));
    assert!(heartbeat.headers.contains_key("server-timing"));

    let wrong_exit = send(
        &harness.app,
        request(
            Method::POST,
            &format!("/api/attempts/{attempt_id}/exit"),
            &[],
            Some(json!({ "clientId": "device-alpha-0001", "pin": "wrong-pin" })),
        ),
    )
    .await;
    assert_eq!(wrong_exit.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        wrong_exit.body["message"],
        json!("PIN Guru Salah! Konfirmasi dengan pengawas Anda.")
    );

    let exited = send(
        &harness.app,
        request(
            Method::POST,
            &format!("/api/attempts/{attempt_id}/exit"),
            &[],
            Some(json!({ "clientId": "device-alpha-0001", "pin": EXIT_PIN })),
        ),
    )
    .await;
    assert_eq!(exited.status, StatusCode::OK, "{}", exited.text);
    assert_eq!(exited.body["ok"], json!(true));

    // A settings-row form URL overrides the injected fallback.
    let settings_url = "https://docs.google.com/forms/d/e/settings-override/viewform";
    harness.set_global_form_url(settings_url).await;
    harness.seed_exam("exam-settings", "1357", "", true).await;
    let overridden = send(
        &harness.app,
        unlock_request_for("exam-settings", "1357", "0099999991", &[]),
    )
    .await;
    assert_eq!(overridden.status, StatusCode::OK, "{}", overridden.text);
    assert_eq!(overridden.body["url"], json!(settings_url));

    // A per-exam URL always wins over the global URL.
    let per_exam_url = "https://docs.google.com/forms/d/e/per-exam/viewform";
    harness
        .seed_exam("exam-per-url", "8642", per_exam_url, false)
        .await;
    let per_exam = send(
        &harness.app,
        unlock_request_for("exam-per-url", "8642", "0099999992", &[]),
    )
    .await;
    assert_eq!(per_exam.status, StatusCode::OK, "{}", per_exam.text);
    assert_eq!(per_exam.body["url"], json!(per_exam_url));

    // The exam collection route still resolves beside the unlock child route.
    let list = send(&harness.app, request(Method::GET, "/api/exams", &[], None)).await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.text);
    assert_eq!(list.body["exams"].as_array().expect("exams").len(), 3);
    assert!(list.body["exams"]
        .as_array()
        .expect("exams")
        .iter()
        .all(|exam| exam.get("pin").is_none()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn student_unlock_rate_limit_ignores_spoofed_forwarding_and_trusts_configured_proxy() {
    // Untrusted peer: spoofed X-Forwarded-For values share one bucket.
    let untrusted = harness().await;
    untrusted.seed_exam("exam-rl", "2468", "", true).await;
    for index in 0..8 {
        let forwarded = format!("203.0.113.{index}");
        let reply = send(
            &untrusted.app,
            unlock_request(
                "exam-rl",
                "0000",
                &[("x-forwarded-for", forwarded.as_str())],
            ),
        )
        .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text);
    }
    let limited = send(
        &untrusted.app,
        unlock_request("exam-rl", "0000", &[("x-forwarded-for", "203.0.113.99")]),
    )
    .await;
    assert_eq!(
        limited.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        limited.text
    );
    assert!(limited.headers.contains_key(header::RETRY_AFTER));

    // Trusted proxy: distinct forwarded clients get independent buckets.
    let trusted = harness_with_config(Config {
        session_secret: Some(SecretString::new(SESSION_SECRET)),
        cookie_secure: false,
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        exit_pin: Some(SecretString::new(EXIT_PIN)),
        google_form_url: GLOBAL_FORM_URL.to_owned(),
        trusted_proxies: vec![
            examshield_backend::config::IpNet::parse("10.0.0.0/8").expect("trusted proxy")
        ],
        ..Config::default()
    })
    .await;
    trusted.seed_exam("exam-trusted", "2468", "", true).await;

    for index in 1..=9 {
        let forwarded = format!("198.51.100.{index}");
        let reply = send(
            &trusted.app,
            unlock_request(
                "exam-trusted",
                "0000",
                &[("x-forwarded-for", forwarded.as_str())],
            ),
        )
        .await;
        assert_eq!(
            reply.status,
            StatusCode::FORBIDDEN,
            "distinct forwarded client {index}: {}",
            reply.text
        );
    }

    // Repeating one forwarded client still exhausts its own bucket.
    for _ in 0..8 {
        let reply = send(
            &trusted.app,
            unlock_request(
                "exam-trusted",
                "0000",
                &[("x-forwarded-for", "198.51.100.50")],
            ),
        )
        .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }
    let limited = send(
        &trusted.app,
        unlock_request(
            "exam-trusted",
            "0000",
            &[("x-forwarded-for", "198.51.100.50")],
        ),
    )
    .await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn monitoring_routes_share_teacher_auth_and_read_the_same_store() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;
    harness
        .seed_attempt("monitor-1", now_ms() + 600_000, 1, Some("123456"))
        .await;
    harness
        .seed_log("monitor-log", "monitor-1", "Pindah tab")
        .await;

    let login = send(&harness.app, login_request("guru", PASSWORD)).await;
    let cookie = login.cookie();

    let attempts = send(
        &harness.app,
        request(
            Method::GET,
            "/api/attempts?status=open&limit=5",
            &[(header::COOKIE.as_str(), &cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(attempts.status, StatusCode::OK, "{}", attempts.text);
    assert_eq!(attempts.body["mode"], json!("open"));
    assert_eq!(
        attempts.body["attempts"]
            .as_array()
            .expect("attempts")
            .len(),
        1
    );
    assert_eq!(attempts.body["attempts"][0]["id"], json!("monitor-1"));
    assert!(attempts.body["attempts"][0].get("clientId").is_none());
    assert!(attempts.body["serverNow"].is_i64());
    assert!(attempts.headers.contains_key("server-timing"));

    let monitoring = send(
        &harness.app,
        request(
            Method::GET,
            "/api/teacher/monitoring",
            &[(header::COOKIE.as_str(), &cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(monitoring.status, StatusCode::OK, "{}", monitoring.text);
    assert_eq!(
        monitoring.body["active"].as_array().expect("active").len(),
        1
    );
    assert_eq!(monitoring.body["active"][0]["id"], json!("monitor-1"));
    assert!(monitoring.body["serverNow"].is_i64());

    let dashboard = send(
        &harness.app,
        request(
            Method::GET,
            "/api/teacher/dashboard",
            &[(header::COOKIE.as_str(), &cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(dashboard.status, StatusCode::OK, "{}", dashboard.text);
    assert_eq!(
        dashboard.body["dashboard"]["stats"]["activeCount"],
        json!(1)
    );
    assert_eq!(
        dashboard.body["dashboard"]["activeAttempts"]
            .as_array()
            .expect("active attempts")
            .len(),
        1
    );
    assert!(dashboard.body["dashboard"]["today"].is_string());
    assert!(dashboard.body["serverNow"].is_i64());

    // Unauthorized callers get the legacy teacher denial on every route.
    for path in [
        "/api/attempts",
        "/api/teacher/monitoring",
        "/api/teacher/dashboard",
    ] {
        let denied = send(&harness.app, request(Method::GET, path, &[], None)).await;
        assert_eq!(denied.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(
            denied.body["message"],
            json!("Akses guru diperlukan."),
            "{path}"
        );
    }

    let invalid = send(
        &harness.app,
        request(
            Method::GET,
            "/api/attempts?status=unknown",
            &[(header::COOKIE.as_str(), &cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST, "{}", invalid.text);
    assert_eq!(invalid.body["code"], json!("invalid-query"));

    // The same signed-session revocation applies to monitoring reads.
    harness.set_active("guru", false).await;
    let revoked = send(
        &harness.app,
        request(
            Method::GET,
            "/api/teacher/monitoring",
            &[(header::COOKIE.as_str(), &cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(revoked.status, StatusCode::UNAUTHORIZED);
}
