//! Transport-free monitoring submodules for revision-query tests.
//!
//! The complete `src/monitoring/mod.rs` also declares the HTTP handlers, which
//! are integrated separately. This shim compiles only the storage/query pieces
//! the revision tests need, while keeping `crate::monitoring::...` paths
//! identical to production.

#![allow(dead_code)]

#[path = "../../src/monitoring/cursor.rs"]
pub mod cursor;
#[path = "../../src/monitoring/repository.rs"]
pub mod repository;
#[path = "../../src/monitoring/time.rs"]
pub mod time;
