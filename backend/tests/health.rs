//! Task B1 contract tests: health probes, JSON API 404s, and SPA static routing.
//!
//! These tests exercise the router in-process; no database or network is used.

use std::path::Path;

use axum::{
    body::Body,
    http::{header, Method, Request, StatusCode},
    Router,
};
use examshield_backend::{build_router, AppState, Config, Readiness};
use http_body_util::BodyExt;
use tempfile::TempDir;
use tower::ServiceExt;

const INDEX_HTML: &str = "<!doctype html><html><body>examshield spa</body></html>";
const SECRET: &str = "outside-static-root-secret";

/// Creates a temporary static root with an SPA document and one asset.
fn fixture() -> (TempDir, Config) {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("static");
    std::fs::create_dir_all(root.join("assets")).expect("assets dir");
    std::fs::write(root.join("index.html"), INDEX_HTML).expect("index");
    std::fs::write(root.join("assets").join("app.js"), "console.log('ok');").expect("asset");
    std::fs::write(dir.path().join("secret.txt"), SECRET).expect("secret");

    let config = Config {
        static_dir: root,
        ..Config::default()
    };
    (dir, config)
}

fn app(config: Config, readiness: Readiness) -> Router {
    build_router(AppState::new(config, readiness))
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");

    let status = response.status();
    let headers = response.headers().clone();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes()
        .to_vec();
    (status, headers, body)
}

fn text(body: &[u8]) -> String {
    String::from_utf8(body.to_vec()).expect("utf-8 body")
}

fn json(body: &[u8]) -> serde_json::Value {
    serde_json::from_slice(body).expect("json body")
}

#[tokio::test]
async fn health_live_is_200_without_database() {
    let (_dir, config) = fixture();
    let (status, _headers, body) = send(
        &app(config, Readiness::unavailable()),
        Method::GET,
        "/health/live",
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["status"], "ok");
}

#[tokio::test]
async fn readiness_is_503_when_database_is_unavailable() {
    let (_dir, config) = fixture();
    let (status, headers, body) = send(
        &app(config, Readiness::unavailable()),
        Method::GET,
        "/health/ready",
    )
    .await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(headers[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("application/json"));
    assert_eq!(json(&body)["code"], "not_ready");
}

#[tokio::test]
async fn readiness_is_200_after_schema_and_turso_are_verified() {
    let (_dir, config) = fixture();
    let readiness = Readiness::unavailable();
    let service = app(config, readiness.clone());

    let (status, _headers, _body) = send(&service, Method::GET, "/health/ready").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    readiness.mark_ready();
    let (status, _headers, body) = send(&service, Method::GET, "/health/ready").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["status"], "ready");
}

#[tokio::test]
async fn unknown_api_returns_json_404_and_never_spa_html() {
    let (_dir, config) = fixture();
    let service = app(config, Readiness::unavailable());

    for (method, uri) in [
        (Method::GET, "/api/unknown"),
        (Method::POST, "/api/unknown"),
        (Method::GET, "/api"),
        (Method::DELETE, "/api/admin/accounts/does-not-exist"),
    ] {
        let (status, headers, body) = send(&service, method, uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(
            headers[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("application/json"),
            "{uri} must be JSON"
        );
        let payload = json(&body);
        assert!(payload["message"].is_string(), "{uri}");
        assert_eq!(payload["code"], "not_found", "{uri}");
        assert!(!text(&body).contains("examshield spa"), "{uri}");
    }
}

#[tokio::test]
async fn wrong_method_on_health_returns_json_405() {
    let (_dir, config) = fixture();
    let (status, headers, body) = send(
        &app(config, Readiness::unavailable()),
        Method::POST,
        "/health/live",
    )
    .await;

    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(headers[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("application/json"));
    assert_eq!(json(&body)["code"], "method_not_allowed");
}

#[tokio::test]
async fn root_serves_spa_document() {
    let (_dir, config) = fixture();
    let (status, headers, body) =
        send(&app(config, Readiness::unavailable()), Method::GET, "/").await;

    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    assert_eq!(text(&body), INDEX_HTML);
    assert_eq!(headers["x-content-type-options"], "nosniff");
}

#[tokio::test]
async fn direct_navigation_serves_spa_document() {
    let (_dir, config) = fixture();
    let service = app(config, Readiness::unavailable());

    for uri in [
        "/teacher/monitoring",
        "/teacher/monitoring?filter=active",
        "/admin",
        "/student/history",
    ] {
        let (status, headers, body) = send(&service, Method::GET, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html"));
        assert_eq!(text(&body), INDEX_HTML, "{uri}");
    }
}

#[tokio::test]
async fn existing_asset_is_served_with_content_type() {
    let (_dir, config) = fixture();
    let (status, headers, body) = send(
        &app(config, Readiness::unavailable()),
        Method::GET,
        "/assets/app.js",
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("text/javascript"));
    assert_eq!(text(&body), "console.log('ok');");
}

#[tokio::test]
async fn head_request_returns_spa_headers_without_body() {
    let (_dir, config) = fixture();
    let (status, headers, body) = send(
        &app(config, Readiness::unavailable()),
        Method::HEAD,
        "/teacher",
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    assert!(body.is_empty());
}

#[tokio::test]
async fn missing_static_asset_returns_404_instead_of_spa_document() {
    let (_dir, config) = fixture();
    let service = app(config, Readiness::unavailable());

    for uri in [
        "/assets/missing.js",
        "/favicon.ico",
        "/_app/immutable/missing.css",
    ] {
        let (status, headers, body) = send(&service, Method::GET, uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(
            headers[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("application/json"),
            "{uri} must be JSON, not SPA HTML"
        );
        assert!(!text(&body).contains("examshield spa"), "{uri}");
    }
}

#[tokio::test]
async fn path_traversal_never_leaves_static_root() {
    let (_dir, config) = fixture();
    let service = app(config, Readiness::unavailable());

    for uri in [
        "/../secret.txt",
        "/%2e%2e/secret.txt",
        "/..%2fsecret.txt",
        "/assets/..%2f..%2fsecret.txt",
        "/assets/%2e%2e/%2e%2e/secret.txt",
        "/%2e%2e%2f%2e%2e%2fetc%2fpasswd",
    ] {
        let (status, _headers, body) = send(&service, Method::GET, uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(
            !text(&body).contains(SECRET),
            "{uri} leaked a file outside root"
        );
        assert!(!text(&body).contains("root:"), "{uri} leaked /etc/passwd");
    }
}

#[tokio::test]
async fn symlink_escape_never_leaves_static_root() {
    let (dir, config) = fixture();
    let link = config.static_dir.join("escape.txt");
    if std::os::unix::fs::symlink(dir.path().join("secret.txt"), &link).is_err() {
        return; // platform does not support symlinks; traversal tests still apply.
    }

    let (status, _headers, body) = send(
        &app(config, Readiness::unavailable()),
        Method::GET,
        "/escape.txt",
    )
    .await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!text(&body).contains(SECRET));
}

#[tokio::test]
async fn missing_static_root_or_index_returns_sanitized_404() {
    let dir = tempfile::tempdir().expect("temp dir");
    let missing = Config {
        static_dir: dir.path().join("does-not-exist"),
        ..Config::default()
    };

    let (status, _headers, body) = send(
        &app(missing, Readiness::unavailable()),
        Method::GET,
        "/teacher",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json(&body)["code"], "not_found");

    // A directory without index.html must not expose a directory listing.
    let empty_root = dir.path().join("empty");
    std::fs::create_dir_all(&empty_root).expect("empty root");
    std::fs::write(empty_root.join("file.txt"), "present").expect("file");
    let no_index = Config {
        static_dir: empty_root,
        ..Config::default()
    };
    let (status, _headers, body) =
        send(&app(no_index, Readiness::unavailable()), Method::GET, "/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json(&body)["code"], "not_found");
}

#[tokio::test]
async fn config_debug_redacts_secrets() {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = Config {
        static_dir: dir.path().to_path_buf(),
        turso_database_url: Some("libsql://example.turso.io".to_string()),
        turso_auth_token: Some("super-secret-token".into()),
        ..Config::default()
    };

    let rendered = format!("{config:?}");
    assert!(!rendered.contains("super-secret-token"));
    assert!(rendered.contains("[redacted]"));
    assert_eq!(
        config
            .turso_auth_token
            .as_ref()
            .map(examshield_backend::config::SecretString::expose_secret),
        Some("super-secret-token")
    );
}

#[tokio::test]
async fn config_rejects_token_without_url_endpoint() {
    let dir = tempfile::tempdir().expect("temp dir");
    let error = Config::from_env_map([
        ("PORT", "9090"),
        ("STATIC_DIR", dir.path().to_str().unwrap()),
        ("TURSO_AUTH_TOKEN", "token-without-url"),
    ])
    .expect_err("token without url must fail closed");
    assert!(error.to_string().contains("TURSO_DATABASE_URL"));
    assert!(!error.to_string().contains("token-without-url"));
}

#[tokio::test]
async fn config_reads_port_and_static_dir_from_environment_map() {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = Config::from_env_map([
        ("PORT", "9090"),
        ("STATIC_DIR", dir.path().to_str().unwrap()),
        ("REQUEST_TIMEOUT_SECS", "7"),
        ("MAX_BODY_BYTES", "2048"),
    ])
    .expect("config");

    assert_eq!(config.port, 9090);
    assert_eq!(config.static_dir, Path::new(dir.path()));
    assert_eq!(config.request_timeout.as_secs(), 7);
    assert_eq!(config.body_limit_bytes, 2048);
}
