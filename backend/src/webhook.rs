//! Best-effort Google Apps Script webhook delivery (Task E2).
//!
//! # Scope
//!
//! The legacy server turned every committed audit event into a JSON document
//! and POSTed it to a teacher-configured Google Apps Script web app. This
//! module reproduces that delivery without changing the audit write path:
//!
//! * [`WebhookTarget`] re-validates the stored URL against the same HTTPS,
//!   exact-host, no-port, `/macros/` allowlist used by the settings routes.
//! * [`WebhookPayload`] is the exact legacy document
//!   `{timestamp,studentName,nisn,subject,violationType,totalViolations,kind,
//!   attemptId}`.
//! * [`HttpWebhookTransport`] performs one bounded POST with redirects disabled.
//! * [`WebhookDispatcher`] reads the configured URL, skips silently when there
//!   is none, and never lets delivery failure affect the caller.
//!
//! # Persistence and guarantees
//!
//! The audit row must already be committed before [`WebhookDispatcher`] is
//! called. Delivery is best effort: a background in-memory task is not
//! guaranteed to run after a response under request-based Cloud Run, and this
//! module deliberately does not claim delivery. A durable outbox/worker is a
//! separately scoped feature.
//!
//! # Security
//!
//! Only `https://script.google.com/macros/...` URLs with no explicit port and
//! no userinfo are accepted, so an attacker-controlled settings value cannot
//! turn the server-side fetch into SSRF. The HTTP client never follows
//! redirects and every request is bounded by [`DEFAULT_TIMEOUT`]. Neither the
//! webhook URL (whose path is itself a capability token), the payload, student
//! names/NISNs, nor raw transport errors are logged or embedded in an error.
//!
//! # Wiring
//!
//! `backend/src/lib.rs` and the attempt handlers belong to other tasks. A
//! handler should call [`WebhookDispatcher::spawn_after_persist`] after the
//! attempt transaction commits, for example:
//!
//! ```rust,ignore
//! for event in &result.events {
//!     dispatcher.spawn_after_persist(WebhookPayload::from_event(event));
//! }
//! ```
//!
//! The dispatcher can be built from the shared store with
//! `WebhookDispatcher::from_store(store, HttpWebhookTransport::production()?)`.

use std::{fmt, future::Future, pin::Pin, sync::Arc, time::Duration};

use hyper::{
    body::Body,
    client::connect::Connect,
    header::{CONTENT_LENGTH, CONTENT_TYPE, USER_AGENT},
    Client, Method, Request, StatusCode,
};
use hyper_rustls::HttpsConnectorBuilder;
use serde::Serialize;

use crate::{
    attempts::lifecycle::AttemptEvent,
    settings::{validate_webhook_url, SettingsRepository},
};

/// Default hard bound on one delivery attempt.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// User agent for the delivery request. It carries no version-specific or
/// environment-specific data.
const USER_AGENT_VALUE: &str = "examshield-webhook";

const ALLOWED_SCHEME: &str = "https";
const ALLOWED_HOST: &str = "script.google.com";
const ALLOWED_PATH_PREFIX: &str = "/macros/";

const MILLIS_PER_SECOND: i64 = 1_000;
const MILLIS_PER_MINUTE: i64 = 60 * MILLIS_PER_SECOND;
const MILLIS_PER_HOUR: i64 = 60 * MILLIS_PER_MINUTE;
const MILLIS_PER_DAY: i64 = 24 * MILLIS_PER_HOUR;
const PORTAL_OFFSET_HOURS: i64 = 7;

/// Sanitized failure from URL parsing or client construction.
///
/// No variant carries the URL, host, path, payload, or transport text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebhookError {
    /// The URL is not an allowlisted Apps Script web app.
    InvalidUrl,
    /// The TLS client could not be constructed, for example because no
    /// operating-system trust roots are available.
    ClientUnavailable,
    /// The settings row could not be read. No storage text is retained.
    SettingsUnavailable,
}

impl fmt::Display for WebhookError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidUrl => "webhook URL is not allowed",
            Self::ClientUnavailable => "webhook client is unavailable",
            Self::SettingsUnavailable => "webhook settings are unavailable",
        })
    }
}

impl std::error::Error for WebhookError {}

/// Result of one best-effort delivery attempt.
///
/// The variants intentionally contain only a status code, never a URL or
/// response body. [`Self::RedirectNotFollowed`] is an accepted outcome because
/// Apps Script commonly answers a successful POST with a redirect after
/// executing the script; the important property is that it was not followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeliveryOutcome {
    /// No webhook URL is configured. This is the normal, silent no-op.
    SkippedNoUrl,
    /// The stored value is not an allowlisted Apps Script URL. No request is
    /// made.
    SkippedInvalidUrl,
    /// The endpoint returned 2xx.
    Delivered { status: u16 },
    /// The endpoint returned 3xx and the client did not follow it.
    RedirectNotFollowed { status: u16 },
    /// The endpoint returned a non-success, non-redirect status.
    Rejected { status: u16 },
    /// The request exceeded the configured bound.
    TimedOut,
    /// The connection failed, the settings read failed, or the request could
    /// not be built.
    Failed,
}

impl DeliveryOutcome {
    /// Whether the endpoint produced a legacy-acceptable response.
    pub fn is_accepted(self) -> bool {
        matches!(
            self,
            Self::Delivered { .. } | Self::RedirectNotFollowed { .. }
        )
    }

    /// Response status for the variants that have one.
    pub fn status(self) -> Option<u16> {
        match self {
            Self::Delivered { status }
            | Self::RedirectNotFollowed { status }
            | Self::Rejected { status } => Some(status),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scheme {
    Https,
    #[cfg(test)]
    Http,
}

impl Scheme {
    fn as_str(self) -> &'static str {
        match self {
            Self::Https => "https",
            #[cfg(test)]
            Self::Http => "http",
        }
    }
}

/// A validated delivery destination.
///
/// The stored URL path is an Apps Script capability token, so the manual
/// [`fmt::Debug`] implementation never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct WebhookTarget {
    scheme: Scheme,
    authority: String,
    path_and_query: String,
}

impl fmt::Debug for WebhookTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("WebhookTarget([redacted])")
    }
}

impl WebhookTarget {
    /// Parses a stored settings value and applies the Apps Script allowlist.
    ///
    /// Delegates to [`validate_webhook_url`] so settings writes and delivery
    /// cannot drift apart, then parses the request target with the HTTP client's
    /// own strict URI parser.
    pub fn from_allowlisted(raw: &str) -> Result<Self, WebhookError> {
        let value = validate_webhook_url(raw).map_err(|_| WebhookError::InvalidUrl)?;
        if value.is_empty() {
            return Err(WebhookError::InvalidUrl);
        }

        let (scheme, remainder) = value.split_once("://").ok_or(WebhookError::InvalidUrl)?;
        if !scheme.eq_ignore_ascii_case(ALLOWED_SCHEME) {
            return Err(WebhookError::InvalidUrl);
        }

        let authority_end = remainder.find(['/', '?', '#']).unwrap_or(remainder.len());
        let authority = &remainder[..authority_end];
        if !authority.eq_ignore_ascii_case(ALLOWED_HOST) {
            return Err(WebhookError::InvalidUrl);
        }

        let path_and_more = &remainder[authority_end..];
        if !path_and_more.starts_with(ALLOWED_PATH_PREFIX) {
            return Err(WebhookError::InvalidUrl);
        }
        // Fragments are client-side only and must never be sent.
        let path_and_query = path_and_more.split('#').next().unwrap_or(path_and_more);
        let target = Self {
            scheme: Scheme::Https,
            authority: authority.to_owned(),
            path_and_query: path_and_query.to_owned(),
        };
        target.request_uri()?;
        Ok(target)
    }

    /// Builds a plain-HTTP target bound to a loopback fake server.
    ///
    /// This exists only in test builds. The production constructor can never
    /// produce an `http` target.
    #[cfg(test)]
    pub fn for_local_test(authority: &str, path_and_query: &str) -> Self {
        let target = Self {
            scheme: Scheme::Http,
            authority: authority.to_owned(),
            path_and_query: path_and_query.to_owned(),
        };
        target
            .request_uri()
            .expect("test target must be a valid request URI");
        target
    }

    fn request_uri(&self) -> Result<hyper::Uri, WebhookError> {
        format!(
            "{}://{}{}",
            self.scheme.as_str(),
            self.authority,
            self.path_and_query
        )
        .parse()
        .map_err(|_| WebhookError::InvalidUrl)
    }
}

/// Legacy webhook document posted to Apps Script.
///
/// Field names and types match `src/lib/server/violations.js`. The payload is
/// private because it contains student PII; the manual [`fmt::Debug`]
/// implementation redacts every identifying field so an accidental log line
/// cannot leak it.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookPayload {
    timestamp: String,
    student_name: String,
    nisn: String,
    subject: String,
    violation_type: String,
    total_violations: i64,
    kind: String,
    attempt_id: String,
}

impl fmt::Debug for WebhookPayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebhookPayload")
            .field("kind", &self.kind)
            .field("totalViolations", &self.total_violations)
            .field("studentName", &"[redacted]")
            .field("nisn", &"[redacted]")
            .field("attemptId", &"[redacted]")
            .finish_non_exhaustive()
    }
}

impl WebhookPayload {
    /// Builds a payload from already-committed audit fields.
    ///
    /// `timestamp` must be the legacy display string stored in the `logs`
    /// table, not an arbitrary reformatting of the instant.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        timestamp: impl Into<String>,
        kind: impl Into<String>,
        violation_type: impl Into<String>,
        total_violations: i64,
        attempt_id: impl Into<String>,
        student_name: impl Into<String>,
        nisn: impl Into<String>,
        subject: impl Into<String>,
    ) -> Self {
        Self {
            timestamp: timestamp.into(),
            student_name: student_name.into(),
            nisn: nisn.into(),
            subject: subject.into(),
            violation_type: violation_type.into(),
            total_violations,
            kind: kind.into(),
            attempt_id: attempt_id.into(),
        }
    }

    /// Builds the legacy document from one committed audit event.
    ///
    /// The event is produced by the attempt lifecycle and committed by
    /// [`crate::attempts::repository::AttemptRepository`] before the caller
    /// dispatches it. The display timestamp reproduces the legacy
    /// `toLocaleString('id-ID')` value written to the `logs.timestamp` column.
    pub fn from_event(event: &AttemptEvent) -> Self {
        Self::new(
            legacy_timestamp(event.at),
            event.kind.as_str(),
            event.reason.clone(),
            i64::from(event.total_violations),
            event.attempt_id.clone(),
            event.student_name.clone(),
            event.nisn.clone(),
            event.subject.clone(),
        )
    }
}

/// Indirection over the settings row so dispatcher tests never touch a
/// database and can prove validation happens before any network use.
pub trait WebhookSettings: Send + Sync {
    fn webhook_url<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<String, WebhookError>> + Send + 'a>>;
}

impl WebhookSettings for SettingsRepository {
    fn webhook_url<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<String, WebhookError>> + Send + 'a>> {
        Box::pin(async move {
            self.get()
                .await
                .map(|settings| settings.webhook_url)
                .map_err(|_| WebhookError::SettingsUnavailable)
        })
    }
}

/// One delivery attempt.
///
/// Implementations must retain the legacy properties: POST JSON, no redirect
/// following, bounded duration, and no secret-bearing error text.
pub trait WebhookTransport: Send + Sync {
    fn deliver<'a>(
        &'a self,
        target: &'a WebhookTarget,
        body: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = DeliveryOutcome> + Send + 'a>>;
}

/// Object-safe handle used by request handlers to enqueue committed audit
/// events without depending on the concrete settings or transport types.
///
/// Implementations must be non-blocking: handlers call this after a transaction
/// has committed and before writing the response.
pub trait EventWebhookDispatcher: Send + Sync {
    /// Enqueues one committed event for best-effort delivery.
    ///
    /// Returns `true` when a task was spawned and `false` when no Tokio runtime
    /// is available. Delivery failure is never returned to the caller.
    fn spawn_event(self: Arc<Self>, event: AttemptEvent) -> bool;
}

impl<S, T> EventWebhookDispatcher for WebhookDispatcher<S, T>
where
    S: WebhookSettings + 'static,
    T: WebhookTransport + 'static,
{
    fn spawn_event(self: Arc<Self>, event: AttemptEvent) -> bool {
        let payload = WebhookPayload::from_event(&event);
        self.spawn_after_persist(payload).is_some()
    }
}

/// Enqueues every committed event exactly once.
///
/// Callers pass the `events` from a successful repository result or from a
/// persisted [`crate::attempts::lifecycle::AttemptError`]. The repository has
/// already committed those rows, so this is the only dispatch point and no
/// second attempt is made.
pub fn dispatch_events(
    dispatcher: Option<&Arc<dyn EventWebhookDispatcher>>,
    events: &[AttemptEvent],
) -> usize {
    let Some(dispatcher) = dispatcher else {
        return 0;
    };
    events
        .iter()
        .filter(|event| Arc::clone(dispatcher).spawn_event((*event).clone()))
        .count()
}

/// HTTPS transport using rustls and the operating-system trust roots.
pub struct HttpWebhookTransport<C> {
    client: Client<C, Body>,
    timeout: Duration,
}

/// The production connector type.
pub type HttpsWebhookTransport =
    HttpWebhookTransport<hyper_rustls::HttpsConnector<hyper::client::HttpConnector>>;

impl HttpsWebhookTransport {
    /// Builds the production client.
    ///
    /// Target construction still limits requests to the allowlisted host, so
    /// this connector cannot be redirected elsewhere by a settings value.
    pub fn production() -> Result<Self, WebhookError> {
        let connector = HttpsConnectorBuilder::new()
            .with_native_roots()
            .map_err(|_| WebhookError::ClientUnavailable)?
            .https_only()
            .enable_http1()
            .build();
        Ok(Self::with_connector(connector, DEFAULT_TIMEOUT))
    }
}

impl<C> HttpWebhookTransport<C>
where
    C: Connect + Clone,
{
    /// Builds a transport with an explicitly supplied hyper connector.
    ///
    /// The connector controls TLS roots and connection pooling. Callers that do
    /// not need a custom trust store should use
    /// [`HttpsWebhookTransport::production`].
    pub fn with_connector(connector: C, timeout: Duration) -> Self {
        Self {
            client: Client::builder().build(connector),
            timeout,
        }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

impl<C> WebhookTransport for HttpWebhookTransport<C>
where
    C: Connect + Clone + Send + Sync + 'static,
{
    fn deliver<'a>(
        &'a self,
        target: &'a WebhookTarget,
        body: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = DeliveryOutcome> + Send + 'a>> {
        Box::pin(async move {
            let uri = match target.request_uri() {
                Ok(uri) => uri,
                Err(_) => return DeliveryOutcome::Failed,
            };
            let request = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(CONTENT_TYPE, "application/json")
                .header(CONTENT_LENGTH, body.len())
                .header(USER_AGENT, USER_AGENT_VALUE)
                .body(Body::from(body.to_vec()));
            let Ok(request) = request else {
                return DeliveryOutcome::Failed;
            };

            match tokio::time::timeout(self.timeout, self.client.request(request)).await {
                Ok(Ok(response)) => classify_status(response.status()),
                Ok(Err(_)) => DeliveryOutcome::Failed,
                Err(_) => DeliveryOutcome::TimedOut,
            }
        })
    }
}

fn classify_status(status: StatusCode) -> DeliveryOutcome {
    let code = status.as_u16();
    match code {
        200..=299 => DeliveryOutcome::Delivered { status: code },
        // Apps Script usually answers a successful POST with a redirect. Do not
        // follow it; treat the response itself as acceptable, like the legacy
        // `redirect: 'manual'` fetch.
        300..=399 => DeliveryOutcome::RedirectNotFollowed { status: code },
        _ => DeliveryOutcome::Rejected { status: code },
    }
}

/// Settings-backed, best-effort dispatcher.
///
/// The audit row must be committed before calling this. [`Self::dispatch`] is
/// appropriate in tests and callers that explicitly choose to await delivery;
/// [`Self::spawn_after_persist`] preserves the legacy "do not delay the
/// response" behavior on a best-effort basis.
pub struct WebhookDispatcher<S, T> {
    settings: S,
    transport: T,
}

impl<S, T> WebhookDispatcher<S, T> {
    pub fn new(settings: S, transport: T) -> Self {
        Self {
            settings,
            transport,
        }
    }
}

impl WebhookDispatcher<SettingsRepository, HttpsWebhookTransport> {
    /// Builds the production dispatcher from the shared store.
    pub fn from_store(store: crate::storage::Store, transport: HttpsWebhookTransport) -> Self {
        Self::new(SettingsRepository::new(store), transport)
    }
}

impl<S, T> WebhookDispatcher<S, T>
where
    S: WebhookSettings,
    T: WebhookTransport,
{
    /// Delivers one payload, or returns a sanitized skip/failure outcome.
    ///
    /// The settings read and allowlist check both happen before the transport
    /// is called. An empty or invalid URL never reaches the network.
    pub async fn dispatch(&self, payload: &WebhookPayload) -> DeliveryOutcome {
        let url = match self.settings.webhook_url().await {
            Ok(url) => url,
            Err(_) => return DeliveryOutcome::Failed,
        };
        let url = url.trim();
        if url.is_empty() {
            return DeliveryOutcome::SkippedNoUrl;
        }
        let target = match WebhookTarget::from_allowlisted(url) {
            Ok(target) => target,
            Err(_) => return DeliveryOutcome::SkippedInvalidUrl,
        };
        let body = match serde_json::to_vec(payload) {
            Ok(body) => body,
            Err(_) => return DeliveryOutcome::Failed,
        };
        self.transport.deliver(&target, &body).await
    }
}

impl<S, T> WebhookDispatcher<S, T>
where
    S: WebhookSettings + 'static,
    T: WebhookTransport + 'static,
{
    /// Spawns a best-effort delivery task and returns its handle.
    ///
    /// Returns `None` outside a Tokio runtime. The task may never run if the
    /// instance is frozen or terminated after the response; that is expected
    /// and is why no delivery guarantee is claimed.
    pub fn spawn_after_persist(
        self: &Arc<Self>,
        payload: WebhookPayload,
    ) -> Option<tokio::task::JoinHandle<DeliveryOutcome>> {
        tokio::runtime::Handle::try_current().ok().map(|handle| {
            let dispatcher = Arc::clone(self);
            handle.spawn(async move { dispatcher.dispatch(&payload).await })
        })
    }
}

/// Formats one instant as `D/M/YYYY, HH.MM.SS` in Asia/Jakarta.
///
/// This reproduces the legacy `toLocaleString('id-ID')` display string stored
/// in `logs.timestamp`; the webhook document must carry the same value as the
/// audit row.
fn legacy_timestamp(ms: i64) -> String {
    let shifted = ms.saturating_add(PORTAL_OFFSET_HOURS * MILLIS_PER_HOUR);
    let days = shifted.div_euclid(MILLIS_PER_DAY);
    let in_day = shifted.rem_euclid(MILLIS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let hour = in_day / MILLIS_PER_HOUR;
    let minute = (in_day % MILLIS_PER_HOUR) / MILLIS_PER_MINUTE;
    let second = (in_day % MILLIS_PER_MINUTE) / MILLIS_PER_SECOND;
    format!("{day}/{month}/{year}, {hour:02}.{minute:02}.{second:02}")
}

// Howard Hinnant's civil calendar algorithm, shifted to the Unix epoch.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month as u32, day as u32)
}
