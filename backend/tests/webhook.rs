//! Task E2 webhook delivery tests.
//!
//! These tests exercise the real `src/webhook.rs` module against a loopback
//! fake HTTP server. They never read `.env`, connect to Turso, contact Google,
//! or touch a deployed service. The production transport is HTTPS-only; tests
//! use the `#[cfg(test)]` local-target constructor and a plain hyper connector
//! so no certificate or external network is required.
//!
//! Coverage:
//! - exact Apps Script allowlist and redacted diagnostics;
//! - legacy camelCase payload fields and timestamp formatting;
//! - no request for a missing or non-allowlisted settings URL;
//! - successful POST with the configured JSON body;
//! - redirects are never followed;
//! - bounded timeout and connection failure are sanitized;
//! - delivery failure cannot remove an already-committed audit row.

#![cfg(feature = "test-local")]
#![allow(dead_code)]

mod attempts {
    pub use examshield_backend::attempts::*;
}
mod settings {
    pub use examshield_backend::settings::*;
}
mod storage {
    pub use examshield_backend::storage::*;
}

#[path = "../src/webhook.rs"]
mod webhook;

use std::{
    net::SocketAddr,
    pin::Pin,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use attempts::lifecycle::{AttemptEvent, AttemptEventKind};
use serde_json::json;
use storage::{run_embedded_migrations, SqlValue, Store};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};
use webhook::{
    DeliveryOutcome, HttpWebhookTransport, WebhookDispatcher, WebhookError, WebhookPayload,
    WebhookSettings, WebhookTarget, WebhookTransport,
};

const VALID_URL: &str = "https://script.google.com/macros/s/AKfycb-example/exec";

fn payload() -> WebhookPayload {
    WebhookPayload::new(
        "15/11/2026, 12.00.00",
        "violation",
        "Membuka tab lain",
        2,
        "attempt-1",
        "Siti Rahma",
        "1234567890",
        "Matematika",
    )
}

// ---------------------------------------------------------------------------
// Allowlist and payload contract
// ---------------------------------------------------------------------------

#[test]
fn allowlist_accepts_only_apps_script_https_web_apps() {
    for valid in [
        VALID_URL,
        "https://script.google.com/macros/s/AKfycb-example/exec?token=abc",
        "https://SCRIPT.GOOGLE.COM/macros/s/AKfycb-example/exec",
    ] {
        assert!(
            WebhookTarget::from_allowlisted(valid).is_ok(),
            "expected allowed: {valid}"
        );
    }

    for invalid in [
        "",
        "http://script.google.com/macros/s/AKfycb-example/exec",
        "https://script.google.com:8443/macros/s/AKfycb-example/exec",
        "https://script.google.com:443/macros/s/AKfycb-example/exec",
        "https://user:pass@script.google.com/macros/s/AKfycb-example/exec",
        "https://169.254.169.254/latest/meta-data",
        "https://script.google.com.evil.example/macros/s/AKfycb-example/exec",
        "https://script.google.com/other/path",
        "https://script.google.com.evil.example/",
        "ftp://script.google.com/macros/s/AKfycb-example/exec",
        "javascript:alert(1)",
        "https://script.google.com/macros/with space/exec",
    ] {
        assert_eq!(
            WebhookTarget::from_allowlisted(invalid),
            Err(WebhookError::InvalidUrl),
            "expected rejected: {invalid}"
        );
    }
}

#[test]
fn target_and_payload_debug_output_is_redacted() {
    let target = WebhookTarget::from_allowlisted(VALID_URL).expect("valid target");
    assert_eq!(format!("{target:?}"), "WebhookTarget([redacted])");

    let debug = format!("{:?}", payload());
    for secret in ["Siti Rahma", "1234567890", "attempt-1"] {
        assert!(!debug.contains(secret), "debug leaked {secret}: {debug}");
    }
    assert!(debug.contains("violation"));
}

#[test]
fn payload_matches_the_legacy_json_contract() {
    let value = serde_json::to_value(payload()).expect("serialize payload");
    assert_eq!(
        value,
        json!({
            "timestamp": "15/11/2026, 12.00.00",
            "studentName": "Siti Rahma",
            "nisn": "1234567890",
            "subject": "Matematika",
            "violationType": "Membuka tab lain",
            "totalViolations": 2,
            "kind": "violation",
            "attemptId": "attempt-1"
        })
    );
}

#[test]
fn event_payload_uses_the_same_legacy_display_timestamp() {
    let event = AttemptEvent {
        kind: AttemptEventKind::Violation,
        reason: "Membuka tab lain".to_owned(),
        total_violations: 2,
        at: 1_794_718_800_000,
        attempt_id: "attempt-1".to_owned(),
        student_name: "Siti Rahma".to_owned(),
        nisn: "1234567890".to_owned(),
        subject: "Matematika".to_owned(),
    };
    let value = serde_json::to_value(WebhookPayload::from_event(&event)).expect("serialize");
    assert_eq!(value["timestamp"], "15/11/2026, 12.00.00");
    assert_eq!(value["kind"], "violation");
    assert_eq!(value["totalViolations"], 2);
}

// ---------------------------------------------------------------------------
// Dispatcher: validate before any network use
// ---------------------------------------------------------------------------

struct StaticSettings(Result<String, WebhookError>);

impl WebhookSettings for StaticSettings {
    fn webhook_url<'a>(
        &'a self,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<String, WebhookError>> + Send + 'a>> {
        let value = self.0.clone();
        Box::pin(async move { value })
    }
}

#[derive(Clone, Default)]
struct RecordingTransport {
    calls: Arc<AtomicUsize>,
    bodies: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl WebhookTransport for RecordingTransport {
    fn deliver<'a>(
        &'a self,
        _target: &'a WebhookTarget,
        body: &'a [u8],
    ) -> Pin<Box<dyn std::future::Future<Output = DeliveryOutcome> + Send + 'a>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.bodies
            .lock()
            .expect("recording lock")
            .push(body.to_vec());
        Box::pin(async { DeliveryOutcome::Delivered { status: 200 } })
    }
}

#[tokio::test]
async fn missing_or_invalid_settings_url_never_reaches_the_transport() {
    for (url, expected) in [
        ("", DeliveryOutcome::SkippedNoUrl),
        (
            "https://169.254.169.254/latest/meta-data",
            DeliveryOutcome::SkippedInvalidUrl,
        ),
        (
            "https://script.google.com/not-macros/exec",
            DeliveryOutcome::SkippedInvalidUrl,
        ),
    ] {
        let transport = RecordingTransport::default();
        let dispatcher =
            WebhookDispatcher::new(StaticSettings(Ok(url.to_owned())), transport.clone());
        assert_eq!(dispatcher.dispatch(&payload()).await, expected);
        assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn settings_read_failure_is_sanitized() {
    let transport = RecordingTransport::default();
    let dispatcher = WebhookDispatcher::new(
        StaticSettings(Err(WebhookError::SettingsUnavailable)),
        transport.clone(),
    );
    assert_eq!(
        dispatcher.dispatch(&payload()).await,
        DeliveryOutcome::Failed
    );
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn valid_settings_url_posts_the_legacy_document() {
    let transport = RecordingTransport::default();
    let dispatcher = WebhookDispatcher::new(
        StaticSettings(Ok(format!("  {VALID_URL}  "))),
        transport.clone(),
    );
    assert_eq!(
        dispatcher.dispatch(&payload()).await,
        DeliveryOutcome::Delivered { status: 200 }
    );
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    let bodies = transport.bodies.lock().expect("recording lock");
    let body: serde_json::Value = serde_json::from_slice(&bodies[0]).expect("JSON body");
    assert_eq!(body["timestamp"], "15/11/2026, 12.00.00");
    assert_eq!(body["studentName"], "Siti Rahma");
}

// ---------------------------------------------------------------------------
// Real bounded HTTP client against a loopback fake server
// ---------------------------------------------------------------------------

struct FakeServer {
    addr: SocketAddr,
    requests: Arc<AtomicUsize>,
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
    task: JoinHandle<()>,
}

#[derive(Clone, Debug)]
struct CapturedRequest {
    request_line: String,
    headers: String,
    body: Vec<u8>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn fake_server(status: u16, location: Option<String>, delay: Option<Duration>) -> FakeServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake server");
    let addr = listener.local_addr().expect("fake server address");
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&requests);
    let captured = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::clone(&captured);
    let reason = match status {
        200 => "OK",
        302 => "Found",
        500 => "Internal Server Error",
        _ => "Test",
    };

    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let counter = Arc::clone(&counter);
            let recorder = Arc::clone(&recorder);
            let location = location.clone();
            let reason = reason.to_owned();
            tokio::spawn(async move {
                counter.fetch_add(1, Ordering::SeqCst);
                let request = read_request(&mut socket).await;
                if let Some(captured) = parse_request(&request) {
                    recorder.lock().expect("capture lock").push(captured);
                }
                if let Some(delay) = delay {
                    tokio::time::sleep(delay).await;
                }
                let mut response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: 2\r\nConnection: close\r\n"
                );
                if let Some(location) = location {
                    response.push_str(&format!("Location: {location}\r\n"));
                }
                response.push_str("\r\nok");
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });

    FakeServer {
        addr,
        requests,
        captured,
        task,
    }
}

fn parse_request(raw: &[u8]) -> Option<CapturedRequest> {
    let header_end = raw.windows(4).position(|window| window == b"\r\n\r\n")?;
    let headers = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let request_line = headers.lines().next()?.to_owned();
    Some(CapturedRequest {
        request_line,
        headers,
        body: raw[header_end + 4..].to_vec(),
    })
}

async fn read_request(socket: &mut TcpStream) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 2048];
    loop {
        let read = match socket.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        data.extend_from_slice(&buffer[..read]);

        let Some(header_end) = data.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let header_len = header_end + 4;
        let headers = String::from_utf8_lossy(&data[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        if data.len() >= header_len + content_length {
            break;
        }
    }
    data
}

fn local_transport(timeout: Duration) -> HttpWebhookTransport<hyper::client::HttpConnector> {
    HttpWebhookTransport::with_connector(hyper::client::HttpConnector::new(), timeout)
}

fn local_target(addr: SocketAddr, path: &str) -> WebhookTarget {
    WebhookTarget::for_local_test(&addr.to_string(), path)
}

#[tokio::test]
async fn posts_json_and_accepts_2xx() {
    let server = fake_server(200, None, None).await;
    let transport = local_transport(Duration::from_secs(2));
    let target = local_target(server.addr, "/macros/s/AKfycb-example/exec");
    let body = serde_json::to_vec(&payload()).expect("payload");

    assert_eq!(
        transport.deliver(&target, &body).await,
        DeliveryOutcome::Delivered { status: 200 }
    );
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);

    let captured = server.captured.lock().expect("capture lock");
    assert_eq!(captured.len(), 1);
    assert_eq!(
        captured[0].request_line,
        "POST /macros/s/AKfycb-example/exec HTTP/1.1"
    );
    assert!(
        captured[0]
            .headers
            .to_ascii_lowercase()
            .contains("content-type: application/json"),
        "missing JSON content type: {}",
        captured[0].headers
    );
    let received: serde_json::Value =
        serde_json::from_slice(&captured[0].body).expect("received JSON");
    assert_eq!(received["studentName"], "Siti Rahma");
    assert_eq!(received["totalViolations"], 2);
}

#[tokio::test]
async fn does_not_follow_redirects() {
    let redirect_target = fake_server(200, None, None).await;
    let location = format!("http://{}/redirected", redirect_target.addr);
    let server = fake_server(302, Some(location), None).await;
    let transport = local_transport(Duration::from_secs(2));
    let target = local_target(server.addr, "/macros/s/AKfycb-example/exec");

    assert_eq!(
        transport.deliver(&target, b"{}").await,
        DeliveryOutcome::RedirectNotFollowed { status: 302 }
    );
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        redirect_target.requests.load(Ordering::SeqCst),
        0,
        "redirect target must never be contacted"
    );
}

#[tokio::test]
async fn non_success_status_is_rejected_without_body_exposure() {
    let server = fake_server(500, None, None).await;
    let transport = local_transport(Duration::from_secs(2));
    let target = local_target(server.addr, "/macros/s/AKfycb-example/exec");

    assert_eq!(
        transport.deliver(&target, b"{}").await,
        DeliveryOutcome::Rejected { status: 500 }
    );
}

#[tokio::test]
async fn slow_endpoint_hits_the_configured_timeout() {
    let server = fake_server(200, None, Some(Duration::from_secs(30))).await;
    let transport = local_transport(Duration::from_millis(50));
    let target = local_target(server.addr, "/macros/s/AKfycb-example/exec");

    let started = Instant::now();
    assert_eq!(
        transport.deliver(&target, b"{}").await,
        DeliveryOutcome::TimedOut
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "timeout must be bounded"
    );
}

#[tokio::test]
async fn connection_failure_is_sanitized() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("address");
    drop(listener);

    let transport = local_transport(Duration::from_secs(2));
    let target = local_target(addr, "/macros/s/AKfycb-example/exec");
    assert_eq!(
        transport.deliver(&target, b"{}").await,
        DeliveryOutcome::Failed
    );
}

// ---------------------------------------------------------------------------
// Failure after audit persistence
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delivery_failure_does_not_remove_the_committed_audit_row() {
    let dir = TempDir::new().expect("temp dir");
    let store = Store::open_local(dir.path().join("webhook.db"))
        .await
        .expect("open local store");
    run_embedded_migrations(&store)
        .await
        .expect("run migrations");

    store
        .execute(
            "INSERT INTO logs (id, attempt_id, kind, reason, total_violations, \
                 student_name, nisn, subject, \"timestamp\") \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            &[
                SqlValue::Text("log-1".to_owned()),
                SqlValue::Text("attempt-1".to_owned()),
                SqlValue::Text("violation".to_owned()),
                SqlValue::Text("Membuka tab lain".to_owned()),
                SqlValue::Integer(2),
                SqlValue::Text("Siti Rahma".to_owned()),
                SqlValue::Text("1234567890".to_owned()),
                SqlValue::Text("Matematika".to_owned()),
                SqlValue::Text("15/11/2026, 12.00.00".to_owned()),
            ],
        )
        .await
        .expect("insert audit row");

    // Bypass the settings write validator to represent a corrupted or
    // attacker-planted row. Delivery must reject it without a network call.
    store
        .execute(
            "INSERT INTO settings (id, webhook_url) VALUES ('portal', ?1)",
            &[SqlValue::Text(
                "http://169.254.169.254/latest/meta-data".to_owned(),
            )],
        )
        .await
        .expect("insert hostile settings row");

    let transport = RecordingTransport::default();
    let dispatcher = WebhookDispatcher::new(
        settings::SettingsRepository::new(store.clone()),
        transport.clone(),
    );
    assert_eq!(
        dispatcher.dispatch(&payload()).await,
        DeliveryOutcome::SkippedInvalidUrl
    );
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);

    let row = store
        .query_one("SELECT count(*) AS total FROM logs", &[])
        .await
        .expect("count logs")
        .expect("count row");
    assert_eq!(row.integer("total"), Some(1));
}

#[tokio::test]
async fn spawned_delivery_is_best_effort_and_does_not_block_on_result() {
    let transport = RecordingTransport::default();
    let dispatcher = Arc::new(WebhookDispatcher::new(
        StaticSettings(Ok(VALID_URL.to_owned())),
        transport.clone(),
    ));

    let handle = dispatcher
        .spawn_after_persist(payload())
        .expect("test runtime should spawn");
    assert_eq!(
        handle.await.expect("delivery task"),
        DeliveryOutcome::Delivered { status: 200 }
    );
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
}
