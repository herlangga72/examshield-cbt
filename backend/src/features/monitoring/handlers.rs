//! Standalone Axum monitoring and dashboard HTTP handlers (Task E1).
//!
//! This module owns the read-only teacher monitoring surface:
//!
//! | Method | Path | Behavior |
//! |---|---|---|
//! | GET | `/api/attempts` | full, open, or delta attempt listing with cursors |
//! | GET | `/api/teacher/monitoring` | open monitoring list |
//! | GET | `/api/teacher/dashboard` | exact dashboard payload |
//!
//! # Wiring
//!
//! `monitoring/mod.rs`, `lib.rs`, the shared router and `Cargo.toml` are owned
//! by the coordinator. To wire this module:
//!
//! 1. add `pub mod handlers;` to `backend/src/monitoring/mod.rs`;
//! 2. build a [`MonitoringApi`] with the process `Store`, the existing
//!    fail-closed signed-session teacher authority, and a clock;
//! 3. merge [`MonitoringApi::router`] into the full-path API router, next to
//!    the account, teacher-attempt, and student routers.
//!
//! ```rust,ignore
//! let api = MonitoringApi::new(
//!     store.clone(),
//!     SignedSessionTeacherAuth::new(signer, directory, unix_now_ms),
//!     Arc::new(SystemClock),
//! );
//! // Full `/api/...` paths; merge beside the other canonical-path routers.
//! full_path_api = full_path_api.merge(api.router());
//! ```
//!
//! # Security
//!
//! * Authorization runs before parsing or touching the database. Anonymous,
//!   revoked, disabled, forged, or expired sessions return the legacy teacher
//!   401. A session authority that cannot answer is logged and returns a
//!   sanitized 500, never an implicit allow.
//! * Responses use closed projections. Session material, device IDs, exam PINs
//!   and raw SQL are never serialized.
//! * Every response carries `cache-control: no-store` and the shared security
//!   headers.
//!
//! # Pagination and watermarks
//!
//! `GET /api/attempts` accepts the additive opaque `cursor` parameter. While a
//! page is incomplete (`nextCursor` present) the response deliberately omits
//! `nextSince`, so a client can never persist a watermark for an undrained
//! snapshot. A detected consistency gap omits `nextSince` as well and reports a
//! closed `gap` object. Neither path advances the permanent watermark.
//!
//! # Explicit consistency limitation
//!
//! The committed schema stores only the application-supplied `updated_at`
//! string. A row updated after a snapshot watermark was captured with a clock
//! value *below* that watermark cannot be detected here. This module therefore
//! preserves the documented clock-regression limitation from
//! [`crate::monitoring::repository`] and must not be described as providing a
//! stronger cross-request consistency guarantee until an additive monotonic
//! revision or durable change ledger exists. Cutover must not claim otherwise.
//!
//! # Out of scope
//!
//! This module never reads `.env`, the process environment, Turso, or a
//! deployed service.

use std::{collections::BTreeMap, sync::Arc, time::Instant};

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::error;

use crate::{
    attempts::model::normalize_exam_room,
    attempts::teacher_handlers::{AuthBackendError, Clock, TeacherAuth},
    auth::guards::{require_teacher, security_headers, CACHE_CONTROL_NO_STORE},
    error::ApiError,
    exams::{
        repository::{Exam, ExamRepository},
        time::ExamSchedule,
    },
    monitoring::{
        query::{is_revision_cursor, RevisionRepository, RevisionRequest},
        repository::{
            DashboardCounts, GapReason, MonitoringAttempt, MonitoringError, MonitoringLog,
            MonitoringRepository, PageCompletion, PageMode, TeacherAttemptsRequest,
        },
        time::{format_utc_iso, jakarta_day},
    },
    settings::PolicyCache,
    storage::{Row, SqlValue, Store},
};

const MILLIS_PER_HOUR: i64 = 60 * 60 * 1_000;
/// The dashboard groups attempts that are live or changed in the last day.
const DASHBOARD_WINDOW_MS: i64 = 24 * MILLIS_PER_HOUR;
const DASHBOARD_ATTEMPT_LIMIT: usize = 8;
const DASHBOARD_LOG_LIMIT: usize = 10;
const OPEN_ATTEMPT_LIMIT: usize = 500;
const MAX_PAGE_SIZE: usize = 500;

/// Shared state for the monitoring read endpoints.
///
/// The store and authorization authority are the same instances used by the
/// other teacher surfaces. Cloning is cheap.
pub struct MonitoringApi<A> {
    store: Store,
    auth: Arc<A>,
    clock: Arc<dyn Clock>,
    policy: PolicyCache,
}

impl<A> Clone for MonitoringApi<A> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            auth: Arc::clone(&self.auth),
            clock: Arc::clone(&self.clock),
            policy: self.policy.clone(),
        }
    }
}

impl<A> MonitoringApi<A>
where
    A: TeacherAuth + Send + Sync + 'static,
{
    pub fn new(store: Store, auth: A, clock: Arc<dyn Clock>) -> Self {
        Self {
            store,
            auth: Arc::new(auth),
            clock,
            policy: PolicyCache::new(),
        }
    }

    /// Shares the process policy cache with this API.
    pub fn with_policy(mut self, policy: PolicyCache) -> Self {
        self.policy = policy;
        self
    }

    /// Builds the three canonical `/api/...` routes.
    pub fn router(self) -> Router {
        Router::new()
            .route("/api/attempts", get(attempts_handler::<A>))
            .route("/api/teacher/monitoring", get(monitoring_handler::<A>))
            .route("/api/teacher/dashboard", get(dashboard_handler::<A>))
            .with_state(self)
    }

    /// Alias for callers that name every mounted surface's router the same.
    pub fn api_router(self) -> Router {
        self.router()
    }
}

// ---------------------------------------------------------------------------
// Query parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct AttemptsQuery {
    status: Option<String>,
    since: Option<String>,
    limit: Option<String>,
    cursor: Option<String>,
    /// Additive revision delta watermark from a completed revision page.
    revision: Option<String>,
    /// Additive selector for a fresh revision-ordered snapshot.
    #[serde(rename = "revisionFull")]
    revision_full: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct LimitQuery {
    limit: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueryError {
    Limit,
    Status,
    Revision,
}

impl QueryError {
    fn message(self) -> &'static str {
        match self {
            Self::Limit => "Parameter limit harus berupa angka antara 1 dan 500.",
            Self::Status => "Parameter status tidak valid.",
            Self::Revision => "Parameter revision harus berupa angka non-negatif.",
        }
    }
}

/// Parses the legacy `limit` query value.
///
/// Legacy `Number(value)` semantics are preserved: a missing or non-numeric
/// value falls back to the default page size, and a finite value is clamped to
/// 1..=500. Non-finite values (for example `Infinity`) are rejected rather than
/// silently accepted.
fn parse_limit(raw: Option<&str>) -> Result<Option<usize>, QueryError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed = trimmed.parse::<f64>().map_err(|_| QueryError::Limit)?;
    if !parsed.is_finite() {
        return Err(QueryError::Limit);
    }
    let clamped = parsed.clamp(1.0, MAX_PAGE_SIZE as f64).floor();
    Ok(Some(clamped as usize))
}

/// Accepts only the closed set of attempt statuses plus the `open` selector.
fn parse_status(raw: Option<&str>) -> Result<Option<String>, QueryError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let value = raw.trim();
    if value.is_empty() {
        return Ok(None);
    }
    match value {
        "active" | "expired" | "finished" | "open" => Ok(Some(value.to_owned())),
        _ => Err(QueryError::Status),
    }
}

/// Parses the additive revision delta watermark.
fn parse_revision(raw: Option<&str>) -> Result<Option<i64>, QueryError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let value = raw.trim();
    if value.is_empty() {
        return Ok(None);
    }
    value
        .parse::<i64>()
        .ok()
        .filter(|revision| *revision >= 0)
        .map(Some)
        .ok_or(QueryError::Revision)
}

/// Parses the additive `revisionFull` snapshot selector.
fn parse_revision_full(raw: Option<&str>) -> Result<bool, QueryError> {
    match raw.map(str::trim) {
        None => Ok(false),
        Some("1" | "true" | "full") => Ok(true),
        Some("0" | "false" | "") => Ok(false),
        Some(_) => Err(QueryError::Revision),
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn attempts_handler<A>(
    State(api): State<MonitoringApi<A>>,
    headers: HeaderMap,
    Query(query): Query<AttemptsQuery>,
) -> Response
where
    A: TeacherAuth + Send + Sync + 'static,
{
    let started = Instant::now();
    let actor = match authorize(api.auth.as_ref(), &headers, "attempts", started) {
        Ok(actor) => actor,
        Err(response) => return *response,
    };
    let room_scope = actor.scoped_room();
    let now_ms = api.clock.now_ms();

    let limit = match parse_limit(query.limit.as_deref()) {
        Ok(limit) => limit,
        Err(error) => return query_error(error, "attempts", started),
    };
    let status = match parse_status(query.status.as_deref()) {
        Ok(status) => status,
        Err(error) => return query_error(error, "attempts", started),
    };
    let revision = match parse_revision(query.revision.as_deref()) {
        Ok(revision) => revision,
        Err(error) => return query_error(error, "attempts", started),
    };
    let revision_full = match parse_revision_full(query.revision_full.as_deref()) {
        Ok(revision_full) => revision_full,
        Err(error) => return query_error(error, "attempts", started),
    };
    if revision_full && revision.is_some() {
        return query_error(QueryError::Revision, "attempts", started);
    }
    let revision_cursor = query.cursor.as_deref().is_some_and(is_revision_cursor);
    let revision_mode = revision_full || revision.is_some() || revision_cursor;
    if revision_mode && status.as_deref() == Some("open") {
        return query_error(QueryError::Status, "attempts", started);
    }

    // Additive revision mode. Legacy callers that send only `since`/`cursor`
    // keep the wall-clock path below.
    if revision_mode {
        let request = match (&query.cursor, revision_full, revision) {
            (Some(cursor), _, _) => RevisionRequest::full(now_ms).with_cursor(cursor.clone()),
            (None, true, _) => RevisionRequest::full(now_ms),
            (None, false, Some(revision)) => RevisionRequest::delta(revision, now_ms),
            (None, false, None) => {
                return query_error(QueryError::Revision, "attempts", started);
            }
        };
        let request = match limit {
            Some(limit) => request.with_limit(limit),
            None => request,
        };
        let request = match status.as_deref() {
            Some(status) => request.with_status(status),
            None => request,
        };

        let repository = RevisionRepository::new(api.store.clone()).with_policy(api.policy.clone());
        let mut page = match repository.revision_page(request).await {
            Ok(page) => page,
            Err(error) => return monitoring_error(error, "attempts", started),
        };
        if let Some(room) = room_scope {
            page.attempts
                .retain(|attempt| normalize_exam_room(&attempt.exam_room) == room);
        }
        let (next_revision, gap) = match page.completion {
            PageCompletion::Complete => (page.next_revision, None),
            PageCompletion::More => (None, None),
            PageCompletion::Gap(reason) => (None, Some(GapBody::from(reason))),
        };

        let body = AttemptsResponse {
            attempts: page.attempts,
            server_now: page.server_now,
            mode: page.mode,
            next_since: None,
            next_revision,
            next_cursor: page.next_cursor,
            gap,
        };
        return json_response(StatusCode::OK, &body, "attempts", started);
    }

    let request = TeacherAttemptsRequest {
        status,
        since: query.since,
        limit,
        cursor: query.cursor,
        now_ms,
    };

    let repository = MonitoringRepository::new(api.store.clone()).with_policy(api.policy.clone());
    let mut page = match repository.teacher_attempts_page(request).await {
        Ok(page) => page,
        Err(error) => return monitoring_error(error, "attempts", started),
    };
    if let Some(room) = room_scope {
        page.attempts
            .retain(|attempt| normalize_exam_room(&attempt.exam_room) == room);
    }

    let (next_since, gap) = match page.completion {
        PageCompletion::Complete => (page.next_since, None),
        PageCompletion::More => (None, None),
        PageCompletion::Gap(reason) => (None, Some(GapBody::from(reason))),
    };

    let body = AttemptsResponse {
        attempts: page.attempts,
        server_now: page.server_now,
        mode: page.mode,
        next_since,
        next_revision: None,
        next_cursor: page.next_cursor,
        gap,
    };

    json_response(StatusCode::OK, &body, "attempts", started)
}

async fn monitoring_handler<A>(
    State(api): State<MonitoringApi<A>>,
    headers: HeaderMap,
    Query(query): Query<LimitQuery>,
) -> Response
where
    A: TeacherAuth + Send + Sync + 'static,
{
    let started = Instant::now();
    let actor = match authorize(api.auth.as_ref(), &headers, "monitoring", started) {
        Ok(actor) => actor,
        Err(response) => return *response,
    };
    let limit = match parse_limit(query.limit.as_deref()) {
        Ok(Some(limit)) => limit,
        Ok(None) => OPEN_ATTEMPT_LIMIT,
        Err(error) => return query_error(error, "monitoring", started),
    };
    let now_ms = api.clock.now_ms();
    let repository = MonitoringRepository::new(api.store.clone()).with_policy(api.policy.clone());

    let active = match repository
        .open_attempts_in_room(now_ms, limit, actor.scoped_room())
        .await
    {
        Ok(active) => active,
        Err(error) => return monitoring_error(error, "monitoring", started),
    };

    let body = MonitoringResponse {
        active,
        server_now: now_ms,
    };
    json_response(StatusCode::OK, &body, "monitoring", started)
}

async fn dashboard_handler<A>(State(api): State<MonitoringApi<A>>, headers: HeaderMap) -> Response
where
    A: TeacherAuth + Send + Sync + 'static,
{
    let started = Instant::now();
    let actor = match authorize(api.auth.as_ref(), &headers, "dashboard", started) {
        Ok(actor) => actor,
        Err(response) => return *response,
    };
    let now_ms = api.clock.now_ms();

    match build_dashboard(&api.store, now_ms, actor.scoped_room(), &api.policy).await {
        Ok(dashboard) => {
            let body = DashboardResponse {
                dashboard,
                server_now: now_ms,
                today: jakarta_day(now_ms).today,
            };
            json_response(StatusCode::OK, &body, "dashboard", started)
        }
        Err(error) => monitoring_error(error, "dashboard", started),
    }
}

// ---------------------------------------------------------------------------
// Authorization and errors
// ---------------------------------------------------------------------------

fn authorize<A>(
    auth: &A,
    headers: &HeaderMap,
    timing_name: &'static str,
    started: Instant,
) -> Result<crate::auth::SessionUser, Box<Response>>
where
    A: TeacherAuth,
{
    match auth.resolve_actor(headers) {
        Ok(actor) => match require_teacher(actor.as_ref()) {
            Ok(user) => Ok(user.clone()),
            Err(denial) => Err(Box::new(json_response(
                StatusCode::from_u16(denial.status).unwrap_or(StatusCode::UNAUTHORIZED),
                &json!({ "message": denial.message }),
                timing_name,
                started,
            ))),
        },
        Err(error) => {
            log_auth_error(&error);
            Err(Box::new(api_error_response(
                ApiError::internal_message(),
                timing_name,
                started,
            )))
        }
    }
}

fn log_auth_error(error: &AuthBackendError) {
    error!(error = %error, "monitoring authorization backend unavailable; failing closed");
}

fn query_error(error: QueryError, timing_name: &'static str, started: Instant) -> Response {
    let body = json!({ "message": error.message(), "code": "invalid-query" });
    json_response(StatusCode::BAD_REQUEST, &body, timing_name, started)
}

fn monitoring_error(
    error: MonitoringError,
    timing_name: &'static str,
    started: Instant,
) -> Response {
    match error {
        MonitoringError::Cursor(cursor) => {
            let body = json!({ "message": cursor.message() });
            json_response(StatusCode::BAD_REQUEST, &body, timing_name, started)
        }
        MonitoringError::Storage(cause) => {
            error!(error = %cause, "monitoring storage read failed");
            api_error_response(ApiError::internal_message(), timing_name, started)
        }
        MonitoringError::Corrupt => {
            error!("monitoring row is corrupt; refusing to serve it");
            api_error_response(ApiError::internal_message(), timing_name, started)
        }
    }
}

fn api_error_response(error: ApiError, timing_name: &'static str, started: Instant) -> Response {
    let mut response = error.into_response();
    apply_common_headers(response.headers_mut(), timing_name, started);
    response
}

fn json_response<T: Serialize>(
    status: StatusCode,
    body: &T,
    timing_name: &'static str,
    started: Instant,
) -> Response {
    let mut response = (status, Json(body)).into_response();
    apply_common_headers(response.headers_mut(), timing_name, started);
    response
}

fn apply_common_headers(headers: &mut HeaderMap, timing_name: &'static str, started: Instant) {
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CACHE_CONTROL_NO_STORE),
    );
    for (name, value) in security_headers() {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            headers.insert(name, value);
        }
    }
    let millis = started.elapsed().as_secs_f64() * 1_000.0;
    if let Ok(value) = HeaderValue::from_str(&format!("{timing_name};dur={millis:.1}")) {
        headers.insert("server-timing", value);
    }
}

// ---------------------------------------------------------------------------
// Attempt responses
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AttemptsResponse {
    attempts: Vec<MonitoringAttempt>,
    server_now: i64,
    mode: PageMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gap: Option<GapBody>,
}

#[derive(Debug, Serialize)]
struct GapBody {
    reason: &'static str,
    message: &'static str,
}

impl From<GapReason> for GapBody {
    fn from(reason: GapReason) -> Self {
        let name = match reason {
            GapReason::WatermarkInFuture => "watermark-in-future",
            GapReason::InsertBelowWatermark => "insert-below-watermark",
        };
        Self {
            reason: name,
            message: reason.message(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct MonitoringResponse {
    active: Vec<MonitoringAttempt>,
    server_now: i64,
}

// ---------------------------------------------------------------------------
// Dashboard response
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DashboardResponse {
    dashboard: DashboardBody,
    server_now: i64,
    today: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DashboardBody {
    stats: DashboardStats,
    attention_attempts: Vec<DashboardAttempt>,
    active_attempts: Vec<DashboardAttempt>,
    exam_progress: Vec<ExamProgress>,
    today_exams: Vec<TodayExam>,
    recent_logs: Vec<DashboardLog>,
    today: String,
    server_now: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DashboardStats {
    active_count: i64,
    finished_today: i64,
    expired_count: i64,
    violations_today: i64,
    completion_rate: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DashboardAttempt {
    id: String,
    exam_id: String,
    subject: String,
    student_name: String,
    nisn: String,
    exam_room: String,
    status: &'static str,
    deadline: i64,
    remaining_seconds: i64,
    strikes: u32,
    violations: u32,
    ended_at: Option<String>,
}

impl From<MonitoringAttempt> for DashboardAttempt {
    fn from(attempt: MonitoringAttempt) -> Self {
        Self {
            id: attempt.id,
            exam_id: attempt.exam_id,
            subject: attempt.subject,
            student_name: attempt.student_name,
            nisn: attempt.nisn,
            exam_room: attempt.exam_room,
            status: attempt.status.as_str(),
            deadline: attempt.deadline,
            remaining_seconds: attempt.remaining_seconds,
            strikes: attempt.strikes,
            violations: attempt.violations,
            ended_at: attempt.ended_at,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExamProgress {
    exam_id: Option<String>,
    subject: String,
    date: Option<String>,
    start_time: Option<String>,
    end_time: Option<String>,
    exam_missing: bool,
    active: i64,
    finished: i64,
    expired: i64,
    total: i64,
    completion_rate: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TodayExam {
    exam_id: String,
    subject: String,
    start_time: String,
    end_time: String,
    duration: u16,
    state: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DashboardLog {
    id: String,
    kind: Option<String>,
    student_name: String,
    nisn: String,
    subject: String,
    violation_type: String,
    timestamp: String,
    created_at: String,
}

impl From<MonitoringLog> for DashboardLog {
    fn from(log: MonitoringLog) -> Self {
        Self {
            id: log.id,
            kind: log.kind,
            student_name: log.student_name,
            nisn: log.nisn,
            subject: log.subject,
            violation_type: log.violation_type,
            timestamp: log.timestamp,
            created_at: log.created_at,
        }
    }
}

async fn build_dashboard(
    store: &Store,
    now_ms: i64,
    room_scope: Option<&str>,
    policy: &PolicyCache,
) -> Result<DashboardBody, MonitoringError> {
    let repository = MonitoringRepository::new(store.clone()).with_policy(policy.clone());
    let counts: DashboardCounts = repository
        .dashboard_counts_in_room(now_ms, room_scope)
        .await?;
    let active = repository
        .dashboard_active_attempts_in_room(now_ms, DASHBOARD_ATTEMPT_LIMIT, room_scope)
        .await?;
    let attention = repository
        .dashboard_attention_attempts_in_room(now_ms, DASHBOARD_ATTEMPT_LIMIT, room_scope)
        .await?;
    let day = jakarta_day(now_ms);
    // The legacy dashboard resolves today's logs before taking its ten newest.
    // Reading the newest thousand overall is equivalent for the ten newest of
    // today and avoids an unbounded page.
    let logs: Vec<MonitoringLog> = repository
        .recent_logs_in_room(1_000, room_scope)
        .await?
        .into_iter()
        .filter(|log| {
            log.created_at.as_str() >= day.start_iso.as_str()
                && log.created_at.as_str() < day.end_iso.as_str()
        })
        .take(DASHBOARD_LOG_LIMIT)
        .collect();

    let exams = ExamRepository::new(store)
        .list()
        .await
        .map_err(|_| MonitoringError::Corrupt)?;

    let progress_rows = dashboard_progress_rows(store, now_ms, room_scope).await?;
    let exam_progress = build_exam_progress(&exams, &progress_rows, &counts.today);
    let today_exams = build_today_exams(&exams, &counts.today, now_ms);

    Ok(DashboardBody {
        stats: DashboardStats {
            active_count: counts.active_count,
            finished_today: counts.finished_today,
            expired_count: counts.expired_count,
            violations_today: counts.violations_today,
            completion_rate: counts.completion_rate,
        },
        attention_attempts: attention.into_iter().map(DashboardAttempt::from).collect(),
        active_attempts: active.into_iter().map(DashboardAttempt::from).collect(),
        exam_progress,
        today_exams,
        recent_logs: logs.into_iter().map(DashboardLog::from).collect(),
        today: counts.today,
        server_now: now_ms,
    })
}

/// Aggregated attempt counts for the dashboard grouping window.
///
/// The window matches the legacy dashboard read: every live attempt plus every
/// attempt changed in the last 24 hours. `active`, `expired`, and `finished`
/// are effective statuses at `now_ms`.
async fn dashboard_progress_rows(
    store: &Store,
    now_ms: i64,
    room_scope: Option<&str>,
) -> Result<Vec<ProgressRow>, MonitoringError> {
    let cutoff = format_utc_iso(now_ms.saturating_sub(DASHBOARD_WINDOW_MS));
    let room = room_scope
        .map(|room| SqlValue::Text(room.to_owned()))
        .unwrap_or(SqlValue::Null);
    let rows = store
        .query(
            "SELECT exam_id, subject, \
                SUM(CASE WHEN status = 'active' AND deadline > ?2 THEN 1 ELSE 0 END) \
                    AS active, \
                SUM(CASE WHEN status = 'expired' \
                          OR (status = 'active' AND deadline <= ?3) THEN 1 ELSE 0 END) \
                    AS expired, \
                SUM(CASE WHEN status = 'finished' THEN 1 ELSE 0 END) AS finished, \
                COUNT(*) AS total \
             FROM attempts \
             WHERE (status = 'active' OR updated_at >= ?4) \
               AND (?1 IS NULL OR exam_room = ?1 \
                    OR (exam_room <> '' \
                        AND CAST(exam_room AS INTEGER) = CAST(?1 AS INTEGER))) \
             GROUP BY exam_id, subject",
            &[
                room,
                SqlValue::Integer(now_ms),
                SqlValue::Integer(now_ms),
                SqlValue::Text(cutoff),
            ],
        )
        .await?;

    rows.iter().map(ProgressRow::from_row).collect()
}

struct ProgressRow {
    exam_id: String,
    subject: String,
    active: i64,
    expired: i64,
    finished: i64,
    total: i64,
}

impl ProgressRow {
    fn from_row(row: &Row) -> Result<Self, MonitoringError> {
        Ok(Self {
            exam_id: text(row, "exam_id")?,
            subject: text(row, "subject")?,
            active: integer(row, "active")?,
            expired: integer(row, "expired")?,
            finished: integer(row, "finished")?,
            total: integer(row, "total")?,
        })
    }
}

fn build_exam_progress(exams: &[Exam], rows: &[ProgressRow], today: &str) -> Vec<ExamProgress> {
    let by_id: BTreeMap<&str, &Exam> = exams.iter().map(|exam| (exam.id.as_str(), exam)).collect();
    let mut groups: BTreeMap<String, ExamProgress> = BTreeMap::new();

    for row in rows {
        if !by_id.contains_key(row.exam_id.as_str()) {
            continue;
        }
        let key = format!("exam:{}", row.exam_id);
        let exam = by_id.get(row.exam_id.as_str());
        let entry = groups.entry(key).or_insert_with(|| ExamProgress {
            exam_id: Some(row.exam_id.clone()),
            subject: exam
                .map(|exam| exam.subject.clone())
                .unwrap_or_else(|| row.subject.clone()),
            date: exam.map(|exam| exam.date.clone()),
            start_time: exam.map(|exam| exam.start_time.clone()),
            end_time: exam.map(|exam| exam.end_time.clone()),
            exam_missing: exam.is_none(),
            active: 0,
            finished: 0,
            expired: 0,
            total: 0,
            completion_rate: 0,
        });
        entry.active += row.active;
        entry.expired += row.expired;
        entry.finished += row.finished;
        entry.total += row.total;
    }

    // The legacy dashboard also groups attempts whose exam row was deleted by
    // snapshot subject, so those rows are keyed by subject rather than dropped.
    for row in rows {
        if by_id.contains_key(row.exam_id.as_str()) {
            continue;
        }
        let key = format!("subject:{}", row.subject);
        let entry = groups.entry(key).or_insert_with(|| ExamProgress {
            exam_id: None,
            subject: row.subject.clone(),
            date: None,
            start_time: None,
            end_time: None,
            exam_missing: true,
            active: 0,
            finished: 0,
            expired: 0,
            total: 0,
            completion_rate: 0,
        });
        entry.active += row.active;
        entry.expired += row.expired;
        entry.finished += row.finished;
        entry.total += row.total;
    }

    for exam in exams {
        if exam.date != today {
            continue;
        }
        groups
            .entry(format!("exam:{}", exam.id))
            .or_insert_with(|| ExamProgress {
                exam_id: Some(exam.id.clone()),
                subject: exam.subject.clone(),
                date: Some(exam.date.clone()),
                start_time: Some(exam.start_time.clone()),
                end_time: Some(exam.end_time.clone()),
                exam_missing: false,
                active: 0,
                finished: 0,
                expired: 0,
                total: 0,
                completion_rate: 0,
            });
    }

    let mut progress: Vec<ExamProgress> = groups
        .into_values()
        .map(|mut group| {
            group.completion_rate = rounded_rate(group.finished, group.total);
            group
        })
        .collect();

    progress.sort_by(|left, right| {
        let left_today = left.date.as_deref() != Some(today);
        let right_today = right.date.as_deref() != Some(today);
        left_today
            .cmp(&right_today)
            .then_with(|| {
                left.start_time
                    .as_deref()
                    .unwrap_or("99:99")
                    .cmp(right.start_time.as_deref().unwrap_or("99:99"))
            })
            .then_with(|| left.subject.cmp(&right.subject))
    });
    progress
}

fn build_today_exams(exams: &[Exam], today: &str, now_ms: i64) -> Vec<TodayExam> {
    let mut today_exams: Vec<TodayExam> = exams
        .iter()
        .filter(|exam| exam.date == today)
        .map(|exam| {
            let schedule = ExamSchedule {
                subject: exam.subject.clone(),
                date: exam.date.clone(),
                start_time: exam.start_time.clone(),
                end_time: exam.end_time.clone(),
                duration_minutes: exam.duration,
            };
            TodayExam {
                exam_id: exam.id.clone(),
                subject: exam.subject.clone(),
                start_time: exam.start_time.clone(),
                end_time: exam.end_time.clone(),
                duration: exam.duration,
                state: schedule.state_at(now_ms).as_str(),
            }
        })
        .collect();
    today_exams.sort_by(|left, right| {
        left.start_time
            .cmp(&right.start_time)
            .then_with(|| left.subject.cmp(&right.subject))
    });
    today_exams
}

fn rounded_rate(finished: i64, total: i64) -> i64 {
    if total <= 0 {
        return 0;
    }
    let numerator = finished.saturating_mul(100);
    (numerator + total / 2) / total
}

fn text(row: &Row, column: &str) -> Result<String, MonitoringError> {
    Ok(row.text(column).ok_or(MonitoringError::Corrupt)?.to_owned())
}

fn integer(row: &Row, column: &str) -> Result<i64, MonitoringError> {
    row.integer(column).ok_or(MonitoringError::Corrupt)
}
