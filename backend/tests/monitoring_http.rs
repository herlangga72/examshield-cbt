//! Task E1: real local HTTP contract tests for the monitoring handlers.
//!
//! The production handlers live in `src/monitoring/handlers.rs`. They are
//! included with `#[path]` because `monitoring/mod.rs`, `lib.rs`, the shared
//! router and `Cargo.toml` are owned by the coordinator. The shim modules below
//! re-export the exact crate modules the handler source refers to via
//! `crate::...`.
//!
//! Every test binds an ephemeral `127.0.0.1` port, serves the real Axum router,
//! and speaks HTTP/1.1 over a TCP socket. Extractors, query decoding, status
//! codes, headers, JSON serialization and the SQL read layer all run for real.
//! Each test uses an isolated local libSQL file. Nothing reads `.env`, connects
//! to Turso, or targets a deployed service.
//!
//! Coverage:
//! - fail-closed signed-session authorization, forged cookies and revocation;
//! - anonymous and unavailable-auth 401/500 behavior;
//! - more than 500 identical timestamps drained through `nextCursor` with no
//!   watermark advancement on any incomplete page;
//! - a detected gap returns no `nextSince`;
//! - invalid query parameters and tampered cursors;
//! - monitoring open ordering and closed projections;
//! - dashboard exact counts, projections, exam progress and today exams.

#![cfg(feature = "test-local")]
#![allow(dead_code)]

pub mod attempts {
    pub mod model {
        pub use examshield_backend::attempts::model::*;
    }
    pub mod teacher_handlers {
        pub use examshield_backend::attempts::teacher_handlers::*;
    }
}

pub mod auth {
    pub use examshield_backend::auth::*;
}

pub mod error {
    pub use examshield_backend::error::*;
}

pub mod exams {
    pub mod repository {
        pub use examshield_backend::exams::repository::*;
    }
    pub mod time {
        pub use examshield_backend::exams::time::*;
    }
}

pub mod monitoring {
    pub mod cursor {
        pub use examshield_backend::monitoring::cursor::*;
    }
    pub mod query {
        pub use examshield_backend::monitoring::query::*;
    }
    pub mod repository {
        pub use examshield_backend::monitoring::repository::*;
    }
    pub mod time {
        pub use examshield_backend::monitoring::time::*;
    }
}

pub mod storage {
    pub use examshield_backend::storage::*;
}

pub mod settings {
    pub use examshield_backend::settings::{PolicyCache, SupervisionPolicy};
}

#[path = "../src/features/monitoring/handlers.rs"]
mod handlers;

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc, Mutex,
    },
};

use axum::Router;
use serde_json::Value;
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use attempts::teacher_handlers::{Clock, SignedSessionTeacherAuth, TeacherAuth};
use auth::{session::SessionSigner, AccountDirectory, AccountRecord, Role};
use examshield_backend::config::SecretString;
use handlers::MonitoringApi;
use monitoring::time::{format_utc_iso, parse_utc_iso};
use storage::{run_embedded_migrations, SqlValue, Store, TransactionMode};

const SESSION_SECRET: &str = "0123456789abcdef0123456789abcdef";
const ACCOUNT_ID: &str = "teacher-1";
const USERNAME: &str = "guru";
const NOW_ISO: &str = "2026-11-15T05:00:00.000Z";
const CREATED_ISO: &str = "2026-11-15T04:00:00.000Z";
const TIMESTAMP: &str = "2026-11-15T04:00:00.000Z";
const SINCE: &str = "2026-11-15T03:59:00.000Z";
const EARLIER_ISO: &str = "2026-11-15T03:00:00.000Z";

fn now_ms() -> i64 {
    parse_utc_iso(NOW_ISO).expect("fixed test clock")
}

fn iso(ms: i64) -> String {
    format_utc_iso(ms)
}

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct SharedDirectory {
    accounts: Arc<Mutex<HashMap<String, AccountRecord>>>,
}

impl SharedDirectory {
    fn new(account: AccountRecord) -> Self {
        let mut accounts = HashMap::new();
        accounts.insert(account.id.clone(), account);
        Self {
            accounts: Arc::new(Mutex::new(accounts)),
        }
    }

    fn update(&self, id: &str, mutate: impl FnOnce(&mut AccountRecord)) {
        let mut accounts = self.accounts.lock().expect("directory lock");
        let account = accounts.get_mut(id).expect("seeded account");
        mutate(account);
    }
}

impl AccountDirectory for SharedDirectory {
    type Error = std::io::Error;

    fn find_by_username(&self, username: &str) -> Result<Option<AccountRecord>, Self::Error> {
        let accounts = self
            .accounts
            .lock()
            .map_err(|_| std::io::Error::other("lock"))?;
        Ok(accounts
            .values()
            .find(|account| account.username == username)
            .cloned())
    }

    fn find_by_id(&self, id: &str) -> Result<Option<AccountRecord>, Self::Error> {
        let accounts = self
            .accounts
            .lock()
            .map_err(|_| std::io::Error::other("lock"))?;
        Ok(accounts.get(id).cloned())
    }
}

#[derive(Debug)]
struct FixedClock {
    now: AtomicI64,
}

impl FixedClock {
    fn new(now: i64) -> Self {
        Self {
            now: AtomicI64::new(now),
        }
    }
}

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct FailingAuth;

impl TeacherAuth for FailingAuth {
    fn resolve_actor(
        &self,
        _headers: &axum::http::HeaderMap,
    ) -> Result<Option<auth::SessionUser>, attempts::teacher_handlers::AuthBackendError> {
        Err(attempts::teacher_handlers::AuthBackendError::unavailable())
    }
}

struct Fixture {
    _dir: TempDir,
    db_path: PathBuf,
    store: Store,
    directory: SharedDirectory,
    signer: SessionSigner,
    account: AccountRecord,
    clock: Arc<FixedClock>,
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let db_path = dir.path().join("monitoring-http.db");
        let store = Store::open_local(&db_path)
            .await
            .expect("open isolated local database");
        run_embedded_migrations(&store)
            .await
            .expect("apply committed migrations");
        let account = AccountRecord {
            id: ACCOUNT_ID.to_owned(),
            username: USERNAME.to_owned(),
            role: Role::Teacher,
            assigned_room: String::new(),
            active: true,
            session_version: 0,
            password_hash: String::new(),
        };
        Self {
            _dir: dir,
            db_path,
            store,
            directory: SharedDirectory::new(account.clone()),
            signer: SessionSigner::new(SecretString::new(SESSION_SECRET)).expect("signer"),
            account,
            clock: Arc::new(FixedClock::new(now_ms())),
        }
    }

    fn app(&self) -> Router {
        let auth = SignedSessionTeacherAuth::new(
            self.signer.clone(),
            Arc::new(self.directory.clone()),
            now_ms,
        );
        MonitoringApi::new(self.store.clone(), auth, self.clock.clone()).router()
    }

    fn app_with_failing_auth(&self) -> Router {
        MonitoringApi::new(self.store.clone(), FailingAuth, self.clock.clone()).router()
    }

    fn cookie(&self) -> String {
        let token = self
            .signer
            .sign(&self.account, now_ms())
            .expect("sign session");
        format!("__session={token}")
    }

    fn with_room(mut self, room: &str) -> Self {
        self.account.assigned_room = room.to_owned();
        self.directory.update(ACCOUNT_ID, |account| {
            account.assigned_room = room.to_owned();
        });
        self
    }

    async fn independent_store(&self) -> Store {
        Store::open_local(&self.db_path)
            .await
            .expect("open independent local connection")
    }

    async fn insert_attempt(&self, seed: SeedAttempt) {
        insert_attempt_in(&self.store, seed).await;
    }

    async fn insert_log(&self, id: &str, kind: &str, created_at: &str) {
        self.insert_log_for_attempt(id, kind, created_at, "attempt-1")
            .await;
    }

    async fn insert_log_for_attempt(
        &self,
        id: &str,
        kind: &str,
        created_at: &str,
        attempt_id: &str,
    ) {
        self.store
            .execute(
                "INSERT INTO logs (\
                    id, attempt_id, kind, reason, total_violations, student_name, nisn, \
                    subject, \"timestamp\", created_at, exam_room\
                 ) VALUES (?, ?, ?, 'Alasan', 1, 'Siti Aminah', 'nisn-1', \
                           'Matematika', '15/11/2026, 12.00.00', ?, \
                           COALESCE((\
                               SELECT CASE WHEN a.exam_room = '' THEN '' \
                                           ELSE CAST(CAST(a.exam_room AS INTEGER) AS TEXT) END \
                                 FROM attempts a WHERE a.id = ?\
                           ), ''))",
                &[
                    SqlValue::Text(id.to_owned()),
                    SqlValue::Text(attempt_id.to_owned()),
                    SqlValue::Text(kind.to_owned()),
                    SqlValue::Text(created_at.to_owned()),
                    SqlValue::Text(attempt_id.to_owned()),
                ],
            )
            .await
            .expect("insert log");
    }

    async fn insert_exam(&self, id: &str, date: &str, start_time: &str, end_time: &str) {
        self.store
            .execute(
                "INSERT INTO exams (\
                    id, subject, date, start_time, end_time, duration, pin, url, uses_global_url\
                 ) VALUES (?, 'Matematika', ?, ?, ?, 60, '1234', '', 1)",
                &[
                    SqlValue::Text(id.to_owned()),
                    SqlValue::Text(date.to_owned()),
                    SqlValue::Text(start_time.to_owned()),
                    SqlValue::Text(end_time.to_owned()),
                ],
            )
            .await
            .expect("insert exam");
    }
}

struct SeedAttempt {
    id: String,
    exam_room: String,
    status: String,
    deadline: i64,
    violations: i64,
    strikes: i64,
    ended_at: Option<String>,
    created_at: String,
    updated_at: String,
    exam_id: String,
    subject: String,
}

impl SeedAttempt {
    fn new(id: impl Into<String>, status: impl Into<String>, deadline: i64) -> Self {
        Self {
            id: id.into(),
            exam_room: String::new(),
            status: status.into(),
            deadline,
            violations: 0,
            strikes: 0,
            ended_at: None,
            created_at: CREATED_ISO.to_owned(),
            updated_at: TIMESTAMP.to_owned(),
            exam_id: "exam-1".to_owned(),
            subject: "Matematika".to_owned(),
        }
    }

    fn ended(mut self, ended_at: impl Into<String>) -> Self {
        self.ended_at = Some(ended_at.into());
        self
    }

    fn strikes(mut self, strikes: i64) -> Self {
        self.strikes = strikes;
        self
    }

    fn violations(mut self, violations: i64) -> Self {
        self.violations = violations;
        self
    }

    fn exam(mut self, exam_id: impl Into<String>) -> Self {
        self.exam_id = exam_id.into();
        self
    }

    fn room(mut self, exam_room: impl Into<String>) -> Self {
        self.exam_room = exam_room.into();
        self
    }
}

async fn insert_attempt_in(store: &Store, seed: SeedAttempt) {
    store
        .execute(
            "INSERT INTO attempts (\
                id, exam_id, subject, student_name, nisn, client_id, exam_room, status, started_at, \
                deadline, violations, strikes, unlock_count, resume_count, extension_count, \
                extended_ms, last_resume_at, ended_at, exit_reason, created_at, updated_at\
             ) VALUES (?, ?, ?, 'Siti Aminah', ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, 0, 0, ?, ?, NULL, ?, ?)",
            &[
                SqlValue::Text(seed.id.clone()),
                SqlValue::Text(seed.exam_id.clone()),
                SqlValue::Text(seed.subject.clone()),
                SqlValue::Text(format!("nisn-{}", seed.id)),
                SqlValue::Text(format!("device-{}", seed.id)),
                SqlValue::Text(seed.exam_room.clone()),
                SqlValue::Text(seed.status.clone()),
                SqlValue::Text(seed.created_at.to_owned()),
                SqlValue::Integer(seed.deadline),
                SqlValue::Integer(seed.violations),
                SqlValue::Integer(seed.strikes),
                SqlValue::Text(seed.created_at.to_owned()),
                seed.ended_at
                    .clone()
                    .map(SqlValue::Text)
                    .unwrap_or(SqlValue::Null),
                SqlValue::Text(seed.created_at.clone()),
                SqlValue::Text(seed.updated_at.to_owned()),
            ],
        )
        .await
        .expect("insert attempt");
}

// ---------------------------------------------------------------------------
// Real local HTTP client
// ---------------------------------------------------------------------------

struct TestServer {
    addr: SocketAddr,
    handle: tokio::task::JoinHandle<()>,
}

impl TestServer {
    async fn spawn(app: Router) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral local port");
        let addr = listener.local_addr().expect("local address");
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve test router");
        });
        Self { addr, handle }
    }

    async fn get(&self, path: &str, cookie: Option<&str>) -> HttpResponse {
        get(self.addr, path, cookie).await
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[derive(Debug)]
struct HttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|error| {
            panic!(
                "expected JSON ({}): body={}",
                error,
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

async fn get(addr: SocketAddr, path: &str, cookie: Option<&str>) -> HttpResponse {
    let mut stream = TcpStream::connect(addr)
        .await
        .expect("connect local server");
    let mut request = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    if let Some(cookie) = cookie {
        request.push_str(&format!("Cookie: {cookie}\r\n"));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.expect("read response");

    let split = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("HTTP header terminator");
    let head = String::from_utf8_lossy(&bytes[..split]);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .expect("status line");
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let raw_body = &bytes[split + 4..];
    let body = if headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        decode_chunked(raw_body)
    } else {
        raw_body.to_vec()
    };
    HttpResponse {
        status,
        headers,
        body,
    }
}

fn decode_chunked(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while let Some(line_end) = rest.windows(2).position(|window| window == b"\r\n") {
        let size_text = String::from_utf8_lossy(&rest[..line_end]);
        let size = usize::from_str_radix(size_text.trim(), 16).unwrap_or(0);
        rest = &rest[line_end + 2..];
        if size == 0 {
            break;
        }
        if rest.len() < size + 2 {
            out.extend_from_slice(rest);
            break;
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
    out
}

// ---------------------------------------------------------------------------
// Authorization
// ---------------------------------------------------------------------------

#[tokio::test]
async fn monitoring_endpoints_fail_closed_and_reject_revoked_sessions() {
    let fixture = Fixture::new().await;
    fixture
        .insert_attempt(SeedAttempt::new("active", "active", now_ms() + 3_600_000))
        .await;
    let server = TestServer::spawn(fixture.app()).await;

    for path in [
        "/api/attempts",
        "/api/teacher/monitoring",
        "/api/teacher/dashboard",
    ] {
        let response = server.get(path, None).await;
        assert_eq!(response.status, 401, "anonymous {path}");
        assert_eq!(
            response.json()["message"],
            "Akses guru diperlukan.",
            "legacy denial shape for {path}"
        );
    }

    let cookie = fixture.cookie();
    for path in [
        "/api/attempts",
        "/api/teacher/monitoring",
        "/api/teacher/dashboard",
    ] {
        let response = server.get(path, Some(&cookie)).await;
        assert_eq!(response.status, 200, "authorized {path}");
    }

    let token = cookie.trim_start_matches("__session=");
    let forged = format!("__session={}forged", &token[..token.len() - 8]);
    let response = server.get("/api/attempts", Some(forged.as_str())).await;
    assert_eq!(response.status, 401, "forged signature must fail closed");

    fixture
        .directory
        .update(ACCOUNT_ID, |account| account.session_version += 1);
    let response = server.get("/api/attempts", Some(&cookie)).await;
    assert_eq!(response.status, 401, "revoked session must fail closed");

    fixture.directory.update(ACCOUNT_ID, |account| {
        account.session_version = 0;
        account.active = false;
    });
    let response = server.get("/api/attempts", Some(&cookie)).await;
    assert_eq!(response.status, 401, "disabled account must fail closed");
}

#[tokio::test]
async fn unavailable_authorization_backend_returns_a_sanitized_500() {
    let fixture = Fixture::new().await;
    let server = TestServer::spawn(fixture.app_with_failing_auth()).await;
    let response = server.get("/api/attempts", None).await;
    assert_eq!(response.status, 500);
    let body = response.json();
    assert_eq!(body["message"], "Internal server error");
    assert_eq!(body["code"], "internal_error");
    assert!(!response.text().contains("synthetic"));
}

// ---------------------------------------------------------------------------
// Pagination and watermarks
// ---------------------------------------------------------------------------

#[tokio::test]
async fn more_than_five_hundred_rows_with_identical_timestamps_page_without_watermark() {
    let fixture = Fixture::new().await;
    let transaction = fixture
        .store
        .begin(TransactionMode::Immediate)
        .await
        .expect("begin bulk seed");
    for index in 0..1_205 {
        transaction
            .execute(
                "INSERT INTO attempts (\
                    id, exam_id, subject, student_name, nisn, client_id, status, started_at, \
                    deadline, violations, strikes, unlock_count, resume_count, extension_count, \
                    extended_ms, last_resume_at, created_at, updated_at\
                 ) VALUES (?, 'exam-1', 'Matematika', 'Siti Aminah', ?, ?, 'active', ?, ?, 0, 0, \
                           0, 0, 0, 0, ?, ?, ?)",
                &[
                    SqlValue::Text(format!("delta-{index:04}")),
                    SqlValue::Text(format!("nisn-{index:04}")),
                    SqlValue::Text(format!("device-{index:04}")),
                    SqlValue::Text(TIMESTAMP.to_owned()),
                    SqlValue::Integer(now_ms() + 3_600_000 + i64::from(index)),
                    SqlValue::Text(CREATED_ISO.to_owned()),
                    SqlValue::Text(CREATED_ISO.to_owned()),
                    SqlValue::Text(TIMESTAMP.to_owned()),
                ],
            )
            .await
            .expect("insert bulk attempt");
    }
    transaction.commit().await.expect("commit bulk seed");
    let server = TestServer::spawn(fixture.app()).await;
    let cookie = fixture.cookie();

    let mut path = format!("/api/attempts?since={}&limit=100", url_encode(SINCE));
    let mut ids = Vec::new();
    let mut page_count = 0;
    loop {
        page_count += 1;
        assert!(page_count <= 30, "pagination did not terminate");
        let response = server.get(&path, Some(&cookie)).await;
        assert_eq!(response.status, 200, "page {page_count}");
        let body = response.json();
        assert_eq!(body["mode"], "delta");
        assert_eq!(body["serverNow"], now_ms());
        assert!(
            response
                .header("server-timing")
                .is_some_and(|value| value.starts_with("attempts;dur=")),
            "attempts must expose Server-Timing"
        );
        for attempt in body["attempts"].as_array().expect("attempts array") {
            assert!(attempt.get("clientId").is_none(), "closed projection");
            ids.push(attempt["id"].as_str().expect("id").to_owned());
        }

        match body.get("nextCursor").and_then(Value::as_str) {
            Some(cursor) => {
                assert!(
                    body.get("nextSince").is_none(),
                    "an incomplete page must not advance the watermark"
                );
                assert!(body.get("gap").is_none());
                assert!(ids.len() <= page_count * 100);
                path = format!("/api/attempts?cursor={}", url_encode(cursor));
            }
            None => {
                assert_eq!(body["nextSince"], TIMESTAMP);
                assert!(body.get("gap").is_none());
                break;
            }
        }
    }

    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 1_205);
    assert_eq!(ids.first().map(String::as_str), Some("delta-0000"));
    assert_eq!(ids.last().map(String::as_str), Some("delta-1204"));
    assert!(page_count >= 13, "expected at least 13 pages");
}

#[tokio::test]
async fn a_consistency_gap_never_returns_a_next_watermark() {
    let fixture = Fixture::new().await;
    let future = iso(now_ms() + 60_000);
    fixture
        .insert_attempt(SeedAttempt {
            id: "future".to_owned(),
            exam_room: String::new(),
            status: "active".to_owned(),
            deadline: now_ms() + 3_600_000,
            violations: 0,
            strikes: 0,
            ended_at: None,
            created_at: future.clone(),
            updated_at: future,
            exam_id: "exam-1".to_owned(),
            subject: "Matematika".to_owned(),
        })
        .await;
    let server = TestServer::spawn(fixture.app()).await;

    let response = server
        .get(
            &format!("/api/attempts?since={}", url_encode(SINCE)),
            Some(&fixture.cookie()),
        )
        .await;
    assert_eq!(response.status, 200);
    let body = response.json();
    assert_eq!(body["gap"]["reason"], "watermark-in-future");
    assert!(body.get("nextSince").is_none(), "a gap must not advance");
    assert!(body.get("nextCursor").is_none());
}

// ---------------------------------------------------------------------------
// Monotonic revision feed
// ---------------------------------------------------------------------------

#[tokio::test]
async fn revision_delta_delivers_a_regressed_wall_clock_update_over_http() {
    let fixture = Fixture::new().await;
    fixture
        .insert_attempt(SeedAttempt::new(
            "regressed-http",
            "active",
            now_ms() + 3_600_000,
        ))
        .await;
    let server = TestServer::spawn(fixture.app()).await;
    let cookie = fixture.cookie();

    let snapshot = server
        .get("/api/attempts?revisionFull=1&status=active", Some(&cookie))
        .await;
    assert_eq!(snapshot.status, 200);
    let snapshot = snapshot.json();
    assert_eq!(snapshot["mode"], "full");
    assert_eq!(snapshot["nextRevision"], 1);
    assert!(snapshot.get("nextSince").is_none());
    assert_eq!(snapshot["attempts"].as_array().map(Vec::len), Some(1));

    // The host clock moves backwards before the next accepted mutation.
    fixture
        .store
        .execute(
            "UPDATE attempts SET violations = 4, updated_at = ? WHERE id = 'regressed-http'",
            &[SqlValue::Text(EARLIER_ISO.to_owned())],
        )
        .await
        .expect("regressed update");

    // The legacy wall-clock feed cannot see a clock that moved backwards.
    let legacy = server
        .get(
            &format!(
                "/api/attempts?since={}&status=active",
                url_encode(TIMESTAMP)
            ),
            Some(&cookie),
        )
        .await;
    assert_eq!(legacy.status, 200);
    assert!(
        legacy.json()["attempts"]
            .as_array()
            .expect("attempts")
            .is_empty(),
        "the legacy delta must retain its documented limitation"
    );

    let delta = server
        .get("/api/attempts?revision=1&status=active", Some(&cookie))
        .await;
    assert_eq!(delta.status, 200);
    let delta = delta.json();
    assert_eq!(delta["mode"], "delta");
    assert_eq!(delta["nextRevision"], 2);
    assert!(delta.get("nextSince").is_none());
    let attempts = delta["attempts"].as_array().expect("attempts");
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0]["id"], "regressed-http");
    assert_eq!(attempts[0]["violations"], 4);
    assert_eq!(attempts[0]["updatedAt"], EARLIER_ISO);
}

#[tokio::test]
async fn revision_snapshot_pages_without_a_watermark_until_the_bound_is_drained() {
    let fixture = Fixture::new().await;
    for index in 0..12 {
        fixture
            .insert_attempt(SeedAttempt::new(
                format!("revision-page-{index:02}"),
                "active",
                now_ms() + 3_600_000 + index,
            ))
            .await;
    }
    let server = TestServer::spawn(fixture.app()).await;
    let cookie = fixture.cookie();

    let mut path = "/api/attempts?revisionFull=1&limit=5&status=active".to_owned();
    let mut ids = Vec::new();
    let mut pages = 0;
    loop {
        pages += 1;
        assert!(pages <= 10, "revision pagination did not terminate");
        let response = server.get(&path, Some(&cookie)).await;
        assert_eq!(response.status, 200, "page {pages}");
        let body = response.json();
        for attempt in body["attempts"].as_array().expect("attempts") {
            ids.push(attempt["id"].as_str().expect("id").to_owned());
        }
        match body.get("nextCursor").and_then(Value::as_str) {
            Some(cursor) => {
                assert!(
                    body.get("nextRevision").is_none(),
                    "an incomplete revision page must not advance the watermark"
                );
                path = format!("/api/attempts?cursor={}", url_encode(cursor));
            }
            None => {
                assert!(body.get("gap").is_none());
                assert_eq!(body["nextRevision"], 12);
                break;
            }
        }
    }

    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 12);
    assert!(pages >= 3);
}

#[tokio::test]
async fn revision_delta_reports_finished_rows_and_attempt_deletion_is_rejected() {
    let fixture = Fixture::new().await;
    fixture
        .insert_attempt(SeedAttempt::new(
            "removable",
            "active",
            now_ms() + 3_600_000,
        ))
        .await;
    let server = TestServer::spawn(fixture.app()).await;
    let cookie = fixture.cookie();

    let snapshot = server
        .get("/api/attempts?revisionFull=1&status=active", Some(&cookie))
        .await;
    assert_eq!(snapshot.status, 200);
    assert_eq!(snapshot.json()["nextRevision"], 1);

    fixture
        .store
        .execute(
            "UPDATE attempts SET status = 'finished', ended_at = ?, exit_reason = 'Selesai', \
             updated_at = ? WHERE id = 'removable'",
            &[
                SqlValue::Text(EARLIER_ISO.to_owned()),
                SqlValue::Text(EARLIER_ISO.to_owned()),
            ],
        )
        .await
        .expect("finish attempt");

    let delta = server.get("/api/attempts?revision=1", Some(&cookie)).await;
    assert_eq!(delta.status, 200);
    let delta = delta.json();
    assert_eq!(delta["nextRevision"], 2);
    let attempts = delta["attempts"].as_array().expect("attempts");
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0]["id"], "removable");
    assert_eq!(attempts[0]["status"], "finished");
    assert_eq!(attempts[0]["endedAt"], EARLIER_ISO);

    // A hard delete would remove the row without a revision tombstone, so the
    // migration rejects it. Clients therefore see a terminal status instead.
    let deleted = fixture
        .store
        .execute(
            "DELETE FROM attempts WHERE id = 'removable'",
            &[SqlValue::Text("removable".to_owned())],
        )
        .await;
    assert!(deleted.is_err(), "attempt deletion must be rejected");

    let after = server.get("/api/attempts?revision=2", Some(&cookie)).await;
    assert_eq!(after.status, 200);
    let after = after.json();
    assert!(after["attempts"].as_array().expect("attempts").is_empty());
    assert_eq!(after["nextRevision"], 2);
}

#[tokio::test]
async fn revision_parameters_are_validated_before_serving() {
    let fixture = Fixture::new().await;
    let server = TestServer::spawn(fixture.app()).await;
    let cookie = fixture.cookie();

    for path in [
        "/api/attempts?revision=-1",
        "/api/attempts?revision=abc",
        "/api/attempts?revisionFull=maybe",
        "/api/attempts?revisionFull=1&revision=1",
    ] {
        let response = server.get(path, Some(&cookie)).await;
        assert_eq!(response.status, 400, "{path}");
        assert_eq!(
            response.json()["message"],
            "Parameter revision harus berupa angka non-negatif.",
            "{path}"
        );
    }

    let response = server
        .get("/api/attempts?revisionFull=1&status=open", Some(&cookie))
        .await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["message"], "Parameter status tidak valid.");
}

// ---------------------------------------------------------------------------
// Parameter validation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn invalid_parameters_and_tampered_cursors_are_rejected() {
    let fixture = Fixture::new().await;
    let server = TestServer::spawn(fixture.app()).await;
    let cookie = fixture.cookie();

    let response = server
        .get("/api/attempts?status=bogus", Some(&cookie))
        .await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["message"], "Parameter status tidak valid.");

    let response = server
        .get("/api/attempts?cursor=not-a-cursor", Some(&cookie))
        .await;
    assert_eq!(response.status, 400);
    assert_eq!(response.json()["message"], "Cursor tidak valid.");

    let response = server
        .get("/api/teacher/monitoring?limit=abc", Some(&cookie))
        .await;
    assert_eq!(response.status, 400);
    assert_eq!(
        response.json()["message"],
        "Parameter limit harus berupa angka antara 1 dan 500."
    );

    let response = server.get("/api/attempts?limit=9999", Some(&cookie)).await;
    assert_eq!(response.status, 200, "finite limits clamp to 500");

    // Authentication is checked before query validation.
    let response = server.get("/api/attempts?status=bogus", None).await;
    assert_eq!(response.status, 401);
}

// ---------------------------------------------------------------------------
// Monitoring projection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn monitoring_returns_open_attempts_in_deadline_order_with_closed_fields() {
    let fixture = Fixture::new().await;
    fixture
        .insert_attempt(SeedAttempt::new(
            "active-late",
            "active",
            now_ms() + 900_000,
        ))
        .await;
    fixture
        .insert_attempt(SeedAttempt::new(
            "active-early",
            "active",
            now_ms() + 100_000,
        ))
        .await;
    fixture
        .insert_attempt(
            SeedAttempt::new("expired-recent", "expired", now_ms() - 60_000)
                .ended(iso(now_ms() - 60_000)),
        )
        .await;
    fixture
        .insert_attempt(
            SeedAttempt::new("expired-old", "expired", now_ms() - 13 * 3_600_000)
                .ended(iso(now_ms() - 13 * 3_600_000)),
        )
        .await;
    fixture
        .insert_attempt(
            SeedAttempt::new("finished", "finished", now_ms() + 200_000)
                .ended(iso(now_ms() - 10_000)),
        )
        .await;

    let server = TestServer::spawn(fixture.app()).await;
    let response = server
        .get("/api/teacher/monitoring", Some(&fixture.cookie()))
        .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(response.header("x-frame-options"), Some("DENY"));
    assert!(response
        .header("server-timing")
        .is_some_and(|value| value.starts_with("monitoring;dur=")));

    let body = response.json();
    assert_eq!(body["serverNow"], now_ms());
    let ids: Vec<&str> = body["active"]
        .as_array()
        .expect("active array")
        .iter()
        .map(|attempt| attempt["id"].as_str().expect("id"))
        .collect();
    assert_eq!(
        ids,
        vec!["expired-recent", "active-early", "active-late"],
        "open list must be ordered by ascending deadline"
    );
    assert_eq!(body["active"][0]["status"], "expired");

    let expected = [
        "id",
        "examId",
        "subject",
        "studentName",
        "nisn",
        "status",
        "deadline",
        "remainingSeconds",
        "violations",
        "strikes",
        "unlockCount",
        "extensionCount",
        "endedAt",
        "exitReason",
        "startedAt",
        "createdAt",
        "updatedAt",
        "resumeCount",
        "extendedMs",
        "lastExtendedAt",
        "lastExtensionReason",
        "locked",
        "unlockCode",
        "lastViolationAt",
        "lastViolationReason",
        "examRoom",
    ];
    let attempt = body["active"][0].as_object().expect("attempt object");
    assert_eq!(attempt.len(), expected.len());
    for key in expected {
        assert!(attempt.contains_key(key), "missing closed field {key}");
    }
    assert!(!attempt.contains_key("clientId"));
    assert!(!attempt.contains_key("pin"));
}

// ---------------------------------------------------------------------------
// Dashboard
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dashboard_returns_exact_counts_and_closed_projections() {
    let fixture = Fixture::new().await;
    fixture
        .insert_exam("exam-today", "2026-11-15", "08:00", "10:00")
        .await;

    for index in 0..7 {
        fixture
            .insert_attempt(
                SeedAttempt::new(
                    format!("active-{index:02}"),
                    "active",
                    now_ms() + 3_600_000 + index,
                )
                .exam("exam-today"),
            )
            .await;
    }
    for index in 0..3 {
        fixture
            .insert_attempt(
                SeedAttempt::new(
                    format!("expired-{index:02}"),
                    "expired",
                    now_ms() - 1_800_000,
                )
                .ended(iso(now_ms() - 1_800_000))
                .exam("exam-today"),
            )
            .await;
    }
    for index in 0..5 {
        fixture
            .insert_attempt(
                SeedAttempt::new(
                    format!("past-deadline-{index:02}"),
                    "active",
                    now_ms() - 3_600_000,
                )
                .exam("exam-today"),
            )
            .await;
    }
    fixture
        .insert_attempt(
            SeedAttempt::new("attention", "active", now_ms() + 60_000)
                .strikes(2)
                .violations(3)
                .exam("exam-today"),
        )
        .await;
    fixture.insert_log("log-1", "violation", CREATED_ISO).await;
    fixture.insert_log("log-2", "violation", CREATED_ISO).await;
    fixture.insert_log("log-3", "violation", CREATED_ISO).await;
    fixture.insert_log("log-4", "unlock", CREATED_ISO).await;

    let server = TestServer::spawn(fixture.app()).await;
    let response = server
        .get("/api/teacher/dashboard", Some(&fixture.cookie()))
        .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert!(response
        .header("server-timing")
        .is_some_and(|value| value.starts_with("dashboard;dur=")));

    let body = response.json();
    assert_eq!(body["serverNow"], now_ms());
    assert_eq!(body["today"], "2026-11-15");
    let stats = body["dashboard"]["stats"].as_object().expect("stats");
    assert_eq!(stats.len(), 5, "stats projection is closed");
    assert_eq!(stats["activeCount"], 8);
    assert_eq!(stats["finishedToday"], 0);
    assert_eq!(stats["expiredCount"], 8);
    assert_eq!(stats["violationsToday"], 3);
    assert_eq!(stats["completionRate"], 0);
    assert_eq!(body["dashboard"]["today"], "2026-11-15");
    assert_eq!(body["dashboard"]["serverNow"], now_ms());

    let active = body["dashboard"]["activeAttempts"]
        .as_array()
        .expect("activeAttempts");
    assert_eq!(active.len(), 8);
    assert_eq!(active[0]["id"], "attention", "shortest deadline first");
    let active_keys = active[0].as_object().expect("dashboard attempt");
    assert_eq!(
        active_keys.len(),
        12,
        "dashboard attempt projection is closed"
    );
    assert!(active_keys.contains_key("examRoom"));
    assert!(!active_keys.contains_key("clientId"));
    assert!(!active_keys.contains_key("unlockCode"));

    let attention = body["dashboard"]["attentionAttempts"]
        .as_array()
        .expect("attentionAttempts");
    assert_eq!(attention[0]["id"], "attention");

    let logs = body["dashboard"]["recentLogs"]
        .as_array()
        .expect("recentLogs");
    assert_eq!(logs.len(), 4, "recent logs are the newest bounded window");
    assert!(!logs[0].as_object().expect("log").contains_key("attemptId"));

    let progress = body["dashboard"]["examProgress"]
        .as_array()
        .expect("examProgress");
    let group = progress
        .iter()
        .find(|group| group["examId"] == "exam-today")
        .expect("exam progress group");
    assert_eq!(group["total"], 16);
    assert_eq!(group["active"], 8);
    assert_eq!(group["expired"], 8);
    assert_eq!(group["finished"], 0);

    let today_exams = body["dashboard"]["todayExams"]
        .as_array()
        .expect("todayExams");
    assert_eq!(today_exams.len(), 1);
    assert_eq!(today_exams[0]["examId"], "exam-today");
    assert_eq!(today_exams[0]["state"], "finished");
    assert!(!today_exams[0]
        .as_object()
        .expect("exam")
        .contains_key("pin"));
}

#[tokio::test]
async fn dashboard_scopes_counts_progress_and_logs_to_the_teacher_room() {
    let fixture = Fixture::new().await.with_room("7");
    fixture
        .insert_attempt(SeedAttempt::new("room-7", "active", now_ms() + 60_000).room("7"))
        .await;
    fixture
        .insert_attempt(
            SeedAttempt::new("room-8", "active", now_ms() + 60_000)
                .room("8")
                .violations(3),
        )
        .await;
    fixture
        .insert_log_for_attempt("log-room-7", "violation", CREATED_ISO, "room-7")
        .await;
    fixture
        .insert_log_for_attempt("log-room-8", "violation", CREATED_ISO, "room-8")
        .await;

    let server = TestServer::spawn(fixture.app()).await;
    let response = server
        .get("/api/teacher/dashboard", Some(&fixture.cookie()))
        .await;
    assert_eq!(response.status, 200);

    let body = response.json();
    assert_eq!(body["dashboard"]["stats"]["activeCount"], 1);
    assert_eq!(body["dashboard"]["stats"]["violationsToday"], 1);
    let active = body["dashboard"]["activeAttempts"]
        .as_array()
        .expect("activeAttempts");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0]["id"], "room-7");
    let logs = body["dashboard"]["recentLogs"]
        .as_array()
        .expect("recentLogs");
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0]["id"], "log-room-7");
    let progress = body["dashboard"]["examProgress"]
        .as_array()
        .expect("examProgress");
    assert_eq!(progress.len(), 1);
    assert_eq!(progress[0]["total"], 1);
}

fn url_encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}
