//! Real HTTP contract tests for the static SPA page-load endpoints.
//!
//! These tests mount the complete combined router (auth, accounts, exams,
//! attempts, settings, monitoring, and the new page-load reads) over an
//! isolated local libSQL database. They never read `.env`, connect to Turso, or
//! contact a deployed service.
//!
//! Coverage:
//! - every universal page load used by the static SPA resolves against the
//!   combined Rust router;
//! - anonymous and non-teacher callers fail closed on teacher reads;
//! - teacher exam and settings projections contain exactly the fields the page
//!   loads consume;
//! - admin bootstrap returns the legacy role-dependent shape and never leaks
//!   password hashes or session versions;
//! - dashboard, monitoring and violations page-load envelopes stay stable.

#![cfg(feature = "test-local")]

use std::{io::Read, net::SocketAddr};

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
    monitoring::time::jakarta_day,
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
const EXIT_PIN: &str = "Guru-Exit-2468";
const GLOBAL_FORM_URL: &str = "https://docs.google.com/forms/d/e/global-fallback/viewform";
const SETTINGS_FORM_URL: &str = "https://docs.google.com/forms/d/e/from-settings/viewform";
const WEBHOOK_URL: &str = "https://script.google.com/macros/s/AKfycb_synthetic/exec";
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

    let store = Store::open_local(dir.path().join("page-loads.db"))
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");

    let config = Config {
        session_secret: Some(SecretString::new(SESSION_SECRET)),
        cookie_secure: false,
        allowed_origins: vec![ALLOWED_ORIGIN.to_owned()],
        exit_pin: Some(SecretString::new(EXIT_PIN)),
        google_form_url: GLOBAL_FORM_URL.to_owned(),
        static_dir,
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

    async fn seed_exam(&self, id: &str, subject: &str, pin: &str, url: &str, global: bool) {
        self.store
            .execute(
                "INSERT INTO exams (\
                     id, subject, date, start_time, end_time, duration, pin, url, uses_global_url\
                 ) VALUES (?1, ?2, '2026-11-16', '08:00', '10:00', 60, ?3, ?4, ?5)",
                &[
                    SqlValue::Text(id.to_owned()),
                    SqlValue::Text(subject.to_owned()),
                    SqlValue::Text(pin.to_owned()),
                    SqlValue::Text(url.to_owned()),
                    SqlValue::Integer(i64::from(global)),
                ],
            )
            .await
            .expect("seed exam");
    }

    async fn seed_settings(&self, google_form_url: &str, webhook_url: &str) {
        self.store
            .execute(
                "INSERT INTO settings (id, google_form_url, webhook_url) VALUES ('portal', ?1, ?2) \
                 ON CONFLICT(id) DO UPDATE SET \
                 google_form_url = excluded.google_form_url, \
                 webhook_url = excluded.webhook_url",
                &[
                    SqlValue::Text(google_form_url.to_owned()),
                    SqlValue::Text(webhook_url.to_owned()),
                ],
            )
            .await
            .expect("seed settings");
    }

    async fn seed_log(&self, id: &str) {
        self.store
            .execute(
                "INSERT INTO logs (\
                     id, attempt_id, kind, reason, total_violations, student_name, nisn, \
                     subject, \"timestamp\", created_at\
                 ) VALUES (?1, 'attempt-page', 'violation', 'Pindah tab', 2, \
                 'Siti Aminah', '0012345678', 'Matematika Sintetis', \
                 '15/11/2026, 07.00.00', '2026-11-15T00:00:00.000Z')",
                &[SqlValue::Text(id.to_owned())],
            )
            .await
            .expect("seed log");
    }

    async fn login(&self, username: &str) -> String {
        let reply = send(
            &self.app,
            request(
                Method::POST,
                "/api/login",
                &[],
                Some(json!({ "username": username, "password": PASSWORD })),
            ),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
        reply.cookie()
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

    fn assert_no_store(&self) {
        assert_eq!(
            self.headers
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-store")
        );
        assert_eq!(
            self.headers
                .get("x-content-type-options")
                .and_then(|value| value.to_str().ok()),
            Some("nosniff")
        );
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

async fn get(app: &Router, path: &str, cookie: Option<&str>) -> Reply {
    let headers = cookie
        .map(|cookie| vec![(header::COOKIE.as_str(), cookie)])
        .unwrap_or_default();
    send(app, request(Method::GET, path, &headers, None)).await
}

fn object_keys(value: &Value) -> Vec<&str> {
    value
        .as_object()
        .expect("JSON object")
        .keys()
        .map(String::as_str)
        .collect()
}

fn sorted(mut keys: Vec<&str>) -> Vec<&str> {
    keys.sort_unstable();
    keys
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_teacher_page_load_rejects_anonymous_callers() {
    let harness = harness().await;

    for path in [
        "/api/teacher/exams",
        "/api/teacher/settings",
        "/api/teacher/dashboard",
        "/api/teacher/monitoring",
        "/api/teacher/violations",
    ] {
        let reply = get(&harness.app, path, None).await;
        assert_eq!(
            reply.status,
            StatusCode::UNAUTHORIZED,
            "{path}: {}",
            reply.text
        );
        assert_eq!(reply.body["message"], json!("Akses guru diperlukan."));
        assert!(
            !reply.text.contains("password"),
            "{path} leaked internal text: {}",
            reply.text
        );
    }

    // The session probe is public and reports anonymity instead of 401.
    let session = get(&harness.app, "/api/session", None).await;
    assert_eq!(session.status, StatusCode::OK);
    assert!(session.body["user"].is_null());

    // Admin bootstrap renders the login screen for anonymous callers.
    let bootstrap = get(&harness.app, "/api/admin/bootstrap", None).await;
    assert_eq!(bootstrap.status, StatusCode::OK);
    assert!(bootstrap.body["user"].is_null());
    assert_eq!(bootstrap.body["accounts"], json!([]));
    assert!(bootstrap.body["settings"].is_null());
    assert!(bootstrap.body["database"].is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bootstrap_json_is_gzipped_for_bandwidth_sensitive_clients() {
    let harness = harness().await;
    harness.seed_settings(SETTINGS_FORM_URL, WEBHOOK_URL).await;
    harness
        .seed_exam("exam-gzip", "Matematika Sintetis", "2468", "", true)
        .await;

    let response = harness
        .app
        .clone()
        .oneshot(request(
            Method::GET,
            "/api/bootstrap",
            &[("accept-encoding", "gzip")],
            None,
        ))
        .await
        .expect("router response");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|value| value.to_str().ok()),
        Some("gzip")
    );

    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("compressed body")
        .to_bytes();
    let mut json = String::new();
    flate2::read::GzDecoder::new(&bytes[..])
        .read_to_string(&mut json)
        .expect("valid gzip body");
    let value: Value = serde_json::from_str(&json).expect("json body");
    assert!(value["policy"].is_object());
    assert_eq!(value["exams"].as_array().map(Vec::len), Some(1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn student_bootstrap_returns_exams_and_policy_in_one_public_response() {
    let harness = harness().await;
    harness.seed_settings(SETTINGS_FORM_URL, WEBHOOK_URL).await;
    harness
        .seed_exam(
            "exam-explicit",
            "Matematika Sintetis",
            "2468",
            "https://docs.google.com/forms/d/e/explicit/viewform",
            false,
        )
        .await;
    harness
        .seed_exam("exam-global", "Fisika Sintetis", "1357", "", true)
        .await;
    harness.create_account("guru", Role::Teacher).await;
    let cookie = harness.login("guru").await;

    for (label, session) in [("anonymous", None), ("teacher", Some(cookie.as_str()))] {
        let reply = get(&harness.app, "/api/bootstrap", session).await;
        assert_eq!(reply.status, StatusCode::OK, "{label}: {}", reply.text);
        reply.assert_no_store();
        assert_eq!(
            sorted(object_keys(&reply.body)),
            vec!["exams", "policy"],
            "{label}"
        );

        let exams = reply.body["exams"].as_array().expect("exam list");
        assert_eq!(exams.len(), 2, "{label}");
        for exam in exams {
            let keys = sorted(object_keys(exam));
            assert_eq!(
                keys,
                vec![
                    "date",
                    "duration",
                    "endTime",
                    "hasForm",
                    "id",
                    "startTime",
                    "subject"
                ],
                "{label}"
            );
            assert!(
                !reply.text.contains("2468") && !reply.text.contains("1357"),
                "{label} leaked a PIN"
            );
        }

        let policy = &reply.body["policy"];
        assert!(policy["strikesBeforeLockdown"].is_number(), "{label}");
        assert!(policy["awayLockMs"].is_number(), "{label}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn teacher_exams_page_load_returns_the_exact_teacher_projection() {
    let harness = harness().await;
    harness.seed_settings(SETTINGS_FORM_URL, WEBHOOK_URL).await;
    harness
        .seed_exam(
            "exam-explicit",
            "Matematika Sintetis",
            "2468",
            "https://docs.google.com/forms/d/e/explicit/viewform",
            false,
        )
        .await;
    harness
        .seed_exam("exam-global", "Fisika Sintetis", "1357", "", true)
        .await;
    harness.create_account("guru", Role::Teacher).await;
    let cookie = harness.login("guru").await;

    let before = jakarta_day(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis() as i64,
    )
    .today;
    let reply = get(&harness.app, "/api/teacher/exams", Some(&cookie)).await;
    let after = jakarta_day(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis() as i64,
    )
    .today;

    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    reply.assert_no_store();
    assert_eq!(sorted(object_keys(&reply.body)), vec!["exams", "today"]);
    assert!(
        before == reply.body["today"].as_str().unwrap_or_default()
            || after == reply.body["today"].as_str().unwrap_or_default()
    );

    let exams = reply.body["exams"].as_array().expect("exams array");
    assert_eq!(exams.len(), 2);

    let explicit = exams
        .iter()
        .find(|exam| exam["id"] == json!("exam-explicit"))
        .expect("explicit exam");
    assert_eq!(
        sorted(object_keys(explicit)),
        vec![
            "date",
            "duration",
            "endTime",
            "hasForm",
            "id",
            "pin",
            "startTime",
            "subject",
            "url",
            "usesGlobalUrl",
        ]
    );
    assert_eq!(explicit["pin"], json!("2468"));
    assert_eq!(
        explicit["url"],
        json!("https://docs.google.com/forms/d/e/explicit/viewform")
    );
    assert_eq!(explicit["usesGlobalUrl"], json!(false));
    assert_eq!(explicit["hasForm"], json!(true));
    assert!(explicit.get("createdAt").is_none());
    assert!(explicit.get("clientId").is_none());

    let global = exams
        .iter()
        .find(|exam| exam["id"] == json!("exam-global"))
        .expect("global exam");
    assert_eq!(global["pin"], json!("1357"));
    assert_eq!(global["url"], json!(""));
    assert_eq!(global["usesGlobalUrl"], json!(true));
    // The settings row wins over the configured fallback and makes hasForm true.
    assert_eq!(global["hasForm"], json!(true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn teacher_exams_page_load_falls_back_to_the_configured_form_url() {
    let harness = harness().await;
    harness
        .seed_exam("exam-global", "Biologi Sintetis", "8642", "", true)
        .await;
    harness.create_account("guru", Role::Teacher).await;
    let cookie = harness.login("guru").await;

    let reply = get(&harness.app, "/api/teacher/exams", Some(&cookie)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    assert_eq!(reply.body["exams"][0]["hasForm"], json!(true));
    assert_eq!(reply.body["exams"][0]["url"], json!(""));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn teacher_settings_page_load_exposes_only_the_webhook_and_policy() {
    let harness = harness().await;
    harness.seed_settings(SETTINGS_FORM_URL, WEBHOOK_URL).await;
    harness.create_account("guru", Role::Teacher).await;
    let cookie = harness.login("guru").await;

    let reply = get(&harness.app, "/api/teacher/settings", Some(&cookie)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    reply.assert_no_store();
    assert_eq!(sorted(object_keys(&reply.body)), vec!["policy", "settings"]);
    assert_eq!(
        sorted(object_keys(&reply.body["settings"])),
        vec!["webhookUrl"]
    );
    assert_eq!(reply.body["settings"]["webhookUrl"], json!(WEBHOOK_URL));
    assert!(
        !reply.text.contains(SETTINGS_FORM_URL),
        "teacher settings leaked the global form URL: {}",
        reply.text
    );

    assert_eq!(
        reply.body["policy"],
        json!({
            "strikesBeforeLockdown": 3,
            "awayIgnoreMs": 1200,
            "awayLockMs": 6000,
            "maxViolationReasonLength": 200,
            "attemptResumeGraceMs": 1500,
            "violationDedupeMs": 3000
        })
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admin_bootstrap_returns_the_role_dependent_page_contract() {
    let harness = harness().await;
    harness.seed_settings(SETTINGS_FORM_URL, WEBHOOK_URL).await;
    harness.create_account("guru", Role::Teacher).await;
    harness.create_account("admin", Role::Superadmin).await;

    let teacher_cookie = harness.login("guru").await;
    let teacher = get(&harness.app, "/api/admin/bootstrap", Some(&teacher_cookie)).await;
    assert_eq!(teacher.status, StatusCode::OK, "{}", teacher.text);
    assert_eq!(teacher.body["user"]["username"], json!("guru"));
    assert_eq!(teacher.body["user"]["role"], json!("teacher"));
    assert_eq!(teacher.body["accounts"], json!([]));
    assert!(teacher.body["settings"].is_null());
    assert!(teacher.body["database"].is_null());
    assert_eq!(
        sorted(object_keys(&teacher.body)),
        vec!["accounts", "database", "settings", "user"]
    );

    let admin_cookie = harness.login("admin").await;
    let admin = get(&harness.app, "/api/admin/bootstrap", Some(&admin_cookie)).await;
    assert_eq!(admin.status, StatusCode::OK, "{}", admin.text);
    admin.assert_no_store();
    assert_eq!(admin.body["user"]["username"], json!("admin"));
    assert_eq!(admin.body["user"]["role"], json!("superadmin"));

    let accounts = admin.body["accounts"].as_array().expect("accounts array");
    assert_eq!(accounts.len(), 2);
    for account in accounts {
        assert_eq!(
            sorted(object_keys(account)),
            vec![
                "active",
                "assignedRoom",
                "createdAt",
                "id",
                "role",
                "updatedAt",
                "username",
            ]
        );
        assert!(account.get("passwordHash").is_none());
        assert!(account.get("sessionVersion").is_none());
    }

    assert_eq!(
        admin.body["settings"],
        json!({ "googleFormUrl": SETTINGS_FORM_URL, "webhookUrl": WEBHOOK_URL })
    );
    assert_eq!(
        admin.body["database"],
        json!({
            "driver": "turso",
            "driverOverride": null,
            "firebaseConfigured": false
        })
    );
    assert!(!admin.text.contains("password_hash"));
    assert!(!admin.text.contains("session_version"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dashboard_monitoring_and_violations_page_loads_are_mounted() {
    let harness = harness().await;
    harness.create_account("guru", Role::Teacher).await;
    harness.seed_log("log-page-1").await;
    let cookie = harness.login("guru").await;

    let session = get(&harness.app, "/api/session", Some(&cookie)).await;
    assert_eq!(session.status, StatusCode::OK);
    assert_eq!(
        sorted(object_keys(&session.body["user"])),
        vec!["assignedRoom", "id", "role", "username"]
    );
    assert_eq!(session.body["user"]["role"], json!("teacher"));

    let dashboard = get(&harness.app, "/api/teacher/dashboard", Some(&cookie)).await;
    assert_eq!(dashboard.status, StatusCode::OK, "{}", dashboard.text);
    dashboard.assert_no_store();
    assert_eq!(
        sorted(object_keys(&dashboard.body)),
        vec!["dashboard", "serverNow", "today"]
    );
    assert_eq!(
        sorted(object_keys(&dashboard.body["dashboard"])),
        vec![
            "activeAttempts",
            "attentionAttempts",
            "examProgress",
            "recentLogs",
            "serverNow",
            "stats",
            "today",
            "todayExams",
        ]
    );
    assert_eq!(
        sorted(object_keys(&dashboard.body["dashboard"]["stats"])),
        vec![
            "activeCount",
            "completionRate",
            "expiredCount",
            "finishedToday",
            "violationsToday",
        ]
    );

    let monitoring = get(&harness.app, "/api/teacher/monitoring", Some(&cookie)).await;
    assert_eq!(monitoring.status, StatusCode::OK, "{}", monitoring.text);
    monitoring.assert_no_store();
    assert_eq!(
        sorted(object_keys(&monitoring.body)),
        vec!["active", "serverNow"]
    );
    assert!(monitoring.body["active"].is_array());

    let violations = get(&harness.app, "/api/teacher/violations", Some(&cookie)).await;
    assert_eq!(violations.status, StatusCode::OK, "{}", violations.text);
    violations.assert_no_store();
    assert_eq!(
        sorted(object_keys(&violations.body)),
        vec!["logLimit", "logs", "truncated"]
    );
    assert_eq!(violations.body["logLimit"], json!(500));
    assert_eq!(violations.body["truncated"], json!(false));
    let logs = violations.body["logs"].as_array().expect("logs array");
    assert_eq!(logs.len(), 1);
    assert_eq!(
        sorted(object_keys(&logs[0])),
        vec![
            "attemptId",
            "createdAt",
            "id",
            "kind",
            "nisn",
            "studentName",
            "subject",
            "timestamp",
            "totalViolations",
            "violationType",
        ]
    );
}
