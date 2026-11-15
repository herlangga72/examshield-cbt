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

use std::net::SocketAddr;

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
const PEER: SocketAddr = SocketAddr::new(
    std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 20, 30, 40)),
    50_000,
);

struct Harness {
    _dir: TempDir,
    store: Store,
    app: Router,
}

async fn harness() -> Harness {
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

    let config = Config {
        static_dir,
        session_secret: Some(SecretString::new(SESSION_SECRET)),
        cookie_secure: false,
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        ..Config::default()
    };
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
        ..Config::default()
    };
    assert!(AppState::with_services(missing_origin, Readiness::ready(), store.clone()).is_err());

    let weak_secret = Config {
        static_dir: dir.path().join("static"),
        session_secret: Some(SecretString::new("too-short")),
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        ..Config::default()
    };
    assert!(AppState::with_services(weak_secret, Readiness::ready(), store).is_err());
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
