//! Task D1: real HTTP behavior for the standalone exam API handlers.
//!
//! The handler module is included with `#[path]` because `exams/mod.rs` and the
//! shared router are owned by other tasks. Every test drives an Axum router with
//! `tower::ServiceExt::oneshot`, so request extraction, status codes, headers,
//! JSON serialization, and the repository all run for real.
//!
//! Only an isolated local libSQL database is used. No `.env` file, Turso
//! database, deployed service, or production credential is touched.

#![cfg(feature = "test-local")]

mod auth {
    pub use examshield_backend::auth::*;
}

mod storage {
    pub use examshield_backend::storage::*;
}

mod exams {
    pub mod repository {
        pub use examshield_backend::exams::repository::*;
    }
}

#[allow(dead_code)]
#[path = "../src/features/exams/handlers.rs"]
mod handlers;

use std::{collections::HashMap, sync::Arc};

use axum::{
    body::Body,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

use auth::{session::SessionSigner, AccountDirectory, AccountRecord, Role, SessionUser};
use exams::repository::{ExamRepository, NewExam};
use examshield_backend::{
    config::SecretString,
    storage::{migrate::run_embedded_migrations, Store},
};
use handlers::{AuthBackendError, DenyAllAuth, ExamApi, ExamAuth, SignedSessionAuth};

struct Fixture {
    _dir: TempDir,
    store: Store,
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let store = Store::open_local(dir.path().join("exams-http.db"))
            .await
            .expect("open isolated local database");
        run_embedded_migrations(&store)
            .await
            .expect("apply committed migrations");
        Self { _dir: dir, store }
    }

    fn api<A>(&self, auth: A, global_form_url: &str) -> Router
    where
        A: ExamAuth + 'static,
    {
        ExamApi::new(self.store.clone(), auth, global_form_url).router()
    }

    fn repository(&self) -> ExamRepository<'_> {
        ExamRepository::new(&self.store)
    }
}

fn session_user(id: &str, username: &str, role: Role) -> SessionUser {
    SessionUser {
        id: id.to_owned(),
        username: username.to_owned(),
        role,
        assigned_room: String::new(),
    }
}

/// Test-only authorization adapter.
///
/// It trusts a test header, which production code must never do. The handler
/// itself only sees the [`ExamAuth`] result and always applies
/// `require_teacher` before mutations.
struct HeaderAuth;

impl ExamAuth for HeaderAuth {
    fn resolve_actor(&self, headers: &HeaderMap) -> Result<Option<SessionUser>, AuthBackendError> {
        match headers
            .get("x-test-role")
            .and_then(|value| value.to_str().ok())
        {
            Some("teacher") => Ok(Some(session_user("teacher-1", "guru", Role::Teacher))),
            Some("superadmin") => Ok(Some(session_user("admin-1", "admin", Role::Superadmin))),
            Some("backend-error") => Err(AuthBackendError::unavailable()),
            _ => Ok(None),
        }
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
    type Error = std::convert::Infallible;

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

fn account(id: &str, username: &str, role: Role, session_version: i64) -> AccountRecord {
    AccountRecord {
        id: id.to_owned(),
        username: username.to_owned(),
        role,
        assigned_room: String::new(),
        active: true,
        session_version,
        password_hash: String::new(),
    }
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

const PUBLIC_KEYS: [&str; 7] = [
    "date",
    "duration",
    "endTime",
    "hasForm",
    "id",
    "startTime",
    "subject",
];

async fn insert_exam(
    fixture: &Fixture,
    subject: &str,
    pin: &str,
    url: &str,
) -> exams::repository::Exam {
    let input = NewExam::from_request(subject, "2026-11-16", "08:00", "09:30", 90.0, pin, url)
        .expect("valid exam input");
    fixture
        .repository()
        .create(&input)
        .await
        .expect("create exam")
}

#[tokio::test]
async fn anonymous_list_is_sanitized_and_never_exposes_pin_or_url() {
    let fixture = Fixture::new().await;
    insert_exam(
        &fixture,
        "Matematika",
        "1234",
        "https://docs.google.com/forms/d/e/private-form/viewform",
    )
    .await;
    insert_exam(&fixture, "Fisika", "654321", "").await;

    let (status, headers, body) = send(
        fixture.api(
            DenyAllAuth,
            "https://docs.google.com/forms/d/e/global-secret/viewform",
        ),
        request(Method::GET, "/exams", &[], None),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers["x-frame-options"], "DENY");

    let exams = body["exams"].as_array().expect("exams array");
    assert_eq!(exams.len(), 2);
    for exam in exams {
        assert_eq!(sorted_keys(exam), PUBLIC_KEYS);
        assert!(exam.get("pin").is_none());
        assert!(exam.get("url").is_none());
        assert!(exam.get("usesGlobalUrl").is_none());
    }
    assert_eq!(exams[0]["hasForm"], json!(true));
    assert_eq!(exams[1]["hasForm"], json!(true));

    let serialized = body.to_string();
    assert!(!serialized.contains("private-form"));
    assert!(!serialized.contains("global-secret"));
    assert!(!serialized.contains("1234"));
    assert!(!serialized.contains("654321"));
}

#[tokio::test]
async fn has_form_is_false_without_any_configured_url() {
    let fixture = Fixture::new().await;
    insert_exam(&fixture, "Biologi", "1234", "").await;

    let (status, _, body) = send(
        fixture.api(DenyAllAuth, ""),
        request(Method::GET, "/exams", &[], None),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["exams"][0]["hasForm"], json!(false));
}

#[tokio::test]
async fn teacher_list_includes_teacher_only_fields() {
    let fixture = Fixture::new().await;
    insert_exam(
        &fixture,
        "Kimia",
        "4321",
        "https://docs.google.com/forms/d/e/chem/viewform",
    )
    .await;

    let (status, _, body) = send(
        fixture.api(HeaderAuth, ""),
        request(Method::GET, "/exams", &[("x-test-role", "teacher")], None),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let exam = &body["exams"][0];
    assert_eq!(exam["pin"], json!("4321"));
    assert_eq!(
        exam["url"],
        json!("https://docs.google.com/forms/d/e/chem/viewform")
    );
    assert_eq!(exam["usesGlobalUrl"], json!(false));
}

#[tokio::test]
async fn deny_all_auth_fails_closed_even_with_spoofed_role_headers() {
    let fixture = Fixture::new().await;
    insert_exam(&fixture, "Sejarah", "1234", "").await;

    let (status, _, body) = send(
        fixture.api(DenyAllAuth, ""),
        request(
            Method::GET,
            "/exams",
            &[("x-test-role", "teacher"), ("x-role", "superadmin")],
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sorted_keys(&body["exams"][0]), PUBLIC_KEYS);
    assert!(body["exams"][0].get("pin").is_none());

    let (status, _, body) = send(
        fixture.api(DenyAllAuth, ""),
        request(
            Method::POST,
            "/exams",
            &[("x-test-role", "teacher")],
            Some(json!({
                "subject": "Biologi", "date": "2026-11-16", "startTime": "08:00",
                "endTime": "09:00", "duration": 60, "pin": "1234", "url": ""
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["message"], json!("Akses guru diperlukan."));
    assert_eq!(fixture.repository().list().await.expect("list").len(), 1);
}

#[tokio::test]
async fn auth_backend_failure_fails_closed_as_sanitized_500() {
    let fixture = Fixture::new().await;
    insert_exam(&fixture, "Ekonomi", "1234", "").await;

    let (status, _, body) = send(
        fixture.api(HeaderAuth, ""),
        request(
            Method::GET,
            "/exams",
            &[("x-test-role", "backend-error")],
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["code"], json!("internal_error"));
    assert_eq!(body["message"], json!("Internal server error"));
    assert!(!body.to_string().contains("Ekonomi"));

    let (status, _, _) = send(
        fixture.api(HeaderAuth, ""),
        request(
            Method::POST,
            "/exams",
            &[("x-test-role", "backend-error")],
            Some(json!({
                "subject": "Biologi", "date": "2026-11-16", "startTime": "08:00",
                "endTime": "09:00", "duration": 60, "pin": "1234", "url": ""
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(fixture.repository().list().await.expect("list").len(), 1);
}

#[tokio::test]
async fn create_requires_teacher_and_returns_a_teacher_projection() {
    let fixture = Fixture::new().await;

    let (status, _, body) = send(
        fixture.api(HeaderAuth, ""),
        request(
            Method::POST,
            "/exams",
            &[],
            Some(json!({
                "subject": "Biologi", "date": "2026-11-16", "startTime": "08:00",
                "endTime": "09:00", "duration": 60, "pin": "1234", "url": ""
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["message"], json!("Akses guru diperlukan."));
    assert!(fixture.repository().list().await.expect("list").is_empty());

    let (status, _, body) = send(
        fixture.api(HeaderAuth, ""),
        request(
            Method::POST,
            "/exams",
            &[("x-test-role", "teacher")],
            Some(json!({
                "subject": "  Biologi  ",
                "date": "2026-11-16",
                "startTime": "08:00",
                "endTime": "09:00",
                "duration": 60,
                "pin": "1234",
                "url": "https://docs.google.com/forms/d/e/created/viewform"
            })),
        ),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["subject"], json!("Biologi"));
    assert_eq!(body["pin"], json!("1234"));
    assert_eq!(
        body["url"],
        json!("https://docs.google.com/forms/d/e/created/viewform")
    );
    assert_eq!(body["usesGlobalUrl"], json!(false));
    let id = body["id"].as_str().expect("exam id");
    assert!(id.starts_with("exam_"));
    assert_eq!(fixture.repository().list().await.expect("list").len(), 1);
}

#[tokio::test]
async fn superadmin_can_create_exams() {
    let fixture = Fixture::new().await;
    let (status, _, body) = send(
        fixture.api(HeaderAuth, ""),
        request(
            Method::POST,
            "/exams",
            &[("x-test-role", "superadmin")],
            Some(json!({
                "subject": "Astronomi", "date": "2026-11-16", "startTime": "08:00",
                "endTime": "09:00", "duration": 60, "pin": "12345", "url": ""
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["usesGlobalUrl"], json!(true));
}

#[tokio::test]
async fn create_validation_matches_the_legacy_messages() {
    let fixture = Fixture::new().await;
    let router = fixture.api(HeaderAuth, "");
    let headers = [("x-test-role", "teacher")];

    let cases = [
        (
            json!({"date": "2026-11-16", "startTime": "08:00", "endTime": "09:00",
                   "duration": 60, "pin": "1234", "url": ""}),
            "Mata pelajaran wajib diisi (maksimal 120 karakter).",
        ),
        (
            json!({"subject": "Biologi", "date": "2026-2-01", "startTime": "08:00",
                   "endTime": "09:00", "duration": 60, "pin": "1234", "url": ""}),
            "Tanggal tidak valid.",
        ),
        (
            json!({"subject": "Biologi", "date": "2026-11-16", "startTime": "8:00",
                   "endTime": "09:00", "duration": 60, "pin": "1234", "url": ""}),
            "Jam mulai dan jam selesai tidak valid.",
        ),
        (
            json!({"subject": "Biologi", "date": "2026-11-16", "startTime": "08:00",
                   "endTime": "09:00", "duration": 601, "pin": "1234", "url": ""}),
            "Durasi harus antara 1 dan 600 menit.",
        ),
        (
            json!({"subject": "Biologi", "date": "2026-11-16", "startTime": "08:00",
                   "endTime": "09:00", "duration": "60", "pin": "12a4", "url": ""}),
            "PIN ujian harus 4-6 digit angka.",
        ),
        (
            json!({"subject": "Biologi", "date": "2026-11-16", "startTime": "08:00",
                   "endTime": "09:00", "duration": 60, "pin": "1234",
                   "url": "ftp://example.test/form"}),
            "Link Google Form tidak valid.",
        ),
    ];

    for (payload, expected_message) in cases {
        let (status, _, body) = send(
            router.clone(),
            request(Method::POST, "/exams", &headers, Some(payload)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{expected_message}");
        assert_eq!(body["message"], json!(expected_message));
        assert!(
            body.get("code").is_none(),
            "legacy validation body has no code"
        );
    }
    assert!(fixture.repository().list().await.expect("list").is_empty());
}

#[tokio::test]
async fn malformed_json_returns_the_legacy_400_message() {
    let fixture = Fixture::new().await;
    let response = fixture
        .api(HeaderAuth, "")
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/exams")
                .header("x-test-role", "teacher")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{not json"))
                .expect("request"),
        )
        .await
        .expect("response");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let body: Value = serde_json::from_slice(&bytes).expect("json");

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], json!("Format permintaan tidak valid."));
}

#[tokio::test]
async fn delete_requires_teacher_and_reports_missing_exams() {
    let fixture = Fixture::new().await;
    let exam = insert_exam(&fixture, "Geografi", "1234", "").await;
    let uri = format!("/exams/{}", exam.id);

    let (status, _, body) = send(
        fixture.api(HeaderAuth, ""),
        request(Method::DELETE, &uri, &[("x-test-role", "student")], None),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["message"], json!("Akses guru diperlukan."));
    assert_eq!(fixture.repository().list().await.expect("list").len(), 1);

    let (status, _, body) = send(
        fixture.api(HeaderAuth, ""),
        request(Method::DELETE, &uri, &[("x-test-role", "teacher")], None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok": true}));
    assert!(fixture.repository().list().await.expect("list").is_empty());

    let (status, _, body) = send(
        fixture.api(HeaderAuth, ""),
        request(Method::DELETE, &uri, &[("x-test-role", "teacher")], None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], json!("Jadwal ujian tidak ditemukan."));
}

#[tokio::test]
async fn shuffle_pin_requires_teacher_and_preserves_length() {
    let fixture = Fixture::new().await;
    let exam = insert_exam(&fixture, "Sosiologi", "12345", "").await;
    let uri = format!("/exams/{}/shuffle-pin", exam.id);

    let (status, _, _) = send(
        fixture.api(HeaderAuth, ""),
        request(Method::POST, &uri, &[], None),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, body) = send(
        fixture.api(HeaderAuth, ""),
        request(Method::POST, &uri, &[("x-test-role", "teacher")], None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let pin = body["exam"]["pin"].as_str().expect("pin");
    assert_eq!(pin.len(), 5);
    assert!(pin.bytes().all(|byte| byte.is_ascii_digit()));
    assert_eq!(body["exam"]["id"], json!(exam.id));

    let stored = fixture
        .repository()
        .find(&exam.id)
        .await
        .expect("find")
        .expect("exam");
    assert_eq!(stored.pin, pin);

    let (status, _, body) = send(
        fixture.api(HeaderAuth, ""),
        request(
            Method::POST,
            "/exams/exam_missing/shuffle-pin",
            &[("x-test-role", "teacher")],
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], json!("Jadwal ujian tidak ditemukan."));
}

#[tokio::test]
async fn signed_session_cookie_grants_teacher_access_and_tampering_falls_back() {
    let fixture = Fixture::new().await;
    insert_exam(&fixture, "Antropologi", "2468", "").await;

    let teacher = account("teacher-1", "guru", Role::Teacher, 3);
    let admin = account("admin-1", "admin", Role::Superadmin, 0);
    let signer =
        SessionSigner::new(SecretString::new("0123456789abcdef0123456789abcdef")).expect("signer");
    let now = 1_763_264_400_000i64;
    let directory = Arc::new(MemoryDirectory::with([teacher.clone(), admin.clone()]));
    let auth = SignedSessionAuth::new(signer.clone(), directory, move || now);
    let router = fixture.api(auth, "");

    let token = signer.sign(&teacher, now).expect("teacher token");
    let cookie = format!("__session={token}");
    let (status, _, body) = send(
        router.clone(),
        request(
            Method::GET,
            "/exams",
            &[(header::COOKIE.as_str(), &cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["exams"][0]["pin"], json!("2468"));

    let admin_token = signer.sign(&admin, now).expect("admin token");
    let admin_cookie = format!("__session={admin_token}");
    let (status, _, body) = send(
        router.clone(),
        request(
            Method::GET,
            "/exams",
            &[(header::COOKIE.as_str(), &admin_cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["exams"][0]["pin"], json!("2468"));

    let (status, _, body) = send(
        router.clone(),
        request(
            Method::GET,
            "/exams",
            &[(header::COOKIE.as_str(), "__session=tampered.signature")],
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["exams"][0].get("pin").is_none());

    let expired = signer
        .sign(&teacher, now - 13 * 60 * 60 * 1_000)
        .expect("expired token");
    let expired_cookie = format!("__session={expired}");
    let (status, _, body) = send(
        router,
        request(
            Method::GET,
            "/exams",
            &[(header::COOKIE.as_str(), &expired_cookie)],
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["exams"][0].get("pin").is_none());
}
