//! HTTP contract tests for the standalone student attempt endpoints.
//!
//! The production modules are imported from the public `examshield_backend`
//! crate. Every test uses an isolated local libSQL database, an injected fixed
//! clock and deterministic identifier/code generation. Nothing reads `.env`,
//! Turso, or a deployed service.
//!
//! Coverage:
//! - unlock start, wrong PIN, missing/short device, missing exam, malformed JSON;
//! - public exam projection without PIN or per-exam URL;
//! - same-device resume, other-device rejection with committed strike;
//! - missing global form URL;
//! - heartbeat before/at deadline, `Server-Timing`, repeated expiry;
//! - resume finished/expired/wrong device;
//! - exit PIN, default/custom reason and idempotent finish;
//! - violation validation, device binding, dedupe, strike lock and expiry.

#![cfg(feature = "test-local")]
#![allow(dead_code)]

use examshield_backend::{attempts, storage};

use attempts::student_handlers;

use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use storage::{run_embedded_migrations, SqlValue, Store};
use student_handlers::{student_routes, FixedClock, RandomSource, StudentState};
use tempfile::TempDir;
use tower::ServiceExt;

const BASE: i64 = 1_760_000_000_000;
const CLIENT: &str = "device-alpha-0001";
const OTHER_CLIENT: &str = "device-beta-0002";
const EXAM: &str = "exam-1";
const PIN: &str = "2468";
const FORM_URL: &str = "https://forms.example.invalid/synthetic-form";
const EXIT_PIN: &str = "Guru123";

struct TestRandom {
    next: AtomicU64,
}

impl TestRandom {
    fn new() -> Self {
        Self {
            next: AtomicU64::new(0),
        }
    }
}

impl RandomSource for TestRandom {
    fn attempt_id(&self) -> String {
        format!("attempt-{}", self.next.fetch_add(1, Ordering::SeqCst))
    }

    fn unlock_code(&self) -> String {
        let value = self.next.fetch_add(1, Ordering::SeqCst);
        format!("{:06}", 100_000 + (value % 900_000))
    }
}

struct Harness {
    _dir: TempDir,
    store: Store,
    clock: Arc<FixedClock>,
    app: Router,
}

async fn migrated_store(dir: &TempDir) -> Store {
    let store = Store::open_local(dir.path().join("student-http.db"))
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");
    store
}

async fn harness() -> Harness {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&dir).await;
    let clock = Arc::new(FixedClock::new(BASE));
    let state = StudentState::new(store.clone())
        .with_clock(clock.clone())
        .with_random(Arc::new(TestRandom::new()))
        .with_exit_pin(EXIT_PIN);
    let app = student_routes(state);
    Harness {
        _dir: dir,
        store,
        clock,
        app,
    }
}

async fn seed_exam(store: &Store, id: &str, pin: &str, url: &str) {
    let uses_global_url = i64::from(url.is_empty());
    store
        .execute(
            "INSERT INTO exams \
             (id, subject, date, start_time, end_time, duration, pin, url, uses_global_url) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            &[
                SqlValue::Text(id.to_owned()),
                SqlValue::Text("Matematika Sintetis".to_owned()),
                SqlValue::Text("2026-11-16".to_owned()),
                SqlValue::Text("08:00".to_owned()),
                SqlValue::Text("10:00".to_owned()),
                SqlValue::Integer(1),
                SqlValue::Text(pin.to_owned()),
                SqlValue::Text(url.to_owned()),
                SqlValue::Integer(uses_global_url),
            ],
        )
        .await
        .expect("seed exam");
}

async fn post(app: &Router, uri: &str, body: &str) -> (StatusCode, HeaderMap, Value) {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("build request");
    let response = app.clone().oneshot(request).await.expect("send request");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("read body")
        .to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, headers, value)
}

async fn post_json(app: &Router, uri: &str, body: Value) -> (StatusCode, HeaderMap, Value) {
    post(app, uri, &body.to_string()).await
}

/// Sends a request with an explicit socket peer so per-address buckets can be
/// exercised without binding a real listener.
async fn post_from(
    app: &Router,
    uri: &str,
    body: &str,
    address: [u8; 4],
) -> (StatusCode, HeaderMap, Value) {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(SocketAddr::from((address, 40_000))))
        .body(Body::from(body.to_owned()))
        .expect("build request");
    let response = app.clone().oneshot(request).await.expect("send request");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("read body")
        .to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, headers, value)
}

async fn post_json_from(
    app: &Router,
    uri: &str,
    body: Value,
    address: [u8; 4],
) -> (StatusCode, HeaderMap, Value) {
    post_from(app, uri, &body.to_string(), address).await
}

fn assert_rate_limited(status: StatusCode, headers: &HeaderMap, body: &Value, window: u64) {
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body: {body}");
    let retry_after = headers
        .get(header::RETRY_AFTER)
        .expect("retry-after header")
        .to_str()
        .expect("ascii header")
        .parse::<u64>()
        .expect("numeric retry-after");
    assert!(
        (1..=window).contains(&retry_after),
        "retry-after outside 1..={window}: {retry_after}"
    );
    let message = body["message"].as_str().expect("message");
    assert!(
        message.starts_with("Terlalu banyak percobaan. Coba lagi dalam "),
        "message: {message}"
    );
    assert!(message.ends_with(" detik."), "message: {message}");
    assert!(body.get("code").is_none());
}

fn unlock_body(client_id: &str) -> Value {
    json!({
        "pin": PIN,
        "studentName": "Siti Aminah",
        "nisn": "0012345678",
        "clientId": client_id,
    })
}

async fn attempt_row(store: &Store, id: &str) -> Option<storage::Row> {
    store
        .query_one(
            "SELECT * FROM attempts WHERE id = ?1",
            &[SqlValue::Text(id.to_owned())],
        )
        .await
        .expect("read attempt")
}

async fn log_count(store: &Store, attempt_id: &str, kind: &str) -> i64 {
    store
        .query_one(
            "SELECT count(*) AS total FROM logs WHERE attempt_id = ?1 AND kind = ?2",
            &[
                SqlValue::Text(attempt_id.to_owned()),
                SqlValue::Text(kind.to_owned()),
            ],
        )
        .await
        .expect("count logs")
        .expect("count row")
        .integer("total")
        .expect("integer count")
}

async fn start_attempt(harness: &Harness, client_id: &str) -> String {
    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        unlock_body(client_id),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "unlock failed: {body}");
    body["attempt"]["id"]
        .as_str()
        .expect("attempt id")
        .to_owned()
}

// ---------------------------------------------------------------------------
// Exam unlock / start
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unlock_starts_an_attempt_and_never_leaks_pin_or_stored_url() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;

    let (status, headers, body) = post_json(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        unlock_body(CLIENT),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body["ok"], true);
    assert_eq!(body["resumed"], false);
    assert_eq!(body["url"], FORM_URL);
    assert_eq!(body["serverNow"], BASE);
    assert_eq!(body["exam"]["id"], EXAM);
    assert_eq!(body["exam"]["subject"], "Matematika Sintetis");
    assert_eq!(body["exam"]["date"], "2026-11-16");
    assert_eq!(body["exam"]["startTime"], "08:00");
    assert_eq!(body["exam"]["endTime"], "10:00");
    assert_eq!(body["exam"]["duration"], 1);
    assert_eq!(body["exam"]["hasForm"], true);

    let exam = body["exam"].as_object().expect("exam object");
    assert!(exam.get("pin").is_none(), "PIN leaked: {exam:?}");
    assert!(exam.get("url").is_none(), "per-exam URL leaked: {exam:?}");
    assert!(exam.get("usesGlobalUrl").is_none());

    let attempt = body["attempt"].as_object().expect("attempt object");
    assert_eq!(attempt["status"], "active");
    assert_eq!(attempt["deadline"], BASE + 60_000);
    assert_eq!(attempt["remainingSeconds"], 60);
    assert_eq!(attempt["violations"], 0);
    assert_eq!(attempt["strikes"], 0);
    assert!(attempt.get("clientId").is_none());
    assert!(attempt.get("unlockCode").is_none());

    let id = attempt["id"].as_str().expect("attempt id");
    assert!(id.starts_with("attempt-"));
    let stored = attempt_row(&harness.store, id).await.expect("attempt row");
    assert_eq!(stored.text("status"), Some("active"));
    assert_eq!(stored.integer("deadline"), Some(BASE + 60_000));
    assert_eq!(stored.text("client_id"), Some(CLIENT));
}

#[tokio::test]
async fn unlock_rejects_a_wrong_pin_without_creating_an_attempt() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;

    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        json!({
            "pin": "0000",
            "studentName": "Siti Aminah",
            "nisn": "0012345678",
            "clientId": CLIENT,
        }),
    )
    .await;

    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["message"],
        "PIN ujian salah! Silakan tanyakan kepada pengawas/guru."
    );
    assert!(body.get("code").is_none());
    assert!(attempt_row(&harness.store, "attempt-0").await.is_none());
}

#[tokio::test]
async fn unlock_validates_name_device_and_exam_before_starting() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let uri = format!("/api/exams/{EXAM}/unlock");

    let (status, _, body) =
        post_json(&harness.app, &uri, json!({"pin": PIN, "clientId": CLIENT})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Nama dan NISN wajib diisi.");

    let (status, _, body) = post_json(&harness.app, &uri, unlock_body("short")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Identitas perangkat tidak valid.");

    let (status, _, body) = post_json(
        &harness.app,
        "/api/exams/exam-missing/unlock",
        unlock_body(CLIENT),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], "Jadwal ujian tidak ditemukan.");

    let (status, _, body) = post(&harness.app, &uri, "{not-json").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Format permintaan tidak valid.");
}

#[tokio::test]
async fn same_device_start_resumes_and_another_device_gets_a_strike() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;

    harness.clock.set(BASE + 1_000);
    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        unlock_body(CLIENT),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["resumed"], true);
    assert_eq!(body["attempt"]["id"], id);
    assert_eq!(body["url"], FORM_URL);

    harness.clock.set(BASE + 2_000);
    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        unlock_body(OTHER_CLIENT),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "other-device");
    assert_eq!(
        body["message"],
        "Sesi ujian ini sedang aktif di perangkat lain. Minta guru mengakhiri sesi lama sebelum mencoba lagi."
    );

    let stored = attempt_row(&harness.store, &id).await.expect("attempt row");
    assert_eq!(stored.integer("violations"), Some(1));
    assert_eq!(stored.integer("strikes"), Some(1));
    assert_eq!(
        stored.text("last_violation_reason"),
        Some("Membuka ujian dari perangkat lain")
    );
    assert_eq!(log_count(&harness.store, &id, "violation").await, 1);
}

#[tokio::test]
async fn unlock_reports_a_missing_form_url_after_the_legacy_start() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, "").await;

    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        unlock_body(CLIENT),
    )
    .await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body["message"],
        "URL Google Form belum dikonfigurasi. Atur dari dashboard superadmin."
    );
    // Legacy behavior: the attempt is created before the URL check.
    assert!(attempt_row(&harness.store, "attempt-0").await.is_some());
}

#[tokio::test]
async fn unlock_uses_the_global_form_url_when_the_exam_has_none() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, "").await;
    harness
        .store
        .execute(
            "INSERT INTO settings (id, google_form_url) VALUES ('portal', ?1)",
            &[SqlValue::Text(FORM_URL.to_owned())],
        )
        .await
        .expect("seed settings");

    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        unlock_body(CLIENT),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["url"], FORM_URL);
    assert_eq!(body["exam"]["hasForm"], true);
}

// ---------------------------------------------------------------------------
// Heartbeat
// ---------------------------------------------------------------------------

#[tokio::test]
async fn heartbeat_reports_remaining_time_and_a_server_timing_header() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;

    harness.clock.set(BASE + 1_000);
    let (status, headers, body) = post_json(
        &harness.app,
        &format!("/api/attempts/{id}/heartbeat"),
        json!({ "clientId": CLIENT }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let timing = headers["server-timing"].to_str().expect("server timing");
    assert!(timing.starts_with("heartbeat;dur="), "timing: {timing}");
    assert!(timing["heartbeat;dur=".len()..].parse::<f64>().is_ok());
    assert_eq!(body["ok"], true);
    assert_eq!(body["serverNow"], BASE + 1_000);
    assert_eq!(body["attempt"]["id"], id);
    assert_eq!(body["attempt"]["status"], "active");
    assert_eq!(body["attempt"]["deadline"], BASE + 60_000);
    assert_eq!(body["attempt"]["remainingSeconds"], 59);
}

#[tokio::test]
async fn heartbeat_expires_at_the_deadline_and_logs_expiry_once() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;

    harness.clock.set(BASE + 60_000);
    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/attempts/{id}/heartbeat"),
        json!({ "clientId": CLIENT }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["attempt"]["status"], "expired");
    assert_eq!(body["attempt"]["remainingSeconds"], 0);
    assert_eq!(body["attempt"]["endedAt"], BASE + 60_000);
    assert_eq!(body["attempt"]["exitReason"], "Waktu ujian habis");
    assert_eq!(log_count(&harness.store, &id, "expired").await, 1);

    harness.clock.set(BASE + 65_000);
    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/attempts/{id}/heartbeat"),
        json!({ "clientId": CLIENT }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["attempt"]["status"], "expired");
    assert_eq!(log_count(&harness.store, &id, "expired").await, 1);
}

#[tokio::test]
async fn heartbeat_enforces_device_identity() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    let uri = format!("/api/attempts/{id}/heartbeat");

    let (status, _, body) = post_json(&harness.app, &uri, json!({"clientId": OTHER_CLIENT})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "wrong-device");

    let (status, _, body) = post_json(&harness.app, &uri, json!({"clientId": "short"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Identitas perangkat tidak valid.");

    let (status, _, body) = post_json(&harness.app, &uri, json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Identitas perangkat tidak valid.");

    let (status, _, body) = post_json(
        &harness.app,
        "/api/attempts/missing/heartbeat",
        json!({"clientId": CLIENT}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "not-found");
}

// ---------------------------------------------------------------------------
// Resume
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resume_returns_the_exam_and_rejects_expired_sessions() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;

    harness.clock.set(BASE + 1_000);
    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/attempts/{id}/resume"),
        json!({ "clientId": CLIENT }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["resumed"], true);
    assert_eq!(body["url"], FORM_URL);
    assert_eq!(body["exam"]["id"], EXAM);
    assert!(body["exam"].get("pin").is_none());
    assert_eq!(body["attempt"]["id"], id);
    assert_eq!(body["attempt"]["status"], "active");

    harness.clock.set(BASE + 60_000);
    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/attempts/{id}/resume"),
        json!({ "clientId": CLIENT }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "expired");
    assert_eq!(body["message"], "Waktu ujian sudah habis.");

    let stored = attempt_row(&harness.store, &id).await.expect("attempt row");
    assert_eq!(stored.text("status"), Some("expired"));
    assert_eq!(stored.integer("ended_at"), None);
}

#[tokio::test]
async fn resume_rejects_the_wrong_device_and_finished_sessions() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    let uri = format!("/api/attempts/{id}/resume");

    let (status, _, body) = post_json(&harness.app, &uri, json!({"clientId": OTHER_CLIENT})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "wrong-device");

    let (status, _, _) = post_json(
        &harness.app,
        &format!("/api/attempts/{id}/exit"),
        json!({"clientId": CLIENT, "pin": EXIT_PIN}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, body) = post_json(&harness.app, &uri, json!({"clientId": CLIENT})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "finished");
}

// ---------------------------------------------------------------------------
// Exit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn exit_requires_the_supervisor_pin_and_ends_the_attempt_once() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    let uri = format!("/api/attempts/{id}/exit");

    let (status, _, body) = post_json(
        &harness.app,
        &uri,
        json!({"clientId": "short", "pin": EXIT_PIN}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Identitas perangkat tidak valid.");

    let (status, _, body) = post_json(
        &harness.app,
        &uri,
        json!({"clientId": CLIENT, "pin": "salah"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body["message"],
        "PIN Guru Salah! Konfirmasi dengan pengawas Anda."
    );
    assert_eq!(
        attempt_row(&harness.store, &id)
            .await
            .expect("attempt row")
            .text("status"),
        Some("active")
    );

    harness.clock.set(BASE + 5_000);
    let (status, _, body) = post_json(
        &harness.app,
        &uri,
        json!({"clientId": CLIENT, "pin": EXIT_PIN, "reason": "  Ujian selesai  "}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    let stored = attempt_row(&harness.store, &id).await.expect("attempt row");
    assert_eq!(stored.text("status"), Some("finished"));
    assert_eq!(stored.text("exit_reason"), Some("Ujian selesai"));
    assert_eq!(log_count(&harness.store, &id, "exit").await, 1);

    // A retry is successful but does not append a second exit audit entry.
    let (status, _, body) = post_json(
        &harness.app,
        &uri,
        json!({"clientId": CLIENT, "pin": EXIT_PIN}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(log_count(&harness.store, &id, "exit").await, 1);
}

#[tokio::test]
async fn exit_uses_the_legacy_default_reason_and_rejects_another_device() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    let uri = format!("/api/attempts/{id}/exit");

    let (status, _, body) = post_json(
        &harness.app,
        &uri,
        json!({"clientId": OTHER_CLIENT, "pin": EXIT_PIN}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "wrong-device");

    let (status, _, _) = post_json(
        &harness.app,
        &uri,
        json!({"clientId": CLIENT, "pin": EXIT_PIN}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let stored = attempt_row(&harness.store, &id).await.expect("attempt row");
    assert_eq!(
        stored.text("exit_reason"),
        Some("Ujian diakhiri dengan PIN guru")
    );
}

// ---------------------------------------------------------------------------
// Violations
// ---------------------------------------------------------------------------

#[tokio::test]
async fn violations_require_complete_data_and_the_owning_device() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    let uri = format!("/api/attempts/{id}/violations");

    let (status, _, body) = post_json(&harness.app, &uri, json!({"clientId": CLIENT})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Data pelanggaran tidak lengkap.");

    let (status, _, body) = post_json(&harness.app, &uri, json!({"reason": "Membuka tab"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Data pelanggaran tidak lengkap.");

    let (status, _, body) = post_json(
        &harness.app,
        &uri,
        json!({"clientId": OTHER_CLIENT, "reason": "Membuka tab"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "wrong-device");
}

#[tokio::test]
async fn violations_increment_strikes_lock_and_dedupe() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    let uri = format!("/api/attempts/{id}/violations");

    let mut last = Value::Null;
    for (index, reason) in ["Membuka tab lain", "Keluar layar", "Mencoba menyalin"]
        .into_iter()
        .enumerate()
    {
        harness.clock.set(BASE + 1_000 + (index as i64) * 4_000);
        let (status, _, body) = post_json(
            &harness.app,
            &uri,
            json!({"clientId": CLIENT, "reason": reason}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["ok"], true);
        assert_eq!(body["violations"], index as u64 + 1);
        assert_eq!(body["strikes"], index as u64 + 1);
        assert_eq!(body["shouldLock"], index >= 2);
        last = body;
    }
    assert_eq!(last["strikes"], 3);

    // Identical reason inside the 3 s window returns the same counters and
    // writes no additional audit entry.
    harness.clock.set(BASE + 9_500);
    let (status, _, body) = post_json(
        &harness.app,
        &uri,
        json!({"clientId": CLIENT, "reason": "Mencoba menyalin"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["violations"], 3);
    assert_eq!(body["strikes"], 3);
    assert_eq!(log_count(&harness.store, &id, "violation").await, 3);

    // An expired attempt returns the documented `expired` flag.
    harness.clock.set(BASE + 60_000);
    let (status, _, body) = post_json(
        &harness.app,
        &uri,
        json!({"clientId": CLIENT, "reason": "Terlambat"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "expired");
    assert_eq!(body["expired"], true);
    assert_eq!(
        attempt_row(&harness.store, &id)
            .await
            .expect("attempt row")
            .text("status"),
        Some("expired")
    );
}

#[tokio::test]
async fn violation_reasons_are_truncated_to_two_hundred_characters() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;

    let reason = "x".repeat(300);
    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/attempts/{id}/violations"),
        json!({"clientId": CLIENT, "reason": reason}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["violations"], 1);

    let stored = attempt_row(&harness.store, &id).await.expect("attempt row");
    assert_eq!(
        stored
            .text("last_violation_reason")
            .expect("reason")
            .chars()
            .count(),
        200
    );
}

#[tokio::test]
async fn exam_unlock_accepts_alphanumeric_participant_id_and_numeric_exam_room() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;

    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        json!({
            "pin": PIN,
            "studentName": "Budi Santoso",
            "nisn": "XII-TKJ-01A",
            "examRoom": "3",
            "clientId": CLIENT,
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["attempt"]["nisn"], "XII-TKJ-01A");
    assert_eq!(body["attempt"]["examRoom"], "3");

    let id = body["attempt"]["id"].as_str().expect("attempt id");
    let stored = attempt_row(&harness.store, id).await.expect("attempt row");
    assert_eq!(stored.text("nisn"), Some("XII-TKJ-01A"));
    assert_eq!(stored.text("exam_room"), Some("3"));
}

#[tokio::test]
async fn exam_unlock_rejects_non_numeric_exam_room() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;

    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        json!({
            "pin": PIN,
            "studentName": "Budi Santoso",
            "nisn": "XII-TKJ-01A",
            "examRoom": "Ruang 3A",
            "clientId": CLIENT,
        }),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Ruang ujian harus berupa angka.");
}

#[tokio::test]
async fn exam_unlock_normalizes_leading_zero_room_before_storage() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;

    let (status, _, body) = post_json(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        json!({
            "pin": PIN,
            "studentName": "Budi Santoso",
            "nisn": "XII-TKJ-01A",
            "examRoom": "007",
            "clientId": CLIENT,
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["attempt"]["examRoom"], "7");

    let id = body["attempt"]["id"].as_str().expect("attempt id");
    let stored = attempt_row(&harness.store, id).await.expect("attempt row");
    assert_eq!(
        stored.text("exam_room"),
        Some("7"),
        "a leading zero must not let a student evade the room-scoped teacher"
    );
}

// ---------------------------------------------------------------------------
// Rate limiting
// ---------------------------------------------------------------------------

#[tokio::test]
async fn exam_unlock_rate_limit_returns_429_with_retry_after_and_isolates_addresses() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let uri = format!("/api/exams/{EXAM}/unlock");
    let first = [10, 0, 0, 1];
    let second = [10, 0, 0, 2];
    let wrong = json!({
        "pin": "0000",
        "studentName": "Siti Aminah",
        "nisn": "0012345678",
        "clientId": CLIENT,
    });

    for _ in 0..8 {
        let (status, _, body) = post_json_from(&harness.app, &uri, wrong.clone(), first).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    }

    let (status, headers, body) = post_json_from(&harness.app, &uri, wrong.clone(), first).await;
    assert_rate_limited(status, &headers, &body, 300);

    // A different address has its own bucket.
    let (status, _, body) = post_json_from(&harness.app, &uri, wrong, second).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
}

#[tokio::test]
async fn successful_exam_pin_check_resets_the_address_and_exam_bucket() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let uri = format!("/api/exams/{EXAM}/unlock");
    let address = [10, 0, 0, 3];
    let wrong = json!({
        "pin": "0000",
        "studentName": "Siti Aminah",
        "nisn": "0012345678",
        "clientId": OTHER_CLIENT,
    });

    for _ in 0..7 {
        let (status, _, _) = post_json_from(&harness.app, &uri, wrong.clone(), address).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    let (status, _, body) = post_json_from(&harness.app, &uri, unlock_body(CLIENT), address).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");

    // The success cleared the bucket, so another full window of failures is
    // allowed before the 429.
    for _ in 0..8 {
        let (status, _, body) = post_json_from(&harness.app, &uri, wrong.clone(), address).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
    }
    let (status, headers, body) = post_json_from(&harness.app, &uri, wrong, address).await;
    assert_rate_limited(status, &headers, &body, 300);
}

// ---------------------------------------------------------------------------
// Student attempt unlock
// ---------------------------------------------------------------------------

async fn stored_unlock_code(store: &Store, id: &str) -> String {
    attempt_row(store, id)
        .await
        .expect("attempt row")
        .text("unlock_code")
        .expect("stored unlock code")
        .to_owned()
}

async fn unlock_attempt(
    app: &Router,
    id: &str,
    client_id: &str,
    pin: &str,
    address: [u8; 4],
) -> (StatusCode, HeaderMap, Value) {
    post_json_from(
        app,
        &format!("/api/attempts/{id}/unlock"),
        json!({"clientId": client_id, "pin": pin}),
        address,
    )
    .await
}

#[tokio::test]
async fn attempt_unlock_clears_strikes_rotates_the_code_and_audits() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    let code = stored_unlock_code(&harness.store, &id).await;

    // Build three strikes through the documented proctoring path.
    for (index, reason) in ["Membuka tab lain", "Keluar layar", "Mencoba menyalin"]
        .into_iter()
        .enumerate()
    {
        harness.clock.set(BASE + 1_000 + (index as i64) * 4_000);
        let (status, _, body) = post_json(
            &harness.app,
            &format!("/api/attempts/{id}/violations"),
            json!({"clientId": CLIENT, "reason": reason}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
    }

    harness.clock.set(BASE + 20_000);
    let (status, headers, body) =
        unlock_attempt(&harness.app, &id, CLIENT, &code, [10, 0, 1, 1]).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body["ok"], true);
    assert_eq!(body["attempt"]["id"], id);
    assert_eq!(body["attempt"]["status"], "active");
    assert_eq!(body["attempt"]["strikes"], 0);
    assert_eq!(body["attempt"]["violations"], 3);
    assert_eq!(body["attempt"]["unlockCount"], 1);
    assert!(body["attempt"].get("unlockCode").is_none());
    assert!(body["attempt"].get("clientId").is_none());

    let rotated = stored_unlock_code(&harness.store, &id).await;
    assert_ne!(rotated, code);
    assert_eq!(rotated.len(), 6);
    assert!(rotated.bytes().all(|byte| byte.is_ascii_digit()));
    assert_eq!(log_count(&harness.store, &id, "unlock").await, 1);

    // Spaces and dashes are stripped before the constant-time comparison.
    let (status, _, body) = unlock_attempt(
        &harness.app,
        &id,
        CLIENT,
        &format!(" {} ", rotated),
        [10, 0, 1, 1],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["attempt"]["unlockCount"], 2);

    // The spent code is no longer accepted.
    let (status, _, body) =
        unlock_attempt(&harness.app, &id, CLIENT, &rotated, [10, 0, 1, 1]).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "old code should be spent: {body}"
    );
    assert_eq!(body["code"], "wrong-code");
}

#[tokio::test]
async fn attempt_unlock_enforces_device_activity_and_code_presence() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    let code = stored_unlock_code(&harness.store, &id).await;
    let address = [10, 0, 1, 2];

    let (status, _, body) = unlock_attempt(&harness.app, &id, OTHER_CLIENT, &code, address).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "wrong-device");

    let (status, _, body) = unlock_attempt(&harness.app, &id, "short", &code, address).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Identitas perangkat tidak valid.");

    let (status, _, body) = unlock_attempt(&harness.app, &id, CLIENT, "999999", address).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "wrong-code");
    assert_eq!(
        body["message"],
        "Kode kunci salah. Minta kode terbaru kepada guru."
    );

    let (status, _, body) = unlock_attempt(&harness.app, &id, CLIENT, "", address).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "wrong-code");

    let (status, _, _) = post_json(
        &harness.app,
        &format!("/api/attempts/{id}/exit"),
        json!({"clientId": CLIENT, "pin": EXIT_PIN}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, body) = unlock_attempt(&harness.app, &id, CLIENT, &code, address).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "expired");
}

#[tokio::test]
async fn attempt_unlock_reports_a_missing_server_side_code() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    harness
        .store
        .execute(
            "UPDATE attempts SET unlock_code = NULL WHERE id = ?1",
            &[SqlValue::Text(id.clone())],
        )
        .await
        .expect("clear unlock code");

    let (status, _, body) =
        unlock_attempt(&harness.app, &id, CLIENT, "123456", [10, 0, 1, 3]).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "code-missing");
    assert_eq!(
        body["message"],
        "Kode kunci belum dibuat. Minta guru membuka kunci dari panel pengawasan."
    );
}

#[tokio::test]
async fn attempt_unlock_rate_limit_returns_429_and_resets_after_success() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    let code = stored_unlock_code(&harness.store, &id).await;
    let address = [10, 0, 1, 4];

    for _ in 0..5 {
        let (status, _, body) = unlock_attempt(&harness.app, &id, CLIENT, "000000", address).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
        assert_eq!(body["code"], "wrong-code");
    }

    // The sixth request is still inside the bucket and succeeds; success
    // clears the counter.
    let (status, _, body) = unlock_attempt(&harness.app, &id, CLIENT, &code, address).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");

    for _ in 0..6 {
        let (status, _, body) = unlock_attempt(&harness.app, &id, CLIENT, "000000", address).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    }
    let (status, headers, body) =
        unlock_attempt(&harness.app, &id, CLIENT, "000000", address).await;
    assert_rate_limited(status, &headers, &body, 300);

    // Another address is not affected by this address+attempt bucket.
    let (status, _, body) =
        unlock_attempt(&harness.app, &id, CLIENT, "000000", [10, 0, 1, 5]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");

    // A different attempt has its own bucket even for the same address.
    seed_exam(&harness.store, "exam-2", PIN, FORM_URL).await;
    let (status, _, body) = post_json_from(
        &harness.app,
        "/api/exams/exam-2/unlock",
        json!({
            "pin": PIN,
            "studentName": "Budi Santoso",
            "nisn": "0099999999",
            "clientId": OTHER_CLIENT,
        }),
        address,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let second_id = body["attempt"]["id"].as_str().expect("second attempt id");
    let (status, _, body) =
        unlock_attempt(&harness.app, second_id, OTHER_CLIENT, "000000", address).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_attempt_unlock_spends_the_code_only_once() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    let code = stored_unlock_code(&harness.store, &id).await;
    let uri = format!("/api/attempts/{id}/unlock");

    // Both requests carry the same valid code from different addresses so only
    // the repository transaction, not the limiter, decides the winner.
    let first = post_json_from(
        &harness.app,
        &uri,
        json!({"clientId": CLIENT, "pin": code.clone()}),
        [10, 0, 1, 6],
    );
    let second = post_json_from(
        &harness.app,
        &uri,
        json!({"clientId": CLIENT, "pin": code}),
        [10, 0, 1, 7],
    );
    let (first, second) = tokio::join!(first, second);

    let mut statuses = [first.0, second.0];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::OK, StatusCode::UNAUTHORIZED],
        "exactly one concurrent request may spend the code"
    );
    let loser = if first.0 == StatusCode::UNAUTHORIZED {
        first.2
    } else {
        second.2
    };
    assert_eq!(loser["code"], "wrong-code");

    let stored = attempt_row(&harness.store, &id).await.expect("attempt row");
    assert_eq!(stored.integer("unlock_count"), Some(1));
    assert_eq!(log_count(&harness.store, &id, "unlock").await, 1);
}

#[tokio::test]
async fn student_endpoint_rate_limits_use_the_documented_windows() {
    let harness = harness().await;
    seed_exam(&harness.store, EXAM, PIN, FORM_URL).await;
    let id = start_attempt(&harness, CLIENT).await;
    let address = [10, 0, 2, 1];

    // Heartbeat: 120 per minute per address and attempt.
    for _ in 0..120 {
        let (status, _, body) = post_json_from(
            &harness.app,
            &format!("/api/attempts/{id}/heartbeat"),
            json!({"clientId": CLIENT}),
            address,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
    }
    let (status, headers, body) = post_json_from(
        &harness.app,
        &format!("/api/attempts/{id}/heartbeat"),
        json!({"clientId": CLIENT}),
        address,
    )
    .await;
    assert_rate_limited(status, &headers, &body, 60);

    // Resume: 60 per minute per address and attempt.
    for _ in 0..60 {
        let (status, _, body) = post_json_from(
            &harness.app,
            &format!("/api/attempts/{id}/resume"),
            json!({"clientId": CLIENT}),
            address,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
    }
    let (status, headers, body) = post_json_from(
        &harness.app,
        &format!("/api/attempts/{id}/resume"),
        json!({"clientId": CLIENT}),
        address,
    )
    .await;
    assert_rate_limited(status, &headers, &body, 60);

    // Violations: 60 per minute per address and attempt.
    for _ in 0..60 {
        let (status, _, body) = post_json_from(
            &harness.app,
            &format!("/api/attempts/{id}/violations"),
            json!({"clientId": CLIENT, "reason": "Membuka tab"}),
            address,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
    }
    let (status, headers, body) = post_json_from(
        &harness.app,
        &format!("/api/attempts/{id}/violations"),
        json!({"clientId": CLIENT, "reason": "Membuka tab"}),
        address,
    )
    .await;
    assert_rate_limited(status, &headers, &body, 60);

    // Exit: 6 per five minutes per address and attempt. Wrong PINs consume
    // the bucket without ending the attempt.
    for _ in 0..6 {
        let (status, _, body) = post_json_from(
            &harness.app,
            &format!("/api/attempts/{id}/exit"),
            json!({"clientId": CLIENT, "pin": "salah"}),
            address,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    }
    let (status, headers, body) = post_json_from(
        &harness.app,
        &format!("/api/attempts/{id}/exit"),
        json!({"clientId": CLIENT, "pin": "salah"}),
        address,
    )
    .await;
    assert_rate_limited(status, &headers, &body, 300);
    assert_eq!(
        attempt_row(&harness.store, &id)
            .await
            .expect("attempt row")
            .text("status"),
        Some("active")
    );
}
