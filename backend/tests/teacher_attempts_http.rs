//! Task D3: HTTP contract tests for the standalone teacher attempt handlers.
//!
//! The production module is included with `#[path]` because
//! `attempts/mod.rs`, `lib.rs` and the shared router are owned by the
//! coordinator. Every test drives a real Axum router with
//! `tower::ServiceExt::oneshot`, so extractors, status codes, headers, JSON
//! serialization and the transactional repository all run for real.
//!
//! Each test uses an isolated local libSQL database and an injected fixed
//! clock and unlock-code source. Concurrency tests open two independent
//! database connections to the same temporary file. Nothing reads `.env`,
//! Turso, or a deployed service.
//!
//! Coverage:
//! - extend active/expired, finish rejection, validation order and bounds;
//! - force-end success, idempotent retry and missing rows;
//! - teacher-unlock strike reset and code rotation;
//! - unlock-code rotation without clearing strikes;
//! - role/session denial, unavailable auth backend, superadmin access;
//! - same-origin CSRF guard, including missing/cross-origin/cross-site headers;
//! - signed session resolution, revocation, forgery and directory failure;
//! - two-connection concurrent extensions and teacher unlocks;
//! - closed response shape and one audit row per accepted event.

#![cfg(feature = "test-local")]
#![allow(dead_code)]

pub mod auth {
    pub use examshield_backend::auth::*;
}

pub mod storage {
    pub use examshield_backend::storage::*;
}

pub mod attempts {
    pub mod cache {
        pub use examshield_backend::attempts::cache::*;
    }
    pub mod lifecycle {
        pub use examshield_backend::attempts::lifecycle::*;
    }
    pub mod model {
        pub use examshield_backend::attempts::model::*;
    }
    pub mod repository {
        pub use examshield_backend::attempts::repository::*;
    }
}

pub mod exams {
    pub mod time {
        pub use examshield_backend::exams::time::*;
    }
}

pub mod webhook {
    pub use examshield_backend::webhook::*;
}

pub mod settings {
    pub use examshield_backend::settings::{PolicyCache, SupervisionPolicy};
}

#[path = "../src/features/attempts/teacher_handlers.rs"]
mod teacher_handlers;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicI64, AtomicU64, Ordering},
        Arc,
    },
};

use axum::{
    body::Body,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

use attempts::lifecycle::{EXTEND_FINISHED_MESSAGE, FORCE_END_REASON};
use auth::{session::SessionSigner, AccountDirectory, AccountRecord, Role, SessionUser};
use exams::time::format_utc_iso;
use examshield_backend::config::SecretString;
use storage::{run_embedded_migrations, Row, SqlValue, Store};
use teacher_handlers::{
    AuthBackendError, Clock, DenyAllTeacherAuth, SignedSessionTeacherAuth, TeacherApi, TeacherAuth,
    UnlockCodeSource,
};

const BASE: i64 = 1_760_000_000_000;
const ORIGIN: &str = "https://exam.example.invalid";
const ATTEMPT: &str = "attempt-teacher-1";
const OLD_CODE: &str = "123456";
const DEVICE: &str = "device-alpha-0001";

fn iso(ms: i64) -> String {
    format_utc_iso(ms)
}

#[derive(Debug)]
struct TestClock {
    now: AtomicI64,
}

impl TestClock {
    fn new(now: i64) -> Self {
        Self {
            now: AtomicI64::new(now),
        }
    }

    fn set(&self, now: i64) {
        self.now.store(now, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// Deterministic six-digit codes that never collide with [`OLD_CODE`].
struct SequenceCodes {
    next: AtomicU64,
}

impl SequenceCodes {
    fn new() -> Self {
        Self {
            next: AtomicU64::new(0),
        }
    }
}

impl UnlockCodeSource for SequenceCodes {
    fn next_code(&self) -> String {
        let value = self.next.fetch_add(1, Ordering::SeqCst);
        format!("{:06}", 800_000 + (value % 100_000))
    }
}

/// Test-only adapter: trusts a header, which production code must never do.
struct HeaderAuth;

impl TeacherAuth for HeaderAuth {
    fn resolve_actor(&self, headers: &HeaderMap) -> Result<Option<SessionUser>, AuthBackendError> {
        match headers
            .get("x-test-actor")
            .and_then(|value| value.to_str().ok())
        {
            Some("teacher") => Ok(Some(user("teacher-1", "guru", Role::Teacher))),
            Some("superadmin") => Ok(Some(user("admin-1", "admin", Role::Superadmin))),
            Some("backend-error") => Err(AuthBackendError::unavailable()),
            _ => Ok(None),
        }
    }
}

fn user(id: &str, username: &str, role: Role) -> SessionUser {
    SessionUser {
        id: id.to_owned(),
        username: username.to_owned(),
        role,
        assigned_room: String::new(),
    }
}

#[derive(Default)]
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
    type Error = std::io::Error;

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

struct FailingDirectory;

impl AccountDirectory for FailingDirectory {
    type Error = std::io::Error;

    fn find_by_username(&self, _username: &str) -> Result<Option<AccountRecord>, Self::Error> {
        Err(std::io::Error::other("synthetic directory outage"))
    }

    fn find_by_id(&self, _id: &str) -> Result<Option<AccountRecord>, Self::Error> {
        Err(std::io::Error::other("synthetic directory outage"))
    }
}

fn account(active: bool, session_version: i64) -> AccountRecord {
    AccountRecord {
        id: "teacher-1".to_owned(),
        username: "guru".to_owned(),
        role: Role::Teacher,
        assigned_room: String::new(),
        active,
        session_version,
        password_hash: String::new(),
    }
}

struct Fixture {
    _dir: TempDir,
    db_path: PathBuf,
    store: Store,
    clock: Arc<TestClock>,
    codes: Arc<SequenceCodes>,
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let db_path = dir.path().join("teacher-attempts-http.db");
        let store = Store::open_local(&db_path)
            .await
            .expect("open isolated local database");
        run_embedded_migrations(&store)
            .await
            .expect("apply committed migrations");
        Self {
            _dir: dir,
            db_path,
            store,
            clock: Arc::new(TestClock::new(BASE)),
            codes: Arc::new(SequenceCodes::new()),
        }
    }

    async fn independent_store(&self) -> Store {
        Store::open_local(&self.db_path)
            .await
            .expect("open independent local connection")
    }

    fn app<A: TeacherAuth + 'static>(&self, auth: A) -> Router {
        self.app_with_store(self.store.clone(), auth)
    }

    fn app_with_store<A: TeacherAuth + 'static>(&self, store: Store, auth: A) -> Router {
        let csrf = auth::csrf::CsrfPolicy::new([ORIGIN]).expect("origin policy");
        TeacherApi::new(store, auth, csrf)
            .with_clock(self.clock.clone())
            .with_unlock_codes(self.codes.clone())
            .router()
    }

    fn teacher_app(&self) -> Router {
        self.app(HeaderAuth)
    }

    async fn seed(&self, status: &str, deadline: i64, strikes: u32, code: Option<&str>) {
        seed_attempt(&self.store, ATTEMPT, status, deadline, strikes, code).await;
    }
}

async fn seed_attempt(
    store: &Store,
    id: &str,
    status: &str,
    deadline: i64,
    strikes: u32,
    code: Option<&str>,
) {
    let started = iso(BASE - 60_000);
    let created = iso(BASE - 60_000);
    let ended = match status {
        "finished" => Some(iso(deadline)),
        "expired" => Some(iso(deadline)),
        _ => None,
    };
    let exit_reason = match status {
        "finished" => Some("Ujian selesai"),
        "expired" => Some("Waktu ujian habis"),
        _ => None,
    };

    store
        .execute(
            "INSERT INTO attempts (\
                 id, exam_id, subject, student_name, nisn, client_id, status, \
                 started_at, deadline, violations, strikes, unlock_count, unlock_code, \
                 resume_count, last_resume_at, ended_at, exit_reason, created_at, updated_at\
             ) VALUES (\
                 ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19\
             )",
            &[
                SqlValue::Text(id.to_owned()),
                SqlValue::Text("exam-1".to_owned()),
                SqlValue::Text("Matematika Sintetis".to_owned()),
                SqlValue::Text("Siti Aminah".to_owned()),
                SqlValue::Text("0012345678".to_owned()),
                SqlValue::Text(DEVICE.to_owned()),
                SqlValue::Text(status.to_owned()),
                SqlValue::Text(started),
                SqlValue::Integer(deadline),
                SqlValue::Integer(0),
                SqlValue::Integer(i64::from(strikes)),
                SqlValue::Integer(0),
                code.map(|value| SqlValue::Text(value.to_owned()))
                    .unwrap_or(SqlValue::Null),
                SqlValue::Integer(0),
                SqlValue::Text(iso(BASE - 60_000)),
                ended.map(SqlValue::Text).unwrap_or(SqlValue::Null),
                exit_reason
                    .map(|value| SqlValue::Text(value.to_owned()))
                    .unwrap_or(SqlValue::Null),
                SqlValue::Text(created),
                SqlValue::Text(iso(BASE)),
            ],
        )
        .await
        .expect("seed attempt");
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

fn teacher_post(uri: &str, body: Option<Value>) -> Request<Body> {
    teacher_post_as("teacher", uri, body)
}

fn teacher_post_as(actor: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    request(
        Method::POST,
        uri,
        &[(header::ORIGIN.as_str(), ORIGIN), ("x-test-actor", actor)],
        body,
    )
}

fn raw_teacher_post(uri: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, ORIGIN)
        .header("x-test-actor", "teacher")
        .body(Body::from(body.to_owned()))
        .expect("request")
}

async fn send(router: Router, request: Request<Body>) -> (StatusCode, HeaderMap, Value) {
    let response = router.oneshot(request).await.expect("router response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("response body")
        .to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("JSON response body")
    };
    (status, headers, body)
}

async fn attempt_row(store: &Store, id: &str) -> Option<Row> {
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

async fn total_log_count(store: &Store, attempt_id: &str) -> i64 {
    store
        .query_one(
            "SELECT count(*) AS total FROM logs WHERE attempt_id = ?1",
            &[SqlValue::Text(attempt_id.to_owned())],
        )
        .await
        .expect("count logs")
        .expect("count row")
        .integer("total")
        .expect("integer count")
}

async fn log_reason(store: &Store, attempt_id: &str, kind: &str) -> Option<String> {
    store
        .query_one(
            "SELECT reason FROM logs WHERE attempt_id = ?1 AND kind = ?2 ORDER BY created_at DESC LIMIT 1",
            &[
                SqlValue::Text(attempt_id.to_owned()),
                SqlValue::Text(kind.to_owned()),
            ],
        )
        .await
        .expect("read log")
        .and_then(|row| row.text("reason").map(str::to_owned))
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

const TEACHER_ATTEMPT_KEYS: [&str; 26] = [
    "createdAt",
    "deadline",
    "endedAt",
    "examId",
    "examRoom",
    "exitReason",
    "extendedMs",
    "extensionCount",
    "id",
    "lastExtendedAt",
    "lastExtensionReason",
    "lastViolationAt",
    "lastViolationReason",
    "locked",
    "nisn",
    "remainingSeconds",
    "resumeCount",
    "startedAt",
    "status",
    "strikes",
    "studentName",
    "subject",
    "unlockCode",
    "unlockCount",
    "updatedAt",
    "violations",
];

// ---------------------------------------------------------------------------
// Extend
// ---------------------------------------------------------------------------

#[tokio::test]
async fn extend_adds_time_and_writes_one_atomic_audit_entry() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 1, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 1_000);

    let (status, headers, body) = send(
        fixture.teacher_app(),
        teacher_post(
            &format!("/api/attempts/{ATTEMPT}/extend"),
            Some(json!({ "minutes": 5, "reason": "  Kendala teknis perangkat  " })),
        ),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");

    assert_eq!(body["ok"], true);
    let attempt = body["attempt"].as_object().expect("attempt object");
    assert_eq!(
        sorted_keys(&body["attempt"]),
        TEACHER_ATTEMPT_KEYS.to_vec(),
        "closed teacher response shape"
    );
    assert!(attempt.get("clientId").is_none(), "client id leaked");
    assert!(attempt.get("pin").is_none(), "exam PIN leaked");

    assert_eq!(attempt["id"], ATTEMPT);
    assert_eq!(attempt["examId"], "exam-1");
    assert_eq!(attempt["studentName"], "Siti Aminah");
    assert_eq!(attempt["nisn"], "0012345678");
    assert_eq!(attempt["subject"], "Matematika Sintetis");
    assert_eq!(attempt["status"], "active");
    assert_eq!(attempt["deadline"], BASE + 360_000);
    assert_eq!(attempt["remainingSeconds"], 359);
    assert_eq!(attempt["violations"], 0);
    assert_eq!(attempt["strikes"], 1);
    assert_eq!(attempt["locked"], false);
    assert_eq!(attempt["unlockCount"], 0);
    assert_eq!(attempt["unlockCode"], OLD_CODE);
    assert_eq!(attempt["extensionCount"], 1);
    assert_eq!(attempt["extendedMs"], 300_000);
    assert_eq!(attempt["lastExtensionReason"], "Kendala teknis perangkat");
    assert_eq!(attempt["lastExtendedAt"], iso(BASE + 1_000));
    assert_eq!(attempt["startedAt"], iso(BASE - 60_000));
    assert_eq!(attempt["createdAt"], iso(BASE - 60_000));
    assert_eq!(attempt["updatedAt"], iso(BASE + 1_000));
    assert_eq!(attempt["endedAt"], Value::Null);
    assert_eq!(attempt["exitReason"], Value::Null);
    assert_eq!(attempt["resumeCount"], 0);

    let stored = attempt_row(&fixture.store, ATTEMPT)
        .await
        .expect("attempt row");
    assert_eq!(stored.text("status"), Some("active"));
    assert_eq!(stored.integer("deadline"), Some(BASE + 360_000));
    assert_eq!(stored.integer("extension_count"), Some(1));
    assert_eq!(stored.integer("extended_ms"), Some(300_000));
    assert_eq!(
        stored.text("last_extension_reason"),
        Some("Kendala teknis perangkat")
    );
    assert_eq!(log_count(&fixture.store, ATTEMPT, "extend").await, 1);
    assert_eq!(total_log_count(&fixture.store, ATTEMPT).await, 1);
    assert_eq!(
        log_reason(&fixture.store, ATTEMPT, "extend")
            .await
            .as_deref(),
        Some("Tambah waktu 5 menit: Kendala teknis perangkat")
    );
}

#[tokio::test]
async fn extend_revives_an_expired_attempt_from_now() {
    let fixture = Fixture::new().await;
    fixture
        .seed("expired", BASE - 1_000, 2, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE);

    let (status, _, body) = send(
        fixture.teacher_app(),
        teacher_post(
            &format!("/api/attempts/{ATTEMPT}/extend"),
            Some(json!({ "minutes": 2, "reason": "Perpanjangan darurat" })),
        ),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["attempt"]["status"], "active");
    assert_eq!(body["attempt"]["deadline"], BASE + 120_000);
    assert_eq!(body["attempt"]["endedAt"], Value::Null);
    assert_eq!(body["attempt"]["exitReason"], Value::Null);
    assert_eq!(body["attempt"]["extensionCount"], 1);
    assert_eq!(body["attempt"]["remainingSeconds"], 120);

    let stored = attempt_row(&fixture.store, ATTEMPT)
        .await
        .expect("attempt row");
    assert_eq!(stored.text("status"), Some("active"));
    assert_eq!(stored.integer("resume_after_extension"), Some(1));
    assert_eq!(stored.integer("ended_at"), None);
    assert_eq!(stored.text("exit_reason"), None);
    assert_eq!(log_count(&fixture.store, ATTEMPT, "extend").await, 1);
}

#[tokio::test]
async fn extend_rejects_finished_attempts_without_an_audit_entry() {
    let fixture = Fixture::new().await;
    fixture
        .seed("finished", BASE + 60_000, 0, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 1_000);

    let (status, _, body) = send(
        fixture.teacher_app(),
        teacher_post(
            &format!("/api/attempts/{ATTEMPT}/extend"),
            Some(json!({ "minutes": 5, "reason": "Kendala teknis perangkat" })),
        ),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "finished");
    assert_eq!(body["message"], EXTEND_FINISHED_MESSAGE);
    assert_eq!(total_log_count(&fixture.store, ATTEMPT).await, 0);

    let stored = attempt_row(&fixture.store, ATTEMPT)
        .await
        .expect("attempt row");
    assert_eq!(stored.text("status"), Some("finished"));
    assert_eq!(stored.integer("extension_count"), Some(0));
}

#[tokio::test]
async fn extend_validates_minutes_and_reason_before_mutating() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 0, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 1_000);
    let uri = format!("/api/attempts/{ATTEMPT}/extend");

    let invalid_minutes = [
        json!({ "minutes": 0, "reason": "Kendala teknis perangkat" }),
        json!({ "minutes": 121, "reason": "Kendala teknis perangkat" }),
        json!({ "minutes": 5.5, "reason": "Kendala teknis perangkat" }),
        json!({ "minutes": "abc", "reason": "Kendala teknis perangkat" }),
        json!({ "minutes": -3, "reason": "Kendala teknis perangkat" }),
        json!({ "reason": "Kendala teknis perangkat" }),
    ];
    for body in invalid_minutes {
        let (status, _, response) = send(
            fixture.teacher_app(),
            teacher_post(&uri, Some(body.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
        assert_eq!(response["code"], "invalid-minutes");
        assert_eq!(
            response["message"],
            "Tambahan waktu harus antara 1 dan 120 menit."
        );
    }

    for reason in [json!("x"), json!("    "), json!(null)] {
        let (status, _, response) = send(
            fixture.teacher_app(),
            teacher_post(&uri, Some(json!({ "minutes": 5, "reason": reason }))),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "reason: {reason}");
        assert_eq!(response["code"], "reason-required");
        assert_eq!(
            response["message"],
            "Alasan penambahan waktu wajib diisi minimal 5 karakter."
        );
    }

    let (status, _, response) =
        send(fixture.teacher_app(), raw_teacher_post(&uri, "{not-json")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(response["message"], "Format permintaan tidak valid.");
    assert!(response.get("code").is_none());

    assert_eq!(total_log_count(&fixture.store, ATTEMPT).await, 0);
    let stored = attempt_row(&fixture.store, ATTEMPT)
        .await
        .expect("attempt row");
    assert_eq!(stored.integer("deadline"), Some(BASE + 60_000));
    assert_eq!(stored.integer("extension_count"), Some(0));
}

#[tokio::test]
async fn extend_accepts_numeric_string_minutes_like_javascript() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 0, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 1_000);

    let (status, _, body) = send(
        fixture.teacher_app(),
        teacher_post(
            &format!("/api/attempts/{ATTEMPT}/extend"),
            Some(json!({ "minutes": "5", "reason": "Kendala teknis perangkat" })),
        ),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["attempt"]["extendedMs"], 300_000);
}

// ---------------------------------------------------------------------------
// Force-end
// ---------------------------------------------------------------------------

#[tokio::test]
async fn force_end_finishes_once_and_retries_idempotently() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 0, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 5_000);
    let uri = format!("/api/attempts/{ATTEMPT}/force-end");

    let (status, _, body) = send(fixture.teacher_app(), teacher_post(&uri, None)).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["attempt"]["status"], "finished");
    assert_eq!(body["attempt"]["endedAt"], iso(BASE + 5_000));
    assert_eq!(body["attempt"]["exitReason"], FORCE_END_REASON);
    assert_eq!(body["attempt"]["updatedAt"], iso(BASE + 5_000));

    let stored = attempt_row(&fixture.store, ATTEMPT)
        .await
        .expect("attempt row");
    assert_eq!(stored.text("status"), Some("finished"));
    assert_eq!(stored.text("ended_at"), Some(iso(BASE + 5_000).as_str()));
    assert_eq!(stored.text("exit_reason"), Some(FORCE_END_REASON));
    assert_eq!(log_count(&fixture.store, ATTEMPT, "exit").await, 1);
    assert_eq!(
        log_reason(&fixture.store, ATTEMPT, "exit").await.as_deref(),
        Some(FORCE_END_REASON)
    );

    fixture.clock.set(BASE + 6_000);
    let (status, _, body) = send(fixture.teacher_app(), teacher_post(&uri, None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["attempt"]["status"], "finished");
    // A retry returns the existing row and must not append another audit row.
    assert_eq!(body["attempt"]["endedAt"], iso(BASE + 5_000));
    assert_eq!(log_count(&fixture.store, ATTEMPT, "exit").await, 1);
    assert_eq!(total_log_count(&fixture.store, ATTEMPT).await, 1);
}

// ---------------------------------------------------------------------------
// Teacher unlock / unlock-code
// ---------------------------------------------------------------------------

#[tokio::test]
async fn teacher_unlock_clears_strikes_and_rotates_the_code() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 3, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 1_000);
    let uri = format!("/api/attempts/{ATTEMPT}/teacher-unlock");

    let (status, _, body) = send(fixture.teacher_app(), teacher_post(&uri, None)).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["attempt"]["status"], "active");
    assert_eq!(body["attempt"]["strikes"], 0);
    assert_eq!(body["attempt"]["violations"], 0);
    assert_eq!(body["attempt"]["locked"], false);
    assert_eq!(body["attempt"]["unlockCount"], 1);
    let first_code = body["attempt"]["unlockCode"]
        .as_str()
        .expect("rotated code");
    assert_ne!(first_code, OLD_CODE);
    assert_eq!(first_code.len(), 6);
    assert!(first_code.bytes().all(|byte| byte.is_ascii_digit()));

    let stored = attempt_row(&fixture.store, ATTEMPT)
        .await
        .expect("attempt row");
    assert_eq!(stored.integer("strikes"), Some(0));
    assert_eq!(stored.integer("unlock_count"), Some(1));
    assert_eq!(stored.text("unlock_code"), Some(first_code));
    assert_eq!(
        stored.text("last_unlock_at"),
        Some(iso(BASE + 1_000).as_str())
    );
    assert_eq!(log_count(&fixture.store, ATTEMPT, "unlock").await, 1);
    assert_eq!(
        log_reason(&fixture.store, ATTEMPT, "unlock")
            .await
            .as_deref(),
        Some("Kunci layar dibuka oleh guru")
    );

    fixture.clock.set(BASE + 2_000);
    let (status, _, body) = send(fixture.teacher_app(), teacher_post(&uri, None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["attempt"]["unlockCount"], 2);
    let second_code = body["attempt"]["unlockCode"]
        .as_str()
        .expect("rotated code");
    assert_ne!(second_code, first_code);
    assert_eq!(log_count(&fixture.store, ATTEMPT, "unlock").await, 2);
}

#[tokio::test]
async fn unlock_code_rotates_without_clearing_strikes() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 3, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 1_000);
    let uri = format!("/api/attempts/{ATTEMPT}/unlock-code");

    let (status, _, body) = send(fixture.teacher_app(), teacher_post(&uri, None)).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["attempt"]["status"], "active");
    assert_eq!(body["attempt"]["strikes"], 3);
    assert_eq!(body["attempt"]["locked"], true);
    assert_eq!(body["attempt"]["unlockCount"], 0);
    let rotated = body["attempt"]["unlockCode"]
        .as_str()
        .expect("rotated code");
    assert_ne!(rotated, OLD_CODE);

    let stored = attempt_row(&fixture.store, ATTEMPT)
        .await
        .expect("attempt row");
    assert_eq!(stored.text("unlock_code"), Some(rotated));
    let expected_updated_at = iso(BASE + 1_000);
    assert_eq!(
        stored.text("unlock_code_updated_at"),
        Some(expected_updated_at.as_str())
    );
    assert_eq!(stored.integer("last_unlock_at"), None);
    assert_eq!(log_count(&fixture.store, ATTEMPT, "unlock-code").await, 1);
    assert_eq!(
        log_reason(&fixture.store, ATTEMPT, "unlock-code")
            .await
            .as_deref(),
        Some("Kode kunci layar diperbarui oleh guru")
    );
}

#[tokio::test]
async fn teacher_unlock_endpoints_reject_expired_attempts() {
    let fixture = Fixture::new().await;
    fixture
        .seed("expired", BASE - 1_000, 3, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE);

    for endpoint in ["teacher-unlock", "unlock-code"] {
        let (status, _, body) = send(
            fixture.teacher_app(),
            teacher_post(&format!("/api/attempts/{ATTEMPT}/{endpoint}"), None),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "endpoint: {endpoint}");
        assert_eq!(body["code"], "expired");
        assert_eq!(body["message"], "Sesi ujian sudah berakhir.");
    }

    assert_eq!(total_log_count(&fixture.store, ATTEMPT).await, 0);
    let stored = attempt_row(&fixture.store, ATTEMPT)
        .await
        .expect("attempt row");
    assert_eq!(stored.text("unlock_code"), Some(OLD_CODE));
    assert_eq!(stored.integer("unlock_count"), Some(0));
}

// ---------------------------------------------------------------------------
// Missing attempts
// ---------------------------------------------------------------------------

#[tokio::test]
async fn every_teacher_endpoint_reports_a_missing_attempt() {
    let fixture = Fixture::new().await;
    fixture.clock.set(BASE);

    for endpoint in ["extend", "force-end", "teacher-unlock", "unlock-code"] {
        let body = (endpoint == "extend")
            .then(|| json!({ "minutes": 5, "reason": "Kendala teknis perangkat" }));
        let (status, _, response) = send(
            fixture.teacher_app(),
            teacher_post(&format!("/api/attempts/attempt-missing/{endpoint}"), body),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "endpoint: {endpoint}");
        assert_eq!(response["code"], "not-found");
        assert_eq!(response["message"], "Sesi ujian tidak ditemukan.");
    }

    assert!(attempt_row(&fixture.store, "attempt-missing")
        .await
        .is_none());
}

// ---------------------------------------------------------------------------
// Authorization and CSRF
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mutations_fail_closed_without_a_teacher_session() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 0, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 1_000);
    let uri = format!("/api/attempts/{ATTEMPT}/extend");
    let body = Some(json!({ "minutes": 5, "reason": "Kendala teknis perangkat" }));

    let (status, _, response) = send(
        fixture.app(DenyAllTeacherAuth),
        teacher_post(&uri, body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(response["message"], "Akses guru diperlukan.");
    assert!(response.get("code").is_none());

    let (status, _, response) = send(
        fixture.teacher_app(),
        teacher_post_as("public", &uri, body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(response["message"], "Akses guru diperlukan.");

    // An unavailable session authority is a sanitized 500, never an allow.
    let (status, _, response) = send(
        fixture.teacher_app(),
        teacher_post_as("backend-error", &uri, body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response["message"], "Terjadi kesalahan pada server.");
    assert!(response.get("code").is_none());

    assert_eq!(total_log_count(&fixture.store, ATTEMPT).await, 0);
    let stored = attempt_row(&fixture.store, ATTEMPT)
        .await
        .expect("attempt row");
    assert_eq!(stored.integer("deadline"), Some(BASE + 60_000));

    // Superadmin satisfies the teacher guard.
    let (status, _, response) = send(
        fixture.teacher_app(),
        teacher_post_as("superadmin", &uri, body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {response}");
    assert_eq!(response["ok"], true);
}

#[tokio::test]
async fn csrf_guard_rejects_missing_cross_origin_and_cross_site_posts() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 0, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 1_000);
    let uri = format!("/api/attempts/{ATTEMPT}/extend");
    let body = Some(json!({ "minutes": 5, "reason": "Kendala teknis perangkat" }));

    // Each request is denied before the database is touched.
    let unauthorized_requests = [
        request(
            Method::POST,
            &uri,
            &[("x-test-actor", "teacher")],
            body.clone(),
        ),
        request(
            Method::POST,
            &uri,
            &[
                (header::ORIGIN.as_str(), "https://evil.example.invalid"),
                ("x-test-actor", "teacher"),
            ],
            body.clone(),
        ),
        request(
            Method::POST,
            &uri,
            &[
                (header::ORIGIN.as_str(), ORIGIN),
                ("sec-fetch-site", "cross-site"),
                ("x-test-actor", "teacher"),
            ],
            body.clone(),
        ),
    ];

    for request in unauthorized_requests {
        let (status, _, response) = send(fixture.teacher_app(), request).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(response["code"], "csrf-rejected");
        assert_eq!(response["message"], "Permintaan lintas asal ditolak.");
    }

    // A same-origin Referer without Origin is accepted.
    let (status, _, response) = send(
        fixture.teacher_app(),
        request(
            Method::POST,
            &uri,
            &[
                (
                    header::REFERER.as_str(),
                    &format!("{ORIGIN}/teacher/monitoring"),
                ),
                ("x-test-actor", "teacher"),
            ],
            body,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {response}");
    assert_eq!(response["attempt"]["extensionCount"], 1);
    assert_eq!(log_count(&fixture.store, ATTEMPT, "extend").await, 1);
}

// ---------------------------------------------------------------------------
// Signed session adapter
// ---------------------------------------------------------------------------

const SESSION_SECRET: &str = "teacher-attempt-test-secret-0123456789abcdef";

fn signer() -> SessionSigner {
    SessionSigner::new(SecretString::new(SESSION_SECRET)).expect("session signer")
}

fn signed_app(
    fixture: &Fixture,
    directory: MemoryDirectory,
    token_account: &AccountRecord,
) -> (Router, String) {
    let signer = signer();
    let token = signer
        .sign(token_account, BASE)
        .expect("signed session token");
    let clock = fixture.clock.clone();
    let app = fixture.app(SignedSessionTeacherAuth::new(
        signer,
        Arc::new(directory),
        move || clock.now_ms(),
    ));
    (app, token)
}

fn session_request(uri: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let cookie = token.map(|token| format!("__session={token}"));
    let mut headers = vec![(header::ORIGIN.as_str(), ORIGIN)];
    if let Some(cookie) = cookie.as_deref() {
        headers.push((header::COOKIE.as_str(), cookie));
    }
    request(Method::POST, uri, &headers, body)
}

#[tokio::test]
async fn signed_session_accepts_a_live_account_and_rejects_revocation_or_forgery() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 0, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 1_000);
    let uri = format!("/api/attempts/{ATTEMPT}/extend");
    let body = Some(json!({ "minutes": 5, "reason": "Kendala teknis perangkat" }));

    let live = account(true, 0);
    let (app, token) = signed_app(&fixture, MemoryDirectory::with([live.clone()]), &live);
    let (status, _, response) = send(app, session_request(&uri, Some(&token), body.clone())).await;
    assert_eq!(status, StatusCode::OK, "body: {response}");
    assert_eq!(response["attempt"]["extensionCount"], 1);

    // Missing cookie.
    let (app, _) = signed_app(&fixture, MemoryDirectory::with([live.clone()]), &live);
    let (status, _, response) = send(app, session_request(&uri, None, body.clone())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(response["message"], "Akses guru diperlukan.");

    // Forged signature.
    let (app, token) = signed_app(&fixture, MemoryDirectory::with([live.clone()]), &live);
    let forged = format!("{}x", token);
    let (status, _, response) = send(app, session_request(&uri, Some(&forged), body.clone())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(response["message"], "Akses guru diperlukan.");

    // Disabled account: the signed token is valid, but the account is not.
    let (app, token) = signed_app(&fixture, MemoryDirectory::with([account(false, 0)]), &live);
    let (status, _, response) = send(app, session_request(&uri, Some(&token), body.clone())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(response["message"], "Akses guru diperlukan.");

    // Session version bump revokes the token.
    let (app, token) = signed_app(&fixture, MemoryDirectory::with([account(true, 2)]), &live);
    let (status, _, response) = send(app, session_request(&uri, Some(&token), body.clone())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(response["message"], "Akses guru diperlukan.");

    // Expired token.
    let fixture_now = fixture.clock.clone();
    fixture_now.set(BASE + 12 * 60 * 60 * 1_000 + 1_000);
    let (app, token) = signed_app(&fixture, MemoryDirectory::with([live.clone()]), &live);
    let (status, _, response) = send(app, session_request(&uri, Some(&token), body.clone())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(response["message"], "Akses guru diperlukan.");

    // A token that resolves to no account is unauthenticated.
    fixture.clock.set(BASE + 1_000);
    let (app, token) = signed_app(&fixture, MemoryDirectory::default(), &live);
    let (status, _, response) = send(app, session_request(&uri, Some(&token), body)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(response["message"], "Akses guru diperlukan.");

    // Directory outage fails closed with a sanitized 500.
    let failing_clock = fixture.clock.clone();
    let failing_app = fixture.app(SignedSessionTeacherAuth::new(
        signer(),
        Arc::new(FailingDirectory),
        move || failing_clock.now_ms(),
    ));
    let token = signer().sign(&live, BASE).expect("token");
    let (status, _, response) = send(
        failing_app,
        session_request(
            &uri,
            Some(&token),
            Some(json!({ "minutes": 5, "reason": "Kendala teknis perangkat" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response["message"], "Terjadi kesalahan pada server.");
    assert!(response.get("code").is_none());
}

// ---------------------------------------------------------------------------
// Concurrency
// ---------------------------------------------------------------------------

#[tokio::test]
async fn concurrent_extensions_apply_both_grants_and_audit_rows() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 0, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 1_000);

    let first_store = fixture.independent_store().await;
    let second_store = fixture.independent_store().await;
    let first_app = fixture.app_with_store(first_store, HeaderAuth);
    let second_app = fixture.app_with_store(second_store, HeaderAuth);
    let uri = format!("/api/attempts/{ATTEMPT}/extend");

    let (first, second) = tokio::join!(
        send(
            first_app,
            teacher_post(
                &uri,
                Some(json!({ "minutes": 5, "reason": "Kendala teknis perangkat" })),
            ),
        ),
        send(
            second_app,
            teacher_post(
                &uri,
                Some(json!({ "minutes": 5, "reason": "Kendala teknis perangkat" })),
            ),
        ),
    );

    assert_eq!(first.0, StatusCode::OK, "first body: {}", first.2);
    assert_eq!(second.0, StatusCode::OK, "second body: {}", second.2);

    let stored = attempt_row(&fixture.store, ATTEMPT)
        .await
        .expect("attempt row");
    assert_eq!(stored.integer("extension_count"), Some(2));
    assert_eq!(stored.integer("extended_ms"), Some(600_000));
    assert_eq!(stored.integer("deadline"), Some(BASE + 660_000));
    assert_eq!(log_count(&fixture.store, ATTEMPT, "extend").await, 2);
    assert_eq!(total_log_count(&fixture.store, ATTEMPT).await, 2);
}

#[tokio::test]
async fn concurrent_teacher_unlocks_do_not_lose_counters_or_audit_rows() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 3, Some(OLD_CODE))
        .await;
    fixture.clock.set(BASE + 1_000);

    let first_store = fixture.independent_store().await;
    let second_store = fixture.independent_store().await;
    let first_app = fixture.app_with_store(first_store, HeaderAuth);
    let second_app = fixture.app_with_store(second_store, HeaderAuth);
    let uri = format!("/api/attempts/{ATTEMPT}/teacher-unlock");

    let (first, second) = tokio::join!(
        send(first_app, teacher_post(&uri, None)),
        send(second_app, teacher_post(&uri, None)),
    );

    assert_eq!(first.0, StatusCode::OK, "first body: {}", first.2);
    assert_eq!(second.0, StatusCode::OK, "second body: {}", second.2);

    let stored = attempt_row(&fixture.store, ATTEMPT)
        .await
        .expect("attempt row");
    assert_eq!(stored.integer("strikes"), Some(0));
    assert_eq!(stored.integer("unlock_count"), Some(2));
    let final_code = stored.text("unlock_code").expect("unlock code");
    assert_ne!(final_code, OLD_CODE);
    assert_eq!(final_code.len(), 6);
    assert_eq!(log_count(&fixture.store, ATTEMPT, "unlock").await, 2);
    assert_eq!(total_log_count(&fixture.store, ATTEMPT).await, 2);
}

#[tokio::test]
async fn room_assigned_teacher_cannot_manage_attempts_in_other_rooms() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 3, Some(OLD_CODE))
        .await;
    fixture
        .store
        .execute(
            "UPDATE attempts SET exam_room = '1' WHERE id = ?1",
            &[SqlValue::Text(ATTEMPT.to_owned())],
        )
        .await
        .expect("assign attempt to room 1");
    fixture.clock.set(BASE + 1_000);

    // Teacher assigned to room 2 is blocked with 403 on every mutation.
    let mut room2_teacher = account(true, 0);
    room2_teacher.assigned_room = "2".to_owned();
    let (app, token) = signed_app(
        &fixture,
        MemoryDirectory::with([room2_teacher.clone()]),
        &room2_teacher,
    );
    let (status, _, body) = send(
        app,
        session_request(
            &format!("/api/attempts/{ATTEMPT}/extend"),
            Some(&token),
            Some(json!({ "minutes": 5, "reason": "Kendala teknis" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "room-forbidden");

    let (app, token) = signed_app(
        &fixture,
        MemoryDirectory::with([room2_teacher.clone()]),
        &room2_teacher,
    );
    let (status, _, body) = send(
        app,
        session_request(
            &format!("/api/attempts/{ATTEMPT}/force-end"),
            Some(&token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "room-forbidden");

    let (app, token) = signed_app(
        &fixture,
        MemoryDirectory::with([room2_teacher.clone()]),
        &room2_teacher,
    );
    let (status, _, body) = send(
        app,
        session_request(
            &format!("/api/attempts/{ATTEMPT}/teacher-unlock"),
            Some(&token),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "room-forbidden");

    // Teacher assigned to room 1 succeeds on the same attempt.
    let mut room1_teacher = account(true, 0);
    room1_teacher.assigned_room = "1".to_owned();
    let (app, token) = signed_app(
        &fixture,
        MemoryDirectory::with([room1_teacher.clone()]),
        &room1_teacher,
    );
    let (status, _, body) = send(
        app,
        session_request(
            &format!("/api/attempts/{ATTEMPT}/teacher-unlock"),
            Some(&token),
            None,
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "room 1 teacher must succeed: {body}"
    );
    assert_eq!(body["attempt"]["examRoom"], "1");
}

#[tokio::test]
async fn room_scope_compares_legacy_unormalized_room_values() {
    let fixture = Fixture::new().await;
    fixture
        .seed("active", BASE + 60_000, 3, Some(OLD_CODE))
        .await;
    // A row written before room normalization could still contain a leading
    // zero. Room 7 must still own it.
    fixture
        .store
        .execute(
            "UPDATE attempts SET exam_room = '07' WHERE id = ?1",
            &[SqlValue::Text(ATTEMPT.to_owned())],
        )
        .await
        .expect("assign attempt to room 07");
    fixture.clock.set(BASE + 1_000);

    let mut room7_teacher = account(true, 0);
    room7_teacher.assigned_room = "7".to_owned();
    let (app, token) = signed_app(
        &fixture,
        MemoryDirectory::with([room7_teacher.clone()]),
        &room7_teacher,
    );
    let (status, _, body) = send(
        app,
        session_request(
            &format!("/api/attempts/{ATTEMPT}/teacher-unlock"),
            Some(&token),
            None,
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "room 7 teacher must own an attempt stored as '07': {body}"
    );
}
