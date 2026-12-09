//! HTTP router: health probes, JSON API namespace, and SPA static routing.

use std::{
    any::Any,
    fmt,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::JoinHandle,
    time::Duration,
};

use axum::{
    body::Body,
    extract::{ConnectInfo, Request, State},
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
    compression::CompressionLayer,
    limit::RequestBodyLimitLayer,
    set_header::SetResponseHeaderLayer,
    trace::{DefaultOnFailure, TraceLayer},
};
use tracing::Level;

// The monitoring handlers are mounted only by this router, so declaring the
// module here keeps `crate::monitoring` free of Axum types for the standalone
// query-layer tests that include it directly.
#[path = "features/monitoring/handlers.rs"]
mod monitoring_handlers;

use crate::{
    accounts::{
        handlers::{AccountsAuth, AccountsState, RepositorySessionAuth},
        AccountRepository,
    },
    attempts::{
        cache::AttemptCache,
        snapshot,
        student_handlers::{student_routes, StudentState},
        teacher_handlers::{SignedSessionTeacherAuth, SystemClock, TeacherApi},
    },
    auth::{
        cookie,
        csrf::{CsrfError, CsrfPolicy},
        handlers::AuthState,
        session::SessionSigner,
        AccountDirectory, AccountRecord, AuthConfig, AuthError,
    },
    config::Config,
    error::ApiError,
    exams::handlers::{unix_now_ms, ExamApi, SignedSessionAuth},
    page_loads::{DatabaseInfo, PageLoadsApi},
    settings::{
        handlers::{SettingsApi, SignedSessionAuth as SettingsSessionAuth},
        PolicyCache,
    },
    storage::{embedded_migrations, migrate::checksum_hex, Store},
    webhook::{HttpsWebhookTransport, WebhookDispatcher},
};
use monitoring_handlers::MonitoringApi;

/// Upper bound on a session-directory lookup. A slow or wedged directory fails
/// closed with a sanitized server error instead of holding a request open.
const DIRECTORY_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Concurrent account lookups served by the synchronous session bridge.
///
/// One worker serialized every authenticated request behind a single remote
/// query, so a burst of teacher polling could exhaust the lookup timeout while
/// only one credential check was in flight. The bridge is I/O bound, so a small
/// pool is enough to keep the runtime and the database pool busy.
const DIRECTORY_WORKERS: usize = 8;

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
    services: Option<Arc<Services>>,
}

impl AppState {
    pub fn new(config: Config, readiness: Readiness) -> Self {
        let static_files = StaticFiles::new(&config.static_dir);
        Self {
            config: Arc::new(config),
            readiness,
            static_files,
            services: None,
        }
    }

    /// Builds application state with the auth and exam HTTP APIs mounted.
    ///
    /// Fails closed when the session secret is missing or invalid, when no
    /// allowed origin is configured, or when the session directory cannot be
    /// started. The caller is responsible for connecting and verifying the
    /// [`Store`] before marking readiness.
    pub fn with_services(
        config: Config,
        readiness: Readiness,
        store: Store,
    ) -> Result<Self, StateError> {
        let services = Services::build(&config, store)?;
        let static_files = StaticFiles::new(&config.static_dir);
        Ok(Self {
            config: Arc::new(config),
            readiness,
            static_files,
            services: Some(Arc::new(services)),
        })
    }

    /// Starts the process background tasks that amortize database work.
    ///
    /// The serve entry point calls this once. Tests build state without it so
    /// they stay deterministic; the API still works, just without the bulk
    /// refresh (every cache miss falls back to a single-row read).
    pub fn start_background_tasks(&self) {
        let Some(services) = self.services.as_ref() else {
            return;
        };
        if snapshot::spawn(services.store.clone(), services.attempt_cache.clone()).is_some() {
            tracing::info!(
                interval_ms = crate::attempts::SNAPSHOT_INTERVAL.as_millis() as u64,
                "attempt snapshot refresh started"
            );
        }
    }
}

/// Fail-closed state construction failure. No variant carries a secret.
#[derive(Debug)]
pub enum StateError {
    MissingSessionSecret,
    MissingExitPin,
    Auth(AuthError),
    Directory,
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSessionSecret => f.write_str("SESSION_SECRET is required"),
            Self::MissingExitPin => f.write_str("EXIT_PIN is required"),
            Self::Auth(error) => write!(f, "auth configuration is invalid: {error}"),
            Self::Directory => f.write_str("session directory is unavailable"),
        }
    }
}

impl std::error::Error for StateError {}

/// Runtime services mounted under `/api`.
struct Services {
    store: Store,
    attempt_cache: AttemptCache,
    auth_state: AuthState,
    exam_router: Router,
    account_router: Router,
    teacher_router: Router,
    settings_router: Router,
    student_router: Router,
    monitoring_router: Router,
    page_loads_router: Router,
    csrf: CsrfPolicy,
}

impl Services {
    fn build(config: &Config, store: Store) -> Result<Self, StateError> {
        let secret = config
            .session_secret
            .clone()
            .ok_or(StateError::MissingSessionSecret)?;
        let auth_config = AuthConfig::new(
            secret.clone(),
            config.cookie_secure,
            config.allowed_origins.clone(),
        )
        .map_err(StateError::Auth)?;
        let signer = SessionSigner::new(secret).map_err(StateError::Auth)?;
        let csrf = auth_config
            .csrf_policy()
            .map_err(|_| StateError::Auth(AuthError::InvalidOriginPolicy))?;

        let repository = AccountRepository::new(store.clone());
        let auth_state =
            AuthState::from_config(repository.clone(), auth_config).map_err(StateError::Auth)?;

        // Account administration authenticates through the async repository
        // directly, so it never needs the blocking directory bridge. The same
        // adapter also serves the page-load reads, so revocation semantics are
        // identical across every teacher/admin surface.
        let session_auth: Arc<dyn AccountsAuth> = Arc::new(RepositorySessionAuth::new(
            repository.clone(),
            signer.clone(),
        ));
        let account_router = crate::accounts::handlers::router(AccountsState::new(
            repository.clone(),
            Arc::clone(&session_auth),
            Some(csrf.clone()),
        ));

        let directory = Arc::new(AsyncDirectory::new(repository)?);
        let exam_auth = SignedSessionAuth::new(signer.clone(), Arc::clone(&directory), unix_now_ms);
        let exam_router =
            ExamApi::new(store.clone(), exam_auth, config.google_form_url.clone()).router();

        // Settings, audit logs, and violations share the same signed-session
        // authority and Store as the other teacher surfaces.
        let settings_auth =
            SettingsSessionAuth::new(signer.clone(), Arc::clone(&directory), unix_now_ms);
        let policy_cache = PolicyCache::new();
        let attempt_cache = AttemptCache::new();
        let settings_router = SettingsApi::from_store(store.clone(), settings_auth, csrf.clone())
            .with_policy(policy_cache.clone())
            .api_router();

        // Student routes are unauthenticated and device-bound, but still use the
        // same Store and the configured exit PIN. There is deliberately no
        // known default PIN in the integrated service.
        let exit_pin = config
            .exit_pin
            .as_ref()
            .ok_or(StateError::MissingExitPin)?
            .expose_secret()
            .to_owned();

        // Best-effort webhook delivery. If the TLS client cannot load native
        // roots, keep the API available but log that delivery is disabled.
        let webhook_dispatcher = match HttpsWebhookTransport::production() {
            Ok(transport) => Some(Arc::new(WebhookDispatcher::from_store(
                store.clone(),
                transport,
            ))),
            Err(_) => {
                tracing::warn!("webhook transport unavailable; delivery disabled");
                None
            }
        };

        let student_state = StudentState::new(store.clone())
            .with_policy(policy_cache.clone())
            .with_attempt_cache(attempt_cache.clone())
            .with_exit_pin(exit_pin)
            .with_global_form_url(config.google_form_url.clone())
            .with_optional_webhook_dispatcher(webhook_dispatcher.clone());
        let student_router = student_routes(student_state);

        // Exam and teacher handlers share the same account directory bridge and
        // the same process Store, so revocation is identical across surfaces.
        let teacher_auth =
            SignedSessionTeacherAuth::new(signer.clone(), Arc::clone(&directory), unix_now_ms);
        let teacher_router = TeacherApi::new(store.clone(), teacher_auth, csrf.clone())
            .with_policy(policy_cache.clone())
            .with_attempt_cache(attempt_cache.clone())
            .with_optional_webhook_dispatcher(webhook_dispatcher)
            .router();

        // Authenticated page-load reads close the gap between the static SPA
        // loads and the combined Rust API. They share the account repository
        // auth adapter so a disabled or revoked session fails closed here too.
        let page_loads_router = PageLoadsApi::new(
            store.clone(),
            session_auth,
            config.google_form_url.clone(),
            DatabaseInfo::turso(),
        )
        .router();

        // Monitoring reads use the same signed-session authority and Store as
        // the teacher mutations, so revocation and data views stay consistent.
        let monitoring_auth = SignedSessionTeacherAuth::new(signer, directory, unix_now_ms);
        let monitoring_router =
            MonitoringApi::new(store.clone(), monitoring_auth, Arc::new(SystemClock))
                .with_policy(policy_cache)
                .api_router();

        Ok(Self {
            store,
            attempt_cache,
            auth_state,
            exam_router,
            account_router,
            teacher_router,
            settings_router,
            student_router,
            monitoring_router,
            page_loads_router,
            csrf,
        })
    }
}

/// Error type for the synchronous [`AccountDirectory`] bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectoryUnavailable;

impl fmt::Display for DirectoryUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("account directory unavailable")
    }
}

impl std::error::Error for DirectoryUnavailable {}

enum DirectoryLookup {
    ById(String),
    ByUsername(String),
}

struct DirectoryRequest {
    lookup: DirectoryLookup,
    reply: mpsc::SyncSender<Result<Option<AccountRecord>, DirectoryUnavailable>>,
}

/// Bridges the async `AccountRepository` into the synchronous
/// [`AccountDirectory`] trait used by [`SignedSessionAuth`].
///
/// Dedicated OS threads own the blocking side and enter the application Tokio
/// runtime with `Handle::block_on`. Calling `block_on` directly from an Axum
/// handler would panic, and blocking a runtime worker would reduce request
/// concurrency, so the handler instead waits on a bounded channel. A pool of
/// workers keeps concurrent session checks from queuing behind one another;
/// this is a per-instance bridge, not a shared cache.
struct AsyncDirectory {
    sender: Mutex<Option<mpsc::Sender<DirectoryRequest>>>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl AsyncDirectory {
    fn new(repository: AccountRepository) -> Result<Self, StateError> {
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| StateError::Directory)?;
        let (sender, receiver) = mpsc::channel::<DirectoryRequest>();
        let receiver = Arc::new(Mutex::new(receiver));
        let mut workers = Vec::with_capacity(DIRECTORY_WORKERS);
        for index in 0..DIRECTORY_WORKERS {
            let receiver = Arc::clone(&receiver);
            let repository = repository.clone();
            let runtime = runtime.clone();
            let worker = std::thread::Builder::new()
                .name(format!("session-directory-{index}"))
                .spawn(move || {
                    loop {
                        // Only the receive itself is serialized. Lookups run
                        // concurrently outside the receiver lock, so one slow
                        // query cannot block every other worker.
                        let request = {
                            let receiver = match receiver.lock() {
                                Ok(receiver) => receiver,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                            receiver.recv()
                        };
                        let Ok(request) = request else {
                            break;
                        };
                        let result = match request.lookup {
                            DirectoryLookup::ById(id) => runtime
                                .block_on(repository.find_account_by_id(&id))
                                .map_err(|_| DirectoryUnavailable),
                            DirectoryLookup::ByUsername(username) => runtime
                                .block_on(repository.find_account_by_username(&username))
                                .map_err(|_| DirectoryUnavailable),
                        };
                        let _ = request.reply.send(result);
                    }
                })
                .map_err(|_| StateError::Directory)?;
            workers.push(worker);
        }

        Ok(Self {
            sender: Mutex::new(Some(sender)),
            workers: Mutex::new(workers),
        })
    }

    fn lookup(
        &self,
        lookup: DirectoryLookup,
    ) -> Result<Option<AccountRecord>, DirectoryUnavailable> {
        let (reply, receiver) = mpsc::sync_channel(1);
        {
            let sender = self.sender.lock().map_err(|_| DirectoryUnavailable)?;
            let sender = sender.as_ref().ok_or(DirectoryUnavailable)?;
            sender
                .send(DirectoryRequest { lookup, reply })
                .map_err(|_| DirectoryUnavailable)?;
        }
        receiver
            .recv_timeout(DIRECTORY_LOOKUP_TIMEOUT)
            .map_err(|_| DirectoryUnavailable)?
    }
}

impl AccountDirectory for AsyncDirectory {
    type Error = DirectoryUnavailable;

    fn find_by_username(&self, username: &str) -> Result<Option<AccountRecord>, Self::Error> {
        self.lookup(DirectoryLookup::ByUsername(username.to_owned()))
    }

    fn find_by_id(&self, id: &str) -> Result<Option<AccountRecord>, Self::Error> {
        self.lookup(DirectoryLookup::ById(id.to_owned()))
    }
}

impl Drop for AsyncDirectory {
    fn drop(&mut self) {
        if let Ok(mut sender) = self.sender.lock() {
            let _ = sender.take();
        }
        if let Ok(mut workers) = self.workers.lock() {
            for worker in workers.drain(..) {
                let _ = worker.join();
            }
        }
    }
}

/// Builds the complete application router with body, timeout, panic, and
/// tracing layers applied to every route, including error paths.
pub fn build_router(state: AppState) -> Router {
    let body_limit = state.config.body_limit_bytes;
    let timeout_state = state.clone();
    let client_ip_state = state.clone();
    let mut api = Router::new();
    let mut full_path_api = Router::new();
    if let Some(services) = state.services.as_ref() {
        api = api
            .merge(crate::auth::handlers::api_router(
                services.auth_state.clone(),
            ))
            .merge(services.exam_router.clone())
            .merge(services.settings_router.clone())
            .layer(middleware::from_fn_with_state(state.clone(), api_csrf));
        // These modules own canonical `/api/...` paths and enforce CSRF inside
        // their handlers, so they are merged at the root instead of re-nested.
        full_path_api = full_path_api
            .merge(services.account_router.clone())
            .merge(services.teacher_router.clone())
            .merge(services.student_router.clone())
            .merge(services.monitoring_router.clone())
            .merge(services.page_loads_router.clone());
    }
    let api = api
        .fallback(api_not_found)
        .method_not_allowed_fallback(api_not_found);

    let core = Router::new()
        .route("/health/live", get(health_live))
        .route("/health/ready", get(health_ready))
        .fallback(static_handler)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(state);

    core.merge(full_path_api).nest("/api", api).layer(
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
                TraceLayer::new_for_http().on_failure(DefaultOnFailure::new().level(Level::DEBUG)),
            )
            .layer(middleware::from_fn_with_state(
                client_ip_state,
                api_client_ip,
            ))
            .layer(middleware::from_fn_with_state(
                timeout_state,
                timeout_middleware,
            ))
            .layer(RequestBodyLimitLayer::new(body_limit))
            // Outermost: compress the final body, including JSON from handlers
            // and static assets. Small responses stay uncompressed.
            .layer(CompressionLayer::new()),
    )
}

/// Resolves the client address from one of two explicit trust contracts:
///
/// 1. An edge-authenticated custom header set and overwritten by a load
///    balancer. Its value is `<client-ip>,<shared secret>`. This is the only
///    contract that works behind an edge such as an external Application Load
///    Balancer, where the immediate peer is Google infrastructure rather than
///    the edge itself.
/// 2. `X-Forwarded-For`, but only when the immediate peer is an explicitly
///    configured trusted proxy.
///
/// Forwarding headers are always removed from the request first, so no
/// downstream handler can accidentally trust a spoofed value. A malformed
/// header, an absent peer address, a missing or wrong edge secret, or an
/// untrusted peer leaves the socket address in place. `ConnectInfo` is provided by
/// `into_make_service_with_connect_info` in production and by tests.
async fn api_client_ip(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let edge_header = state.config.trusted_client_ip_header.as_deref();
    let edge_client = match (edge_header, state.config.trusted_client_ip_secret.as_ref()) {
        (Some(header), Some(secret)) => {
            let mut values = request.headers().get_all(header).iter();
            let first = values.next().and_then(|value| value.to_str().ok());
            // Duplicate values are ambiguous and therefore untrusted.
            let only_value = first.filter(|_| values.next().is_none());
            only_value.and_then(|raw| authenticated_edge_client(raw, secret.expose_secret()))
        }
        _ => None,
    };

    let forwarded = request
        .headers()
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>()
        .join(",");
    request.headers_mut().remove("x-forwarded-for");
    request.headers_mut().remove("x-real-ip");
    request.headers_mut().remove("forwarded");
    if let Some(header) = edge_header {
        request.headers_mut().remove(header);
    }

    if let Some(client) = edge_client {
        let port = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|connect| connect.0.port())
            .unwrap_or(0);
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(client, port)));
        return next.run(request).await;
    }

    if let Some(peer) = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|connect| connect.0)
    {
        if state.config.is_trusted_proxy(peer.ip()) {
            if let Some(client) = forwarded_client(&forwarded, peer.ip(), &state.config) {
                request
                    .extensions_mut()
                    .insert(ConnectInfo(SocketAddr::new(client, peer.port())));
            }
        }
    }

    next.run(request).await
}

/// Parses `<client-ip>,<shared secret>` and compares the secret in constant
/// time. Any malformed value returns `None`, which leaves the socket peer in
/// place rather than failing the request open.
fn authenticated_edge_client(raw: &str, expected_secret: &str) -> Option<IpAddr> {
    let (address, supplied_secret) = raw.trim().split_once(',')?;
    if !constant_time_eq(
        supplied_secret.trim().as_bytes(),
        expected_secret.as_bytes(),
    ) {
        return None;
    }
    address.trim().parse::<IpAddr>().ok()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in left.iter().zip(right.iter()) {
        difference |= left ^ right;
    }
    difference == 0
}

fn forwarded_client(raw: &str, peer: IpAddr, config: &Config) -> Option<IpAddr> {
    if raw.trim().is_empty() {
        return None;
    }
    let mut hops = raw
        .split(',')
        .map(|hop| hop.trim().parse::<IpAddr>())
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if hops.is_empty() {
        return None;
    }
    hops.push(peer);
    // The immediate peer is already known to be trusted. Walk right to left and
    // return the first hop that is not configured as trusted infrastructure.
    hops.iter()
        .rev()
        .skip(1)
        .copied()
        .find(|hop| !config.is_trusted_proxy(*hop))
}

/// Same-origin enforcement for cookie-authenticated unsafe API requests.
///
/// Login has no session cookie, so it is not blocked here. Logout and every
/// mutation performed with a `__session` or legacy cookie must present an
/// allowed `Origin`/`Referer`. The logout handler repeats this check so it is
/// still enforced when it is mounted without this middleware.
async fn api_csrf(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let Some(services) = state.services.as_ref() else {
        return next.run(request).await;
    };
    if is_safe_method(request.method()) {
        return next.run(request).await;
    }

    let cookie_header = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok());
    let authenticated = cookie::session_token_from_header(cookie_header).is_some()
        || cookie::legacy_token_from_header(cookie_header).is_some();
    if !authenticated {
        return next.run(request).await;
    }

    let origin = header_str(request.headers(), header::ORIGIN);
    let referer = header_str(request.headers(), header::REFERER);
    let sec_fetch_site = header_str(
        request.headers(),
        axum::http::HeaderName::from_static("sec-fetch-site"),
    );
    match services
        .csrf
        .check(request.method().as_str(), origin, referer, sec_fetch_site)
    {
        Ok(()) => next.run(request).await,
        Err(error) => csrf_rejected(error),
    }
}

fn is_safe_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE
    )
}

fn header_str(headers: &axum::http::HeaderMap, name: axum::http::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn csrf_rejected(error: CsrfError) -> Response {
    let status = StatusCode::from_u16(error.clone().status()).unwrap_or(StatusCode::FORBIDDEN);
    let message = error.clone().message();
    let code = error.clone().code();
    (
        status,
        Json(serde_json::json!({
            "message": message,
            "code": code,
        })),
    )
        .into_response()
}

/// Sanitized schema verification failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaError {
    Unavailable,
    MigrationMismatch,
    MissingTable,
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("database schema cannot be read"),
            Self::MigrationMismatch => f.write_str("database migration history does not match"),
            Self::MissingTable => f.write_str("database schema is incomplete"),
        }
    }
}

impl std::error::Error for SchemaError {}

/// Checks that the remote database contains every committed table and that the
/// applied migration ledger matches the embedded migrations exactly, including
/// checksums. Startup calls this before marking `/health/ready` successful.
pub async fn verify_schema(store: &Store) -> Result<(), SchemaError> {
    let tables = store
        .query_one(
            "SELECT count(*) AS total FROM sqlite_master WHERE type = 'table' AND name IN \
             ('schema_migrations', 'accounts', 'exams', 'attempts', 'logs', 'settings')",
            &[],
        )
        .await
        .map_err(|_| SchemaError::Unavailable)?
        .ok_or(SchemaError::Unavailable)?
        .integer("total")
        .ok_or(SchemaError::Unavailable)?;
    if tables != 6 {
        return Err(SchemaError::MissingTable);
    }

    let rows = store
        .query(
            "SELECT version, checksum FROM schema_migrations ORDER BY version",
            &[],
        )
        .await
        .map_err(|_| SchemaError::Unavailable)?;
    let migrations = embedded_migrations();
    if rows.len() != migrations.len() {
        return Err(SchemaError::MigrationMismatch);
    }
    for (row, migration) in rows.iter().zip(migrations) {
        if row.text("version") != Some(migration.version) {
            return Err(SchemaError::MigrationMismatch);
        }
        if row.text("checksum") != Some(checksum_hex(migration.sql).as_str()) {
            return Err(SchemaError::MigrationMismatch);
        }
    }
    Ok(())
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

    #[test]
    fn authenticated_edge_client_requires_the_exact_secret() {
        let secret = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            authenticated_edge_client("198.51.100.7,0123456789abcdef0123456789abcdef", secret),
            Some("198.51.100.7".parse().expect("ip"))
        );
        assert_eq!(
            authenticated_edge_client("198.51.100.7,0123456789abcdef0123456789abcdee", secret),
            None
        );
        assert_eq!(authenticated_edge_client("198.51.100.7", secret), None);
        assert_eq!(
            authenticated_edge_client("not-an-ip,0123456789abcdef0123456789abcdef", secret),
            None
        );
        assert_eq!(authenticated_edge_client("198.51.100.7,", secret), None);
    }

    #[test]
    fn constant_time_comparison_handles_prefixes_and_length_changes() {
        assert!(constant_time_eq(b"same", b"same"));
        assert!(!constant_time_eq(b"same", b"samf"));
        assert!(!constant_time_eq(b"same", b"same-longer"));
        assert!(constant_time_eq(b"", b""));
    }
}
