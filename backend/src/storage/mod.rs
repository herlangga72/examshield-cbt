//! Storage adapter boundary.
//!
//! Task B2 selects the official `libsql` Rust client for remote Turso and
//! isolates it behind a small repository type. Production builds use only the
//! remote client; the local SQLite backend is compiled only for tests.

mod turso;

pub use turso::{Row, SqlValue, StorageError, Store, Transaction, TransactionMode};
