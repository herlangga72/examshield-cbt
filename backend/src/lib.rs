//! ExamShield Rust backend library.
//!
//! Task B1 provides the health probes, JSON API namespace placeholder, and
//! static SPA routing shell. Storage, auth, and domain modules follow.

#![forbid(unsafe_code)]

pub mod audit;
pub mod config;
pub mod error;
pub mod features;
pub mod page_loads;
pub mod rate_limit;
pub mod router;
pub mod storage;
pub mod webhook;

pub use features::{accounts, attempts, auth, exams, monitoring, settings};

pub use config::Config;
pub use error::ApiError;
pub use router::{build_router, AppState, Readiness, StaticFiles};
