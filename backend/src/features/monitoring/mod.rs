//! Task E1 monitoring and dashboard query layer.
//!
//! This module contains only storage reads. It intentionally has no HTTP
//! handlers, router state, authorization checks, or environment access so that
//! the transport layer can wire it later without changing query semantics.
//!
//! Modules:
//!
//! * [`cursor`] — validated opaque keyset cursors and page-size bounds.
//! * [`time`] — Jakarta day ranges and UTC ISO conversion.
//! * [`repository`] — parameterized SQL for attempt pages, delta polls, open
//!   monitoring, exact dashboard counts, and recent logs.
//!
//! # API integration
//!
//! A future handler for `GET /api/attempts` should:
//!
//! 1. Authorize a teacher before calling this module.
//! 2. Build [`repository::TeacherAttemptsRequest`] from `status`, `since`,
//!    `limit` and the additive `cursor` query parameter.
//! 3. Return `attempts`, `serverNow`, `mode`, `nextSince`, and the additive
//!    `nextCursor`/`gap` fields from [`repository::AttemptsPage`].
//! 4. Keep `nextSince` absent while `completion == More`; persist it only after
//!    `Complete`.
//!
//! `GET /api/teacher/monitoring` should call [`repository::MonitoringRepository::open_attempts`],
//! and the dashboard handler should call `dashboard_counts`,
//! `dashboard_active_attempts`, `dashboard_attention_attempts` and
//! `recent_logs` with one captured server clock.
//!
//! # Known limitation
//!
//! Snapshot consistency across independent page requests cannot be proven for
//! updates whose stored `updated_at` moves backwards across the captured
//! watermark. The existing schema has no monotonic revision column. Detected
//! anomalies return [`repository::PageCompletion::Gap`] and never advance the
//! watermark; the residual case is documented in the repository module and
//! must be closed with an additive schema revision before claiming a stronger
//! guarantee in production.

#![allow(unused_imports)]

pub mod cursor;
pub mod query;
pub mod repository;
pub mod time;

pub use cursor::{
    clamp_page_size, CursorError, CursorKey, Listing, SnapshotCursor, CURSOR_VERSION,
    DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE,
};
pub use repository::{
    AttemptsPage, DashboardCounts, GapReason, MonitoringAttempt, MonitoringError, MonitoringLog,
    MonitoringRepository, PageCompletion, PageMode, TeacherAttemptsRequest,
};
pub use time::{format_utc_iso, jakarta_day, normalise_since, parse_utc_iso, JakartaDay};
