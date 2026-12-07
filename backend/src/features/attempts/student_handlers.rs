//! Standalone Axum student attempt endpoints (Tasks D2/D3).
//!
//! This module owns the device-bound student surface only:
//!
//! | Method | Path | Behavior |
//! |---|---|---|
//! | POST | `/api/exams/{id}/unlock` | PIN check, start or same-device resume |
//! | POST | `/api/attempts/{id}/heartbeat` | status poll and deadline expiry |
//! | POST | `/api/attempts/{id}/resume` | page reload / reconnect |
//! | POST | `/api/attempts/{id}/exit` | supervisor-PIN end |
//! | POST | `/api/attempts/{id}/violations` | proctoring counter |
//! | POST | `/api/attempts/{id}/unlock` | student unlock code |
//!
//! # Wiring
//!
//! The shared router, `lib.rs` and `attempts/mod.rs` are owned by the
//! coordinator. To wire this module:
//!
//! 1. add `pub mod student_handlers;` to `backend/src/attempts/mod.rs`;
//! 2. build a [`StudentState`] from the process `Store`, the validated
//!    `EXIT_PIN` value and an optional `GOOGLE_FORM_URL` fallback;
//! 3. nest or merge [`student_routes`] into the `/api` router.
//!
//! ```ignore
//! let state = StudentState::new(store.clone())
//!     .with_exit_pin(exit_pin);
//! let api = Router::new().merge(student_routes(state));
//! ```
//!
//! # Security and dependency injection
//!
//! * The clock ([`Clock`]) is injected so tests advance deadlines without
//!   sleeping. Production uses [`SystemClock`].
//! * Attempt identifiers and unlock codes come from [`RandomSource`], which
//!   defaults to [`SecureRandom`] (`OsRng`). Tests supply deterministic values.
//! * The supervisor exit PIN is injected through [`StudentState::with_exit_pin`]
//!   and compared with an accumulating byte diff. This module never reads
//!   `.env` or the process environment.
//! * Every persistence call goes through the transactional
//!   [`AttemptRepository`]; device ownership, deadline expiry, dedupe and audit
//!   atomicity stay in one place.
//! * Responses use the closed [`PublicExam`] and [`ClientAttempt`] /
//!   [`ClientStatus`] projections, so a PIN, stored per-exam URL, `clientId` or
//!   unlock code cannot be serialized accidentally. The resolved form URL is
//!   returned as the top-level `url` field, matching the legacy contract.
//!
//! # Rate limiting
//!
//! Every student endpoint applies the legacy per-instance fixed-window limits
//! from inventory section 9 before parsing the body or touching storage:
//!
//! * exam unlock: 8 requests per 5 minutes per address and exam;
//! * heartbeat: 120 per minute per address and attempt;
//! * resume: 60 per minute per address and attempt;
//! * exit: 6 per 5 minutes per address and attempt;
//! * violations: 60 per minute per address and attempt;
//! * attempt unlock: 6 per 5 minutes per address and attempt.
//!
//! A successful exam PIN check or supervisor PIN check clears its bucket, and a
//! successful student unlock clears its bucket. A denied request returns the
//! legacy `429` body and `Retry-After` seconds. Buckets live in memory in this
//! process, so they are **not** a shared multi-instance control. Deployments
//! with more than one service instance still need a shared rate limiter (or an
//! independently reviewed protective alternative) before promotion.
//!
//! Requests without a socket peer address, or with an empty one, share the
//! `unknown` bucket, which fails safe by throttling all such callers together.

use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use axum::{
    extract::{
        rejection::{ExtensionRejection, JsonRejection},
        ConnectInfo, Path, State,
    },
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use rand_core::{OsRng, RngCore};
use serde::Serialize;
use serde_json::{json, Value};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::attempts::lifecycle::{AttemptError, AttemptEvent, StartRequest};
use crate::attempts::model::{
    normalize_exam_room, rotate_unlock_code, trim_truncate, ClientAttempt, ClientStatus,
    ExamSnapshot,
};
use crate::attempts::repository::{AttemptRepository, AttemptRepositoryError};
use crate::auth::rate_limit::{rate_key, RateLimitDecision, RateLimiter};
use crate::exams::repository::{resolve_form_url, ExamRepository, PublicExam};
use crate::{
    storage::Store,
    webhook::{dispatch_events, EventWebhookDispatcher},
};

/// Legacy fallback used when no exit PIN is configured.
pub const DEFAULT_EXIT_PIN: &str = "Guru123";
/// Maximum accepted device identifier length.
pub const MAX_CLIENT_ID_LENGTH: usize = 80;
/// Minimum device identifier length.
pub const MIN_CLIENT_ID_LENGTH: usize = 8;
/// Maximum accepted student name length.
pub const MAX_STUDENT_NAME_LENGTH: usize = 120;
/// Maximum accepted NISN length.
pub const MAX_NISN_LENGTH: usize = 40;
/// Maximum accepted exam room digits.
pub const MAX_EXAM_ROOM_LENGTH: usize = 10;
/// Default exit reason when the request omits one.
pub const DEFAULT_EXIT_REASON: &str = "Ujian diakhiri dengan PIN guru";

/// Exam PIN attempts per client address and exam in [`EXAM_UNLOCK_WINDOW`].
pub const EXAM_UNLOCK_LIMIT: u32 = 8;
/// Exam PIN rate-limit window.
pub const EXAM_UNLOCK_WINDOW: Duration = Duration::from_secs(5 * 60);
/// Student unlock-code attempts per address and attempt.
pub const ATTEMPT_UNLOCK_LIMIT: u32 = 6;
/// Student unlock-code window.
pub const ATTEMPT_UNLOCK_WINDOW: Duration = Duration::from_secs(5 * 60);
/// Heartbeat requests per address and attempt.
pub const HEARTBEAT_LIMIT: u32 = 120;
/// Heartbeat window.
pub const HEARTBEAT_WINDOW: Duration = Duration::from_secs(60);
/// Resume requests per address and attempt.
pub const RESUME_LIMIT: u32 = 60;
/// Resume window.
pub const RESUME_WINDOW: Duration = Duration::from_secs(60);
/// Supervisor-PIN exit attempts per address and attempt.
pub const EXIT_LIMIT: u32 = 6;
/// Exit window.
pub const EXIT_WINDOW: Duration = Duration::from_secs(5 * 60);
/// Violation reports per address and attempt.
pub const VIOLATION_LIMIT: u32 = 60;
/// Violation window.
pub const VIOLATION_WINDOW: Duration = Duration::from_secs(60);

const INVALID_DEVICE_MESSAGE: &str = "Identitas perangkat tidak valid.";
const MISSING_STUDENT_MESSAGE: &str = "Nama dan NISN wajib diisi.";
const INVALID_EXAM_ROOM_MESSAGE: &str = "Ruang ujian harus berupa angka.";
const WRONG_EXAM_PIN_MESSAGE: &str = "PIN ujian salah! Silakan tanyakan kepada pengawas/guru.";
const WRONG_EXIT_PIN_MESSAGE: &str = "PIN Guru Salah! Konfirmasi dengan pengawas Anda.";
const MISSING_VIOLATION_MESSAGE: &str = "Data pelanggaran tidak lengkap.";
const MISSING_EXAM_MESSAGE: &str = "Jadwal ujian tidak ditemukan.";
const MISSING_FORM_MESSAGE: &str =
    "URL Google Form belum dikonfigurasi. Atur dari dashboard superadmin.";
const MALFORMED_JSON_MESSAGE: &str = "Format permintaan tidak valid.";
const INTERNAL_MESSAGE: &str = "Terjadi kesalahan pada server.";

/// Source of wall-clock time in Unix milliseconds.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

/// Production clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0)
    }
}

/// Test clock whose instant can be advanced explicitly.
#[derive(Debug)]
pub struct FixedClock {
    now_ms: AtomicI64,
}

impl FixedClock {
    pub fn new(now_ms: i64) -> Self {
        Self {
            now_ms: AtomicI64::new(now_ms),
        }
    }

    pub fn set(&self, now_ms: i64) {
        self.now_ms.store(now_ms, Ordering::SeqCst);
    }
}

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

/// Identifier and unlock-code source for new attempts.
pub trait RandomSource: Send + Sync {
    /// Raw UUID v4 used as the attempt bearer identifier.
    fn attempt_id(&self) -> String;
    /// Six-digit numeric unlock code, leading zeros preserved.
    fn unlock_code(&self) -> String;
}

/// Cryptographically secure production source.
#[derive(Clone, Copy, Debug, Default)]
pub struct SecureRandom;

impl RandomSource for SecureRandom {
    fn attempt_id(&self) -> String {
        crate::exams::repository::uuid_v4()
    }

    fn unlock_code(&self) -> String {
        let mut rng = OsRng;
        let limit = 1_000_000_u32;
        // Rejection sampling keeps all million values equally likely.
        let zone = u32::MAX - (u32::MAX % limit);
        loop {
            let value = rng.next_u32();
            if value < zone {
                return format!("{:06}", value % limit);
            }
        }
    }
}

/// Shared state for the student endpoints.
///
/// Cheap to clone: the store and repository already clone internally and the
/// injected services sit behind `Arc`.
#[derive(Clone)]
pub struct StudentState {
    attempts: AttemptRepository,
    store: Store,
    clock: Arc<dyn Clock>,
    random: Arc<dyn RandomSource>,
    rate_limiter: Arc<RateLimiter>,
    exit_pin: Option<String>,
    global_form_url: Option<String>,
    webhook: Option<Arc<dyn EventWebhookDispatcher>>,
}

impl StudentState {
    /// Builds a state with the system clock, secure randomness and no exit PIN
    /// override (falls back to [`DEFAULT_EXIT_PIN`], matching the legacy
    /// service).
    pub fn new(store: Store) -> Self {
        Self {
            attempts: AttemptRepository::new(store.clone()),
            store,
            clock: Arc::new(SystemClock),
            random: Arc::new(SecureRandom),
            rate_limiter: Arc::new(RateLimiter::new()),
            exit_pin: None,
            global_form_url: None,
            webhook: None,
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_random(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    /// Replaces the per-process limiter, for tests or supervisor wiring.
    pub fn with_rate_limiter(mut self, limiter: Arc<RateLimiter>) -> Self {
        self.rate_limiter = limiter;
        self
    }

    /// Sets the supervisor exit PIN. The value is never logged or serialized.
    pub fn with_exit_pin(mut self, pin: impl Into<String>) -> Self {
        self.exit_pin = Some(pin.into());
        self
    }

    /// Sets a fallback Google Form URL used only when the `settings` row has no
    /// value. This keeps environment access out of this module.
    pub fn with_global_form_url(mut self, url: impl Into<String>) -> Self {
        self.global_form_url = Some(url.into());
        self
    }

    /// Injects the best-effort webhook dispatcher.
    ///
    /// Handlers enqueue committed audit events after the repository transaction
    /// succeeds and before writing the response, so delivery cannot change the
    /// request outcome.
    pub fn with_webhook_dispatcher<D>(mut self, dispatcher: Arc<D>) -> Self
    where
        D: EventWebhookDispatcher + 'static,
    {
        self.webhook = Some(dispatcher);
        self
    }

    /// Injects an optional dispatcher, for router wiring that may disable
    /// delivery when the TLS client cannot be constructed.
    pub fn with_optional_webhook_dispatcher<D>(mut self, dispatcher: Option<Arc<D>>) -> Self
    where
        D: EventWebhookDispatcher + 'static,
    {
        self.webhook = dispatcher.map(|dispatcher| dispatcher as Arc<dyn EventWebhookDispatcher>);
        self
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    fn exit_pin(&self) -> &str {
        self.exit_pin.as_deref().unwrap_or(DEFAULT_EXIT_PIN)
    }
}

/// Builds the student route table. The coordinator merges or nests it.
pub fn student_routes(state: StudentState) -> Router {
    Router::new()
        .route("/api/exams/{id}/unlock", post(unlock))
        .route("/api/attempts/{id}/heartbeat", post(heartbeat))
        .route("/api/attempts/{id}/resume", post(resume))
        .route("/api/attempts/{id}/exit", post(exit))
        .route("/api/attempts/{id}/violations", post(violations))
        .route("/api/attempts/{id}/unlock", post(unlock_attempt))
        .with_state(state)
        // Student payloads carry the form URL and server time; never let a
        // cache retain them.
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn unlock(
    State(state): State<StudentState>,
    connect: Result<ConnectInfo<SocketAddr>, ExtensionRejection>,
    Path(exam_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let address = client_address(connect);
    let key = rate_key(&address, &format!("exam-unlock:{exam_id}"));
    if let Some(response) = check_rate(&state, &key, EXAM_UNLOCK_LIMIT, EXAM_UNLOCK_WINDOW) {
        return response;
    }

    let exams = ExamRepository::new(&state.store);
    let exam = match exams.find(&exam_id).await {
        Ok(Some(exam)) => exam,
        Ok(None) => return problem(StatusCode::NOT_FOUND, MISSING_EXAM_MESSAGE, None),
        Err(error) => return internal(error),
    };

    let body = match body {
        Ok(Json(body)) => body,
        Err(_) => return problem(StatusCode::BAD_REQUEST, MALFORMED_JSON_MESSAGE, None),
    };

    let pin = field_string(&body, "pin");
    let pin = pin.trim();
    let student_name = trim_truncate(&field_string(&body, "studentName"), MAX_STUDENT_NAME_LENGTH);
    let nisn = trim_truncate(&field_string(&body, "nisn"), MAX_NISN_LENGTH);
    let exam_room_raw = field_string(&body, "examRoom");
    let exam_room = exam_room_raw.trim();
    let client_id = trim_truncate(&field_string(&body, "clientId"), MAX_CLIENT_ID_LENGTH);

    if student_name.is_empty() || nisn.is_empty() {
        return problem(StatusCode::BAD_REQUEST, MISSING_STUDENT_MESSAGE, None);
    }
    if !exam_room.is_empty()
        && (exam_room.len() > MAX_EXAM_ROOM_LENGTH
            || !exam_room.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return problem(StatusCode::BAD_REQUEST, INVALID_EXAM_ROOM_MESSAGE, None);
    }
    // Store the canonical room so `"07"` cannot evade the room-scoped teacher
    // that is assigned to `"7"`.
    let exam_room = normalize_exam_room(exam_room);
    if client_id.chars().count() < MIN_CLIENT_ID_LENGTH {
        return problem(StatusCode::BAD_REQUEST, INVALID_DEVICE_MESSAGE, None);
    }
    if !safe_equal(pin, &exam.pin) {
        return problem(StatusCode::FORBIDDEN, WRONG_EXAM_PIN_MESSAGE, None);
    }
    state.rate_limiter.reset(&key);

    let now = state.now();
    let snapshot = ExamSnapshot {
        id: exam.id.clone(),
        subject: exam.subject.clone(),
        duration_minutes: i64::from(exam.duration),
    };
    let new_id = state.random.attempt_id();
    let new_code = state.random.unlock_code();
    let started = state
        .attempts
        .start(StartRequest {
            exam: &snapshot,
            student_name: &student_name,
            nisn: &nisn,
            exam_room: &exam_room,
            client_id: &client_id,
            now,
            new_id: &new_id,
            unlock_code: &new_code,
        })
        .await;

    let started = match started {
        Ok(started) => started,
        Err(error) => return repository_problem(error, false, state.webhook.as_ref()),
    };
    dispatch_webhook(&state, &started.events);

    // Legacy order: the attempt is created before the form URL is resolved, so
    // an unconfigured URL still started the session.
    let global = load_global_form_url(&state, &exams).await;
    let url = resolve_form_url(&exam, &global).to_owned();
    if url.is_empty() {
        return problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            MISSING_FORM_MESSAGE,
            None,
        );
    }

    let public = PublicExam::from_exam(&exam, &global);
    let attempt = ClientAttempt::from_attempt(&started.attempt, now);

    Json(json!({
        "ok": true,
        "resumed": started.resumed,
        "url": url,
        "exam": public,
        "attempt": attempt,
        "serverNow": now,
    }))
    .into_response()
}

async fn heartbeat(
    State(state): State<StudentState>,
    connect: Result<ConnectInfo<SocketAddr>, ExtensionRejection>,
    Path(attempt_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let address = client_address(connect);
    let key = rate_key(&address, &format!("attempt-heartbeat:{attempt_id}"));
    if let Some(response) = check_rate(&state, &key, HEARTBEAT_LIMIT, HEARTBEAT_WINDOW) {
        return response;
    }

    let body = match body {
        Ok(Json(body)) => body,
        Err(_) => return problem(StatusCode::BAD_REQUEST, MALFORMED_JSON_MESSAGE, None),
    };
    let client_id = trim_truncate(&field_string(&body, "clientId"), MAX_CLIENT_ID_LENGTH);
    if client_id.chars().count() < MIN_CLIENT_ID_LENGTH {
        return problem(StatusCode::BAD_REQUEST, INVALID_DEVICE_MESSAGE, None);
    }

    let now = state.now();
    let started = Instant::now();
    let result = state.attempts.heartbeat(&attempt_id, &client_id, now).await;
    let elapsed = started.elapsed().as_secs_f64() * 1_000.0;

    match result {
        Ok(result) => {
            dispatch_webhook(&state, &result.events);
            let status = ClientStatus::from_attempt(&result.attempt, now);
            let mut response = Json(json!({
                "ok": true,
                "attempt": status,
                "serverNow": now,
            }))
            .into_response();
            if let Ok(value) = HeaderValue::from_str(&format!("heartbeat;dur={elapsed:.1}")) {
                response.headers_mut().insert("server-timing", value);
            }
            response
        }
        Err(error) => repository_problem(error, false, state.webhook.as_ref()),
    }
}

async fn resume(
    State(state): State<StudentState>,
    connect: Result<ConnectInfo<SocketAddr>, ExtensionRejection>,
    Path(attempt_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let address = client_address(connect);
    let key = rate_key(&address, &format!("attempt-resume:{attempt_id}"));
    if let Some(response) = check_rate(&state, &key, RESUME_LIMIT, RESUME_WINDOW) {
        return response;
    }

    let body = match body {
        Ok(Json(body)) => body,
        Err(_) => return problem(StatusCode::BAD_REQUEST, MALFORMED_JSON_MESSAGE, None),
    };
    let client_id = trim_truncate(&field_string(&body, "clientId"), MAX_CLIENT_ID_LENGTH);
    if client_id.chars().count() < MIN_CLIENT_ID_LENGTH {
        return problem(StatusCode::BAD_REQUEST, INVALID_DEVICE_MESSAGE, None);
    }

    let now = state.now();
    let resumed = match state.attempts.resume(&attempt_id, &client_id, now).await {
        Ok(resumed) => resumed,
        Err(error) => return repository_problem(error, false, state.webhook.as_ref()),
    };
    dispatch_webhook(&state, &resumed.events);

    let exams = ExamRepository::new(&state.store);
    let exam = match exams.find(&resumed.attempt.exam_id).await {
        Ok(exam) => exam,
        Err(error) => return internal(error),
    };
    let global = load_global_form_url(&state, &exams).await;
    let (public, url): (Value, String) = match exam {
        Some(exam) => {
            let url = resolve_form_url(&exam, &global).to_owned();
            (json!(PublicExam::from_exam(&exam, &global)), url)
        }
        // Legacy fallback when the exam row was deleted after the start.
        None => (
            json!({
                "id": resumed.attempt.exam_id,
                "subject": resumed.attempt.subject,
            }),
            String::new(),
        ),
    };

    let attempt = ClientAttempt::from_attempt(&resumed.attempt, now);
    Json(json!({
        "ok": true,
        "resumed": true,
        "attempt": attempt,
        "exam": public,
        "url": url,
        "serverNow": now,
    }))
    .into_response()
}

async fn exit(
    State(state): State<StudentState>,
    connect: Result<ConnectInfo<SocketAddr>, ExtensionRejection>,
    Path(attempt_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let address = client_address(connect);
    let key = rate_key(&address, &format!("attempt-exit:{attempt_id}"));
    if let Some(response) = check_rate(&state, &key, EXIT_LIMIT, EXIT_WINDOW) {
        return response;
    }

    let body = match body {
        Ok(Json(body)) => body,
        Err(_) => return problem(StatusCode::BAD_REQUEST, MALFORMED_JSON_MESSAGE, None),
    };
    let client_id = trim_truncate(&field_string(&body, "clientId"), MAX_CLIENT_ID_LENGTH);
    if client_id.chars().count() < MIN_CLIENT_ID_LENGTH {
        return problem(StatusCode::BAD_REQUEST, INVALID_DEVICE_MESSAGE, None);
    }
    let pin = field_string(&body, "pin");
    if !safe_equal(pin.trim(), state.exit_pin()) {
        return problem(StatusCode::UNAUTHORIZED, WRONG_EXIT_PIN_MESSAGE, None);
    }
    state.rate_limiter.reset(&key);

    // `??` in the legacy handler only replaces a missing/null reason; an
    // explicit empty string is trimmed and kept.
    let reason = match body.get("reason") {
        None | Some(Value::Null) => DEFAULT_EXIT_REASON.to_owned(),
        Some(_) => field_string(&body, "reason").trim().to_owned(),
    };

    let now = state.now();
    match state
        .attempts
        .end(&attempt_id, Some(&client_id), Some(&reason), now)
        .await
    {
        Ok(result) => {
            dispatch_webhook(&state, &result.events);
            Json(json!({ "ok": true })).into_response()
        }
        Err(error) => repository_problem(error, false, state.webhook.as_ref()),
    }
}

async fn violations(
    State(state): State<StudentState>,
    connect: Result<ConnectInfo<SocketAddr>, ExtensionRejection>,
    Path(attempt_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let address = client_address(connect);
    let key = rate_key(&address, &format!("attempt-violation:{attempt_id}"));
    if let Some(response) = check_rate(&state, &key, VIOLATION_LIMIT, VIOLATION_WINDOW) {
        return response;
    }

    let body = match body {
        Ok(Json(body)) => body,
        Err(_) => return problem(StatusCode::BAD_REQUEST, MALFORMED_JSON_MESSAGE, None),
    };
    let client_id = trim_truncate(&field_string(&body, "clientId"), MAX_CLIENT_ID_LENGTH);
    let reason = field_string(&body, "reason");
    let reason = reason.trim();
    if client_id.chars().count() < MIN_CLIENT_ID_LENGTH || reason.is_empty() {
        return problem(StatusCode::BAD_REQUEST, MISSING_VIOLATION_MESSAGE, None);
    }

    let now = state.now();
    match state
        .attempts
        .record_violation(&attempt_id, &client_id, reason, now)
        .await
    {
        Ok(result) => {
            dispatch_webhook(&state, &result.events);
            Json(json!({
                "ok": true,
                "violations": result.violations,
                "strikes": result.strikes,
                "shouldLock": result.should_lock,
            }))
            .into_response()
        }
        Err(error) => {
            let expired = matches!(&error, AttemptRepositoryError::Domain(domain) if domain.code == "expired");
            repository_problem(error, expired, state.webhook.as_ref())
        }
    }
}

async fn unlock_attempt(
    State(state): State<StudentState>,
    connect: Result<ConnectInfo<SocketAddr>, ExtensionRejection>,
    Path(attempt_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let address = client_address(connect);
    let key = rate_key(&address, &format!("attempt-unlock:{attempt_id}"));
    if let Some(response) = check_rate(&state, &key, ATTEMPT_UNLOCK_LIMIT, ATTEMPT_UNLOCK_WINDOW) {
        return response;
    }

    let body = match body {
        Ok(Json(body)) => body,
        Err(_) => return problem(StatusCode::BAD_REQUEST, MALFORMED_JSON_MESSAGE, None),
    };
    let client_id = trim_truncate(&field_string(&body, "clientId"), MAX_CLIENT_ID_LENGTH);
    if client_id.chars().count() < MIN_CLIENT_ID_LENGTH {
        return problem(StatusCode::BAD_REQUEST, INVALID_DEVICE_MESSAGE, None);
    }
    let code = field_string(&body, "pin");

    // The pre-read only supplies the previous code to the rotation helper. The
    // ownership, status, code and counter decision still execute inside the
    // repository's serialized transaction, so two concurrent requests cannot
    // spend the same code.
    let previous = match state.attempts.get(&attempt_id).await {
        Ok(previous) => previous,
        Err(error) => return internal(error),
    };
    let random = Arc::clone(&state.random);
    let new_code = rotate_unlock_code(
        previous
            .as_ref()
            .and_then(|attempt| attempt.unlock_code.as_deref())
            .unwrap_or(""),
        move || random.unlock_code(),
    );
    let now = state.now();

    match state
        .attempts
        .unlock(&attempt_id, &client_id, code.trim(), &new_code, now)
        .await
    {
        Ok(result) => {
            dispatch_webhook(&state, &result.events);
            state.rate_limiter.reset(&key);
            let attempt = ClientAttempt::from_attempt(&result.attempt, now);
            Json(json!({ "ok": true, "attempt": attempt })).into_response()
        }
        Err(error) => repository_problem(error, false, state.webhook.as_ref()),
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn client_address(connect: Result<ConnectInfo<SocketAddr>, ExtensionRejection>) -> String {
    connect
        .ok()
        .map(|ConnectInfo(address)| address.ip().to_string())
        .unwrap_or_default()
}

fn check_rate(state: &StudentState, key: &str, limit: u32, window: Duration) -> Option<Response> {
    let decision = state.rate_limiter.consume(key, limit, window);
    (!decision.allowed).then(|| rate_limited(decision))
}

fn dispatch_webhook(state: &StudentState, events: &[AttemptEvent]) {
    let _ = dispatch_events(state.webhook.as_ref(), events);
}

fn rate_limited(decision: RateLimitDecision) -> Response {
    let message = format!(
        "Terlalu banyak percobaan. Coba lagi dalam {} detik.",
        decision.retry_after_seconds
    );
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({ "message": message })),
    )
        .into_response();
    if let Ok(value) = HeaderValue::from_str(&decision.retry_after_seconds.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expired: Option<bool>,
}

fn problem(status: StatusCode, message: &'static str, code: Option<&'static str>) -> Response {
    (
        status,
        Json(ErrorBody {
            message,
            code,
            expired: None,
        }),
    )
        .into_response()
}

fn repository_problem(
    error: AttemptRepositoryError,
    expired: bool,
    webhook: Option<&Arc<dyn EventWebhookDispatcher>>,
) -> Response {
    match error {
        AttemptRepositoryError::Domain(domain) => {
            // A domain error may carry a mutation and audit events that the
            // repository committed before returning. Enqueue them exactly once;
            // ordinary validation failures have no events.
            let _ = dispatch_events(webhook, &domain.events);
            domain_problem(domain, expired)
        }
        other => internal(other),
    }
}

fn domain_problem(error: AttemptError, expired: bool) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        Json(ErrorBody {
            message: error.message,
            code: Some(error.code),
            expired: expired.then_some(true),
        }),
    )
        .into_response()
}

fn internal(cause: impl std::fmt::Display) -> Response {
    // Only the stable client message is returned; the real cause is logged.
    tracing::error!(error = %cause, "student endpoint persistence failure");
    problem(StatusCode::INTERNAL_SERVER_ERROR, INTERNAL_MESSAGE, None)
}

async fn load_global_form_url(state: &StudentState, exams: &ExamRepository<'_>) -> String {
    match exams.load_global_form_url().await {
        Ok(value) if !value.is_empty() => value,
        Ok(_) => state.global_form_url.clone().unwrap_or_default(),
        Err(error) => {
            tracing::warn!(error = %error, "global form URL lookup failed; using injected fallback");
            state.global_form_url.clone().unwrap_or_default()
        }
    }
}

/// Reads a request field the way `String(value ?? '')` behaves for JSON.
fn field_string(body: &Value, key: &str) -> String {
    match body.get(key) {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Null) | None => String::new(),
        Some(Value::Bool(value)) => value.to_string(),
        Some(Value::Number(value)) => value.to_string(),
        Some(other) => other.to_string(),
    }
}

/// Length-aware comparison that does not stop at the first differing byte.
fn safe_equal(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut difference = (left.len() ^ right.len()) as u8;
    let length = left.len().max(right.len());
    for index in 0..length {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        difference |= a ^ b;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_equal_accepts_only_identical_values() {
        assert!(safe_equal("Guru123", "Guru123"));
        assert!(!safe_equal("guru123", "Guru123"));
        assert!(!safe_equal("Guru12", "Guru123"));
        assert!(!safe_equal("", "Guru123"));
        assert!(safe_equal("", ""));
    }

    #[test]
    fn field_string_mirrors_javascript_string_coercion() {
        let body = json!({"a": " x ", "b": 12, "c": true, "d": null});
        assert_eq!(field_string(&body, "a"), " x ");
        assert_eq!(field_string(&body, "b"), "12");
        assert_eq!(field_string(&body, "c"), "true");
        assert_eq!(field_string(&body, "d"), "");
        assert_eq!(field_string(&body, "missing"), "");
    }

    #[test]
    fn secure_unlock_codes_are_six_digits() {
        let random = SecureRandom;
        for _ in 0..64 {
            let code = random.unlock_code();
            assert_eq!(code.len(), 6);
            assert!(code.bytes().all(|byte| byte.is_ascii_digit()));
        }
    }

    #[test]
    fn attempt_ids_are_uuids() {
        let id = SecureRandom.attempt_id();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
    }

    #[test]
    fn fixed_clock_advances_explicitly() {
        let clock = FixedClock::new(10);
        assert_eq!(clock.now_ms(), 10);
        clock.set(20);
        assert_eq!(clock.now_ms(), 20);
    }
}
