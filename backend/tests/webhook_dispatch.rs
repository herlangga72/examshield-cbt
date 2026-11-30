//! Focused handler-to-webhook dispatch tests.
//!
//! These tests drive the real Axum student and teacher routers with an injected
//! recorder. They verify that committed audit events are enqueued exactly once
//! on successful mutations and on domain errors that persist an event, that
//! idempotent/ordinary failures do not enqueue duplicates, and that delivery
//! failure remains off the response path.
//!
//! Only isolated local libSQL files and loopback/in-memory transports are used.
//! Nothing reads `.env`, Turso, Google, or a deployed service.

#![cfg(feature = "test-local")]
#![allow(dead_code)]

use std::{
    future::Future,
    net::SocketAddr,
    pin::Pin,
    sync::{
        atomic::{AtomicI64, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use examshield_backend::{
    attempts::{
        lifecycle::{AttemptEvent, StartRequest},
        model::ExamSnapshot,
        repository::AttemptRepository,
        student_handlers::{student_routes, FixedClock, RandomSource, StudentState},
        teacher_handlers::{
            AuthBackendError, Clock as TeacherClockTrait, TeacherApi, TeacherAuth, UnlockCodeSource,
        },
    },
    auth::{csrf::CsrfPolicy, Role, SessionUser},
    storage::{run_embedded_migrations, SqlValue, Store},
    webhook::{
        DeliveryOutcome, EventWebhookDispatcher, WebhookDispatcher, WebhookError, WebhookSettings,
        WebhookTarget, WebhookTransport,
    },
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::Notify;
use tower::ServiceExt;

const BASE: i64 = 1_760_000_000_000;
const EXAM: &str = "exam-webhook-1";
const PIN: &str = "2468";
const EXIT_PIN: &str = "Guru123";
const CLIENT: &str = "device-alpha-0001";
const OTHER_CLIENT: &str = "device-beta-0002";
const NISN: &str = "0012345678";
const ORIGIN: &str = "https://exam.example.invalid";
const ATTEMPT: &str = "attempt-teacher-webhook-1";
const VALID_URL: &str = "https://script.google.com/macros/s/AKfycb-dispatch/exec";

// ---------------------------------------------------------------------------
// Recorder and fake transports
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<AttemptEvent>>,
}

impl Recorder {
    fn len(&self) -> usize {
        self.events.lock().expect("recorder lock").len()
    }

    fn kinds(&self) -> Vec<&'static str> {
        self.events
            .lock()
            .expect("recorder lock")
            .iter()
            .map(|event| event.kind.as_str())
            .collect()
    }

    fn reasons(&self) -> Vec<String> {
        self.events
            .lock()
            .expect("recorder lock")
            .iter()
            .map(|event| event.reason.clone())
            .collect()
    }

    fn clear(&self) {
        self.events.lock().expect("recorder lock").clear();
    }
}

impl EventWebhookDispatcher for Recorder {
    fn spawn_event(self: Arc<Self>, event: AttemptEvent) -> bool {
        self.events.lock().expect("recorder lock").push(event);
        true
    }
}

struct StaticSettings(Result<String, WebhookError>);

impl WebhookSettings for StaticSettings {
    fn webhook_url<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<String, WebhookError>> + Send + 'a>> {
        let value = self.0.clone();
        Box::pin(async move { value })
    }
}

/// Never completes before the request does: proves dispatch is spawned, not
/// awaited. It eventually reports failure, which must not change the response.
struct SlowFailTransport {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

impl WebhookTransport for SlowFailTransport {
    fn deliver<'a>(
        &'a self,
        _target: &'a WebhookTarget,
        _body: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = DeliveryOutcome> + Send + 'a>> {
        Box::pin(async move {
            self.started.notify_one();
            self.release.notified().await;
            DeliveryOutcome::Failed
        })
    }
}

// ---------------------------------------------------------------------------
// Student harness
// ---------------------------------------------------------------------------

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
        format!("{:06}", 100_000 + self.next.fetch_add(1, Ordering::SeqCst))
    }
}

struct StudentHarness {
    _dir: TempDir,
    store: Store,
    app: Router,
    recorder: Arc<Recorder>,
}

async fn migrated_store(dir: &TempDir) -> Store {
    let store = Store::open_local(dir.path().join("webhook-dispatch.db"))
        .await
        .expect("open isolated local database");
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");
    store
}

async fn seed_exam(store: &Store) {
    store
        .execute(
            "INSERT INTO exams \
             (id, subject, date, start_time, end_time, duration, pin, url, uses_global_url) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            &[
                SqlValue::Text(EXAM.to_owned()),
                SqlValue::Text("Matematika Sintetis".to_owned()),
                SqlValue::Text("2026-11-16".to_owned()),
                SqlValue::Text("08:00".to_owned()),
                SqlValue::Text("10:00".to_owned()),
                SqlValue::Integer(1),
                SqlValue::Text(PIN.to_owned()),
                SqlValue::Text("https://forms.example.invalid/synthetic-form".to_owned()),
                SqlValue::Integer(0),
            ],
        )
        .await
        .expect("seed exam");
}

async fn student_harness() -> StudentHarness {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&dir).await;
    seed_exam(&store).await;
    let recorder = Arc::new(Recorder::default());
    let state = StudentState::new(store.clone())
        .with_clock(Arc::new(FixedClock::new(BASE)))
        .with_random(Arc::new(TestRandom::new()))
        .with_exit_pin(EXIT_PIN)
        .with_webhook_dispatcher(Arc::clone(&recorder));
    StudentHarness {
        _dir: dir,
        store,
        app: student_routes(state),
        recorder,
    }
}

async fn student_harness_with_dispatcher(
    dispatcher: Arc<WebhookDispatcher<StaticSettings, SlowFailTransport>>,
) -> StudentHarness {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&dir).await;
    seed_exam(&store).await;
    let state = StudentState::new(store.clone())
        .with_clock(Arc::new(FixedClock::new(BASE)))
        .with_random(Arc::new(TestRandom::new()))
        .with_exit_pin(EXIT_PIN)
        .with_webhook_dispatcher(dispatcher);
    StudentHarness {
        _dir: dir,
        store,
        app: student_routes(state),
        recorder: Arc::new(Recorder::default()),
    }
}

fn start_body(client_id: &str) -> Value {
    json!({
        "pin": PIN,
        "studentName": "Siti Aminah",
        "nisn": NISN,
        "clientId": client_id,
    })
}

async fn post(
    app: &Router,
    uri: &str,
    body: Value,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_000))));
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder
        .body(Body::from(body.to_string()))
        .expect("build request");
    let response = app.clone().oneshot(request).await.expect("send request");
    let status = response.status();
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
    (status, value)
}

async fn start_attempt(harness: &StudentHarness) -> String {
    let (status, body) = post(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        start_body(CLIENT),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "start body: {body}");
    body["attempt"]["id"]
        .as_str()
        .expect("attempt id")
        .to_owned()
}

// ---------------------------------------------------------------------------
// Student dispatch behavior
// ---------------------------------------------------------------------------

#[tokio::test]
async fn student_success_dispatches_each_committed_event_once() {
    let harness = student_harness().await;
    let attempt_id = start_attempt(&harness).await;
    harness.recorder.clear();

    let violation = json!({"clientId": CLIENT, "reason": "Membuka tab lain"});
    let (status, body) = post(
        &harness.app,
        &format!("/api/attempts/{attempt_id}/violations"),
        violation.clone(),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(harness.recorder.len(), 1);
    assert_eq!(harness.recorder.kinds(), vec!["violation"]);

    // Duplicate inside the dedupe window commits no row and enqueues nothing.
    let (status, body) = post(
        &harness.app,
        &format!("/api/attempts/{attempt_id}/violations"),
        violation,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(harness.recorder.len(), 1, "dedupe must not dispatch twice");

    let (status, body) = post(
        &harness.app,
        &format!("/api/attempts/{attempt_id}/exit"),
        json!({"clientId": CLIENT, "pin": EXIT_PIN}),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(harness.recorder.kinds(), vec!["violation", "exit"]);

    // A repeated exit is idempotent and commits no second audit row.
    let (status, body) = post(
        &harness.app,
        &format!("/api/attempts/{attempt_id}/exit"),
        json!({"clientId": CLIENT, "pin": EXIT_PIN}),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(harness.recorder.kinds(), vec!["violation", "exit"]);
}

#[tokio::test]
async fn student_persisted_domain_error_dispatches_its_committed_event_once() {
    let harness = student_harness().await;
    let _attempt_id = start_attempt(&harness).await;
    harness.recorder.clear();

    // A second start from another device commits a violation and returns 409.
    let (status, body) = post(
        &harness.app,
        &format!("/api/exams/{EXAM}/unlock"),
        start_body(OTHER_CLIENT),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "body: {body}");
    assert_eq!(body["code"], "other-device");
    assert_eq!(harness.recorder.len(), 1);
    assert_eq!(harness.recorder.kinds(), vec!["violation"]);
    assert!(
        harness.recorder.reasons()[0].contains("perangkat lain"),
        "reasons: {:?}",
        harness.recorder.reasons()
    );
}

#[tokio::test]
async fn student_delivery_failure_is_nonblocking_and_does_not_change_response() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let transport = SlowFailTransport {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
    };
    let dispatcher = Arc::new(WebhookDispatcher::new(
        StaticSettings(Ok(VALID_URL.to_owned())),
        transport,
    ));
    let harness = student_harness_with_dispatcher(Arc::clone(&dispatcher)).await;
    let attempt_id = start_attempt(&harness).await;

    let began = Instant::now();
    let (status, body) = post(
        &harness.app,
        &format!("/api/attempts/{attempt_id}/violations"),
        json!({"clientId": CLIENT, "reason": "Membuka tab lain"}),
        &[],
    )
    .await;
    let elapsed = began.elapsed();

    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(
        elapsed < Duration::from_millis(500),
        "handler awaited delivery for {elapsed:?}"
    );

    // The spawned task did run; it is merely not part of the response path.
    tokio::time::timeout(Duration::from_secs(1), started.notified())
        .await
        .expect("webhook task should start promptly");
    release.notify_one();
}

// ---------------------------------------------------------------------------
// Teacher harness and dispatch behavior
// ---------------------------------------------------------------------------

struct TeacherClock {
    now: AtomicI64,
}

impl TeacherClock {
    fn new(now: i64) -> Self {
        Self {
            now: AtomicI64::new(now),
        }
    }
}

impl TeacherClockTrait for TeacherClock {
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
}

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

/// Test-only header auth. Production never trusts a caller-supplied role.
struct HeaderAuth;

impl TeacherAuth for HeaderAuth {
    fn resolve_actor(&self, headers: &HeaderMap) -> Result<Option<SessionUser>, AuthBackendError> {
        let present = headers
            .get("x-test-actor")
            .and_then(|value| value.to_str().ok())
            == Some("teacher");
        Ok(present.then(|| SessionUser {
            id: "teacher-1".to_owned(),
            username: "guru".to_owned(),
            role: Role::Teacher,
            assigned_room: String::new(),
        }))
    }
}

struct TeacherHarness {
    _dir: TempDir,
    app: Router,
    recorder: Arc<Recorder>,
}

async fn teacher_harness() -> TeacherHarness {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&dir).await;
    let snapshot = ExamSnapshot {
        id: EXAM.to_owned(),
        subject: "Matematika Sintetis".to_owned(),
        duration_minutes: 60,
    };
    AttemptRepository::new(store.clone())
        .start(StartRequest {
            exam: &snapshot,
            student_name: "Siti Aminah",
            nisn: NISN,
            exam_room: "1",
            client_id: CLIENT,
            now: BASE,
            new_id: ATTEMPT,
            unlock_code: "123456",
        })
        .await
        .expect("seed active attempt");

    let recorder = Arc::new(Recorder::default());
    let csrf = CsrfPolicy::new([ORIGIN]).expect("origin policy");
    let api = TeacherApi::new(store, HeaderAuth, csrf)
        .with_clock(Arc::new(TeacherClock::new(BASE)))
        .with_unlock_codes(Arc::new(SequenceCodes::new()))
        .with_webhook_dispatcher(Arc::clone(&recorder));
    TeacherHarness {
        _dir: dir,
        app: api.router(),
        recorder,
    }
}

fn teacher_headers() -> [(&'static str, &'static str); 2] {
    [("origin", ORIGIN), ("x-test-actor", "teacher")]
}

#[tokio::test]
async fn teacher_success_dispatches_once_and_idempotent_retry_does_not_duplicate() {
    let harness = teacher_harness().await;

    let (status, body) = post(
        &harness.app,
        &format!("/api/attempts/{ATTEMPT}/extend"),
        json!({"minutes": 5, "reason": "Perpanjangan uji"}),
        &teacher_headers(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(harness.recorder.kinds(), vec!["extend"]);

    let (status, body) = post(
        &harness.app,
        &format!("/api/attempts/{ATTEMPT}/force-end"),
        json!({}),
        &teacher_headers(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(harness.recorder.kinds(), vec!["extend", "exit"]);

    // Repeating an already-finished force-end returns the row with no events.
    let (status, body) = post(
        &harness.app,
        &format!("/api/attempts/{ATTEMPT}/force-end"),
        json!({}),
        &teacher_headers(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(
        harness.recorder.len(),
        2,
        "idempotent retry must not dispatch"
    );

    // Ordinary validation errors commit nothing and dispatch nothing.
    let (status, body) = post(
        &harness.app,
        &format!("/api/attempts/{ATTEMPT}/extend"),
        json!({"minutes": 5, "reason": "Perpanjangan uji"}),
        &teacher_headers(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "body: {body}");
    assert_eq!(harness.recorder.len(), 2);
}
