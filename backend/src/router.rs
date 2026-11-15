//! HTTP router: health probes, JSON API namespace, and SPA static routing.

use std::{
    any::Any,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderValue, Method, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::json;
use tower::ServiceBuilder;
use tower_http::{
    catch_panic::CatchPanicLayer,
    limit::RequestBodyLimitLayer,
    set_header::SetResponseHeaderLayer,
    trace::{DefaultOnFailure, TraceLayer},
};
use tracing::Level;

use crate::{config::Config, error::ApiError};

/// Readiness for `/health/ready`.
///
/// The shell starts unavailable. The storage layer from Task B2/B3 marks it
/// ready only after schema and Turso connectivity are verified, and marks it
/// unavailable again if verification fails.
#[derive(Clone, Debug, Default)]
pub struct Readiness {
    ready: Arc<AtomicBool>,
}

impl Readiness {
    pub fn unavailable() -> Self {
        Self::default()
    }

    pub fn ready() -> Self {
        let readiness = Self::default();
        readiness.mark_ready();
        readiness
    }

    pub fn mark_ready(&self) {
        self.ready.store(true, Ordering::SeqCst);
    }

    pub fn mark_unavailable(&self) {
        self.ready.store(false, Ordering::SeqCst);
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }
}

/// Canonicalized static asset root. `None` when the directory is missing or
/// cannot be resolved; the service still starts so health checks work.
#[derive(Clone, Debug)]
pub struct StaticFiles {
    root: Option<PathBuf>,
}

impl StaticFiles {
    pub fn new(dir: &Path) -> Self {
        let root = std::fs::canonicalize(dir).ok().filter(|path| path.is_dir());
        if root.is_none() {
            tracing::warn!(
                static_dir = %dir.display(),
                "static directory unavailable; SPA routes will return 404"
            );
        }
        Self { root }
    }
}

#[derive(Debug)]
enum Resolved {
    File(PathBuf),
    Spa(PathBuf),
    Missing,
}

impl StaticFiles {
    fn resolve(&self, raw_path: &str) -> Resolved {
        let Some(root) = &self.root else {
            return Resolved::Missing;
        };

        let Ok(decoded) = percent_encoding::percent_decode_str(raw_path).decode_utf8() else {
            return Resolved::Missing;
        };
        if decoded.contains('\0') || decoded.contains('\\') {
            return Resolved::Missing;
        }

        let mut segments = Vec::new();
        for segment in decoded.split('/') {
            match segment {
                "" | "." => {}
                ".." => return Resolved::Missing,
                other => segments.push(other),
            }
        }

        let mut candidate = root.clone();
        for segment in &segments {
            candidate.push(segment);
        }

        match std::fs::canonicalize(&candidate) {
            Ok(resolved) => {
                if !resolved.starts_with(root) {
                    // Symlink or mount escaping the configured root.
                    return Resolved::Missing;
                }
                if resolved.is_file() {
                    Resolved::File(resolved)
                } else if resolved.is_dir() {
                    self.index()
                } else {
                    Resolved::Missing
                }
            }
            // A missing path with a file extension is a missing asset, not a
            // client-side route. Extensionless paths fall back to the SPA.
            Err(_) if is_asset_path(&segments) => Resolved::Missing,
            Err(_) => self.index(),
        }
    }

    fn index(&self) -> Resolved {
        let Some(root) = &self.root else {
            return Resolved::Missing;
        };
        let index = root.join("index.html");
        match std::fs::canonicalize(&index) {
            Ok(resolved) if resolved.starts_with(root) && resolved.is_file() => {
                Resolved::Spa(resolved)
            }
            _ => Resolved::Missing,
        }
    }
}

fn is_asset_path(segments: &[&str]) -> bool {
    segments
        .last()
        .is_some_and(|last| Path::new(last).extension().is_some())
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub readiness: Readiness,
    pub static_files: StaticFiles,
}

impl AppState {
    pub fn new(config: Config, readiness: Readiness) -> Self {
        let static_files = StaticFiles::new(&config.static_dir);
        Self {
            config: Arc::new(config),
            readiness,
            static_files,
        }
    }
}

/// Builds the complete application router with body, timeout, panic, and
/// tracing layers applied to every route, including error paths.
pub fn build_router(state: AppState) -> Router {
    let body_limit = state.config.body_limit_bytes;
    let timeout_state = state.clone();

    Router::new()
        .route("/health/live", get(health_live))
        .route("/health/ready", get(health_ready))
        .nest(
            "/api",
            Router::new()
                .fallback(api_not_found)
                .method_not_allowed_fallback(api_not_found),
        )
        .fallback(static_handler)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(state)
        .layer(
            ServiceBuilder::new()
                // Outermost: security header survives panics and timeouts.
                .layer(SetResponseHeaderLayer::overriding(
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                ))
                .layer(CatchPanicLayer::custom(handle_panic))
                // Readiness returns 503 by design while storage is unverified;
                // keep those expected statuses out of ERROR-level logs.
                .layer(
                    TraceLayer::new_for_http()
                        .on_failure(DefaultOnFailure::new().level(Level::DEBUG)),
                )
                .layer(middleware::from_fn_with_state(
                    timeout_state,
                    timeout_middleware,
                ))
                .layer(RequestBodyLimitLayer::new(body_limit)),
        )
}

/// `tower-http`'s timeout layer requires the inner response body to implement
/// `Default`, which `axum::body::Body` does not. This middleware preserves the
/// same guarantee with a JSON, sanitized 504 response.
async fn timeout_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    match tokio::time::timeout(state.config.request_timeout, next.run(request)).await {
        Ok(response) => response,
        Err(_) => {
            tracing::warn!("request exceeded configured timeout");
            ApiError::new(StatusCode::GATEWAY_TIMEOUT, "Request timed out", "timeout")
                .into_response()
        }
    }
}

fn handle_panic(_panic: Box<dyn Any + Send + 'static>) -> Response {
    tracing::error!("request handler panicked; returning sanitized 500");
    ApiError::internal_message().into_response()
}

/// Liveness must not touch the database, so a stalled database cannot cause a
/// restart loop.
async fn health_live() -> impl IntoResponse {
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

async fn health_ready(State(state): State<AppState>) -> Response {
    if state.readiness.is_ready() {
        (StatusCode::OK, Json(json!({ "status": "ready" }))).into_response()
    } else {
        ApiError::not_ready().into_response()
    }
}

/// `Router::nest` only falls back here for unmatched `/api` paths, so the SPA
/// document can never be returned for an API route.
async fn api_not_found() -> ApiError {
    ApiError::not_found()
}

async fn method_not_allowed() -> ApiError {
    ApiError::method_not_allowed()
}

async fn static_handler(State(state): State<AppState>, method: Method, uri: Uri) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return ApiError::method_not_allowed().into_response();
    }

    let path = uri.path();
    if path == "/health" || path.starts_with("/health/") {
        return ApiError::not_found().into_response();
    }

    match state.static_files.resolve(path) {
        Resolved::File(file) => serve_file(&file, &method, false).await,
        Resolved::Spa(index) => serve_file(&index, &method, true).await,
        Resolved::Missing => ApiError::not_found().into_response(),
    }
}

async fn serve_file(path: &Path, method: &Method, is_spa: bool) -> Response {
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ApiError::not_found().into_response();
        }
        Err(error) => return ApiError::internal("read static asset", error).into_response(),
    };

    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache_control = if is_spa {
        "no-cache"
    } else if is_immutable_asset(path) {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=3600"
    };

    let mut response = Response::new(if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(bytes)
    });
    *response.status_mut() = StatusCode::OK;

    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime.as_ref())
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    response
}

fn is_immutable_asset(path: &Path) -> bool {
    let mut has_app = false;
    let mut has_immutable = false;
    for component in path.components() {
        match component.as_os_str().to_str() {
            Some("_app") => has_app = true,
            Some("immutable") => has_immutable = true,
            _ => {}
        }
    }
    has_app && has_immutable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_detection_uses_the_final_segment() {
        assert!(is_asset_path(&["assets", "app.js"]));
        assert!(is_asset_path(&["favicon.ico"]));
        assert!(!is_asset_path(&["teacher", "monitoring"]));
        assert!(!is_asset_path(&[]));
    }

    #[test]
    fn readiness_flips_without_rebuilding_the_router() {
        let readiness = Readiness::unavailable();
        let clone = readiness.clone();
        assert!(!clone.is_ready());
        readiness.mark_ready();
        assert!(clone.is_ready());
        readiness.mark_unavailable();
        assert!(!clone.is_ready());
    }
}
