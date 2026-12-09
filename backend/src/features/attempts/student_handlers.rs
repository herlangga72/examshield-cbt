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
use std::{
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc,
    },
    time::Instant,
};

use axum::{
    extract::{rejection::JsonRejection, Path, State},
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
    normalize_exam_room, rotate_unlock_code, trim_truncate, Attempt, ClientAttempt, ClientStatus,
    ExamSnapshot,
};
use crate::attempts::repository::{AttemptRepository, AttemptRepositoryError, NewStartInput};
use crate::attempts::AttemptCache;
use crate::exams::repository::{resolve_form_url, ExamRepository, PublicExam};
use crate::settings::PolicyCache;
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
            exit_pin: None,
            global_form_url: None,
            webhook: None,
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Shares the process policy cache with the attempt repository.
    pub fn with_policy(mut self, policy: PolicyCache) -> Self {
        self.attempts = self.attempts.clone().with_policy(policy);
        self
    }

    /// Shares the process heartbeat snapshot cache.
    pub fn with_attempt_cache(mut self, cache: AttemptCache) -> Self {
        self.attempts = self.attempts.clone().with_attempt_cache(cache);
        self
    }

    pub fn with_random(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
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
    Path(exam_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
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

    let now = state.now();
    let new_id = state.random.attempt_id();
    let new_code = state.random.unlock_code();

    // Hot path: one statement validates the exam id and PIN, inserts the new
    // attempt, and returns the exam fields the response needs.
    let input = NewStartInput {
        exam_id: &exam_id,
        pin,
        student_name: &student_name,
        nisn: &nisn,
        exam_room: &exam_room,
        client_id: &client_id,
        now,
        new_id: &new_id,
        unlock_code: &new_code,
    };
    match state.attempts.start_new_with_exam(&input).await {
        Ok(Some(started)) => {
            let db_global_form_url = started.exam.global_form_url.as_str();
            let global_form_url = if db_global_form_url.is_empty() {
                state.global_form_url.as_deref().unwrap_or_default()
            } else {
                db_global_form_url
            };
            let url = resolved_exam_url(
                &started.exam.url,
                started.exam.uses_global_url,
                global_form_url,
            );
            let public = public_exam(
                started.exam.id,
                started.exam.subject,
                started.exam.date,
                started.exam.start_time,
                started.exam.end_time,
                started.exam.duration,
                !url.is_empty(),
            );
            return unlock_response(public, url, &started.attempt, false, now);
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(
                error = %error,
                "one-shot unlock start fell back to the explicit path"
            );
        }
    }

    // Zero rows is ambiguous: missing exam, wrong PIN, or an existing open
    // attempt. Resolve it explicitly so the legacy status codes are preserved.
    let exams = ExamRepository::new(&state.store);
    let (exam, db_global_form_url) = match exams.find_with_global_form_url(&exam_id).await {
        Ok(Some(pair)) => pair,
        Ok(None) => return problem(StatusCode::NOT_FOUND, MISSING_EXAM_MESSAGE, None),
        Err(error) => return internal(error),
    };
    let global_form_url = if db_global_form_url.is_empty() {
        state.global_form_url.clone().unwrap_or_default()
    } else {
        db_global_form_url
    };
    if !safe_equal(pin, &exam.pin) {
        return problem(StatusCode::FORBIDDEN, WRONG_EXAM_PIN_MESSAGE, None);
    }
    let snapshot = ExamSnapshot {
        id: exam.id.clone(),
        subject: exam.subject.clone(),
        duration_minutes: i64::from(exam.duration),
    };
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

    let url = resolve_form_url(&exam, &global_form_url).to_owned();
    let public = PublicExam::from_exam(&exam, &global_form_url);
    unlock_response(public, url, &started.attempt, started.resumed, now)
}

/// Builds the public exam projection from the one-shot `RETURNING` fields.
fn public_exam(
    id: String,
    subject: String,
    date: String,
    start_time: String,
    end_time: String,
    duration: u16,
    has_form: bool,
) -> PublicExam {
    PublicExam {
        id,
        subject,
        date,
        start_time,
        end_time,
        duration,
        has_form,
    }
}

fn resolved_exam_url(url: &str, uses_global_url: bool, global_form_url: &str) -> String {
    if !url.is_empty() {
        url.to_owned()
    } else if uses_global_url {
        global_form_url.to_owned()
    } else {
        String::new()
    }
}

/// Shared success body for the one-shot and explicit start paths.
fn unlock_response(
    public: PublicExam,
    url: String,
    attempt: &Attempt,
    resumed: bool,
    now: i64,
) -> Response {
    // Legacy order: the attempt is created before the form URL is resolved, so
    // an unconfigured URL still started the session.
    if url.is_empty() {
        return problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            MISSING_FORM_MESSAGE,
            None,
        );
    }
    let attempt = ClientAttempt::from_attempt(attempt, now);
    Json(json!({
        "ok": true,
        "resumed": resumed,
        "url": url,
        "exam": public,
        "attempt": attempt,
        "serverNow": now,
    }))
    .into_response()
}

async fn heartbeat(
    State(state): State<StudentState>,
    Path(attempt_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let body = match body {
        Ok(Json(body)) => body,
        Err(_) => return problem(StatusCode::BAD_REQUEST, MALFORMED_JSON_MESSAGE, None),
    };
    let client_id = trim_truncate(&field_string(&body, "clientId"), MAX_CLIENT_ID_LENGTH);
    if client_id.chars().count() < MIN_CLIENT_ID_LENGTH {
        return problem(StatusCode::BAD_REQUEST, INVALID_DEVICE_MESSAGE, None);
    }
    let seen = HeartbeatSeen::from_body(&body);

    let now = state.now();
    let started = Instant::now();
    let result = state.attempts.heartbeat(&attempt_id, &client_id, now).await;
    let elapsed = started.elapsed().as_secs_f64() * 1_000.0;

    match result {
        Ok(result) => {
            dispatch_webhook(&state, &result.events);
            let status = ClientStatus::from_attempt(&result.attempt, now);
            // The client echoes what it already knows. If nothing it renders has
            // changed, an empty 204 saves the 270-byte status body on every beat.
            if heartbeat_unchanged(&seen, &status) {
                return StatusCode::NO_CONTENT.into_response();
            }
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
    Path(attempt_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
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
    let exam = match exams
        .find_with_global_form_url(&resumed.attempt.exam_id)
        .await
    {
        Ok(exam) => exam,
        Err(error) => return internal(error),
    };
    let (public, url): (Value, String) = match exam {
        Some((exam, db_global_form_url)) => {
            let global = if db_global_form_url.is_empty() {
                state.global_form_url.clone().unwrap_or_default()
            } else {
                db_global_form_url
            };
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
    Path(attempt_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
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
    Path(attempt_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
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
    Path(attempt_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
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
            let attempt = ClientAttempt::from_attempt(&result.attempt, now);
            Json(json!({ "ok": true, "attempt": attempt })).into_response()
        }
        Err(error) => repository_problem(error, false, state.webhook.as_ref()),
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn dispatch_webhook(state: &StudentState, events: &[AttemptEvent]) {
    let _ = dispatch_events(state.webhook.as_ref(), events);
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

/// Client-visible state echoed by a heartbeat request.
///
/// Every field is optional so an older client that only sends `clientId` keeps
/// receiving the full status body.
#[derive(Clone, Default)]
struct HeartbeatSeen {
    violations: Option<u32>,
    unlock_count: Option<u32>,
    extension_count: Option<u32>,
    locked: Option<bool>,
    status: Option<String>,
    remaining_seconds: Option<i64>,
}

impl HeartbeatSeen {
    fn from_body(body: &Value) -> Self {
        Self {
            violations: field_u32(body, "violations"),
            unlock_count: field_u32(body, "unlockCount"),
            extension_count: field_u32(body, "extensionCount"),
            locked: field_bool(body, "locked"),
            status: body
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_owned),
            remaining_seconds: field_i64(body, "remainingSeconds"),
        }
    }
}

/// Whether the full status body would tell the client anything new.
///
/// Counters only move forward, so a client that is ahead of this instance's
/// cache has already seen a newer write and needs no body. The remaining-time
/// comparison keeps the client timer honest without resending the status on
/// every beat.
fn heartbeat_unchanged(seen: &HeartbeatSeen, status: &ClientStatus) -> bool {
    let (
        Some(violations),
        Some(unlock_count),
        Some(extension_count),
        Some(locked),
        Some(reported_status),
        Some(remaining_seconds),
    ) = (
        seen.violations,
        seen.unlock_count,
        seen.extension_count,
        seen.locked,
        seen.status.as_deref(),
        seen.remaining_seconds,
    )
    else {
        return false;
    };

    violations >= status.violations
        && unlock_count >= status.unlock_count
        && extension_count >= status.extension_count
        && locked == status.locked
        && reported_status == status.status.as_str()
        && status.remaining_seconds > 0
        && (status.remaining_seconds - remaining_seconds).abs() <= 2
}

fn field_u32(body: &Value, key: &str) -> Option<u32> {
    body.get(key)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

fn field_i64(body: &Value, key: &str) -> Option<i64> {
    body.get(key).and_then(Value::as_i64)
}

fn field_bool(body: &Value, key: &str) -> Option<bool> {
    body.get(key).and_then(Value::as_bool)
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

    fn active_status() -> ClientStatus {
        ClientStatus {
            id: "attempt-1".to_owned(),
            status: crate::attempts::model::AttemptStatus::Active,
            deadline: 1_760_000_060_000,
            remaining_seconds: 59,
            violations: 0,
            strikes: 0,
            unlock_count: 0,
            extension_count: 0,
            locked: false,
            ended_at: None,
            exit_reason: None,
        }
    }

    fn seen() -> HeartbeatSeen {
        HeartbeatSeen {
            violations: Some(0),
            unlock_count: Some(0),
            extension_count: Some(0),
            locked: Some(false),
            status: Some("active".to_owned()),
            remaining_seconds: Some(58),
        }
    }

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
    fn heartbeat_is_unchanged_only_when_nothing_visible_moved() {
        let status = active_status();
        assert!(heartbeat_unchanged(&seen(), &status));
        assert!(!heartbeat_unchanged(&HeartbeatSeen::default(), &status));

        // A client ahead of this instance's snapshot already saw the write.
        let ahead = HeartbeatSeen {
            violations: Some(2),
            ..seen()
        };
        assert!(heartbeat_unchanged(&ahead, &status));

        let mut violation = active_status();
        violation.violations = 1;
        assert!(!heartbeat_unchanged(&seen(), &violation));

        let mut unlocked = active_status();
        unlocked.unlock_count = 1;
        unlocked.locked = false;
        assert!(!heartbeat_unchanged(&seen(), &unlocked));

        let drifted = HeartbeatSeen {
            remaining_seconds: Some(50),
            ..seen()
        };
        assert!(!heartbeat_unchanged(&drifted, &status));

        let mut expired = active_status();
        expired.status = crate::attempts::model::AttemptStatus::Expired;
        expired.remaining_seconds = 0;
        assert!(!heartbeat_unchanged(&seen(), &expired));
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
