//! Task B3: one-time superadmin bootstrap against the committed storage
//! adapter and password core.
//!
//! These tests use only an isolated local libSQL file database compiled with
//! the `test-local` feature. They never read `.env`, connect to Turso, or touch
//! a deployed service.

#![cfg(feature = "test-local")]

use std::path::{Path, PathBuf};

use examshield_backend::{
    auth::{password, Role},
    storage::{
        migrate::{embedded_migrations, run_embedded_migrations},
        SqlValue, Store,
    },
};
use tempfile::TempDir;

#[path = "../src/bootstrap.rs"]
mod bootstrap;

use bootstrap::{BootstrapConfig, BootstrapError, BootstrapOutcome};

const WEAK: &str = "short";

fn database_path(dir: &TempDir) -> PathBuf {
    dir.path().join("bootstrap.db")
}

async fn open_store(path: &Path) -> Store {
    Store::open_local(path)
        .await
        .expect("open isolated local database")
}

async fn migrated_store(dir: &TempDir) -> Store {
    let store = open_store(&database_path(dir)).await;
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");
    store
}

fn config(username: &str, password: &str) -> BootstrapConfig {
    BootstrapConfig::from_parts(username, password.to_owned()).expect("valid bootstrap config")
}

async fn count(store: &Store, sql: &str) -> i64 {
    store
        .query_one(sql, &[])
        .await
        .expect("count query")
        .expect("count row")
        .integer("total")
        .expect("integer count")
}

async fn active_superadmins(store: &Store) -> i64 {
    count(
        store,
        "SELECT count(*) AS total FROM accounts WHERE role = 'superadmin' AND active = 1",
    )
    .await
}

#[test]
fn missing_username_is_rejected_without_a_default() {
    let error = BootstrapConfig::from_env_map([("BOOTSTRAP_SUPERADMIN_PASSWORD", "LongEnough!23")])
        .expect_err("username is required");
    assert_eq!(error, BootstrapError::MissingUsername);
}

#[test]
fn missing_password_is_rejected_without_a_default() {
    let error = BootstrapConfig::from_env_map([("BOOTSTRAP_SUPERADMIN_USERNAME", "admin")])
        .expect_err("password is required");
    assert_eq!(error, BootstrapError::MissingPassword);
}

#[test]
fn password_sources_are_mutually_exclusive() {
    let error = BootstrapConfig::from_env_map([
        ("BOOTSTRAP_SUPERADMIN_USERNAME", "admin"),
        ("BOOTSTRAP_SUPERADMIN_PASSWORD", "LongEnough!23"),
        (
            "BOOTSTRAP_SUPERADMIN_PASSWORD_FILE",
            "/run/secrets/superadmin",
        ),
    ])
    .expect_err("two password sources must be rejected");
    assert_eq!(error, BootstrapError::AmbiguousPasswordSource);
}

#[test]
fn empty_secret_values_are_rejected() {
    let error = BootstrapConfig::from_env_map([
        ("BOOTSTRAP_SUPERADMIN_USERNAME", "   "),
        ("BOOTSTRAP_SUPERADMIN_PASSWORD", "LongEnough!23"),
    ])
    .expect_err("empty username");
    assert_eq!(error, BootstrapError::MissingUsername);

    let error = BootstrapConfig::from_env_map([
        ("BOOTSTRAP_SUPERADMIN_USERNAME", "admin"),
        ("BOOTSTRAP_SUPERADMIN_PASSWORD", "   "),
    ])
    .expect_err("empty password");
    assert_eq!(error, BootstrapError::MissingPassword);
}

#[test]
fn usernames_are_normalized_and_validated() {
    let config = BootstrapConfig::from_env_map([
        ("BOOTSTRAP_SUPERADMIN_USERNAME", "  Root.Admin "),
        ("BOOTSTRAP_SUPERADMIN_PASSWORD", "LongEnough!23"),
    ])
    .expect("valid config");
    assert_eq!(config.username(), "root.admin");

    for invalid in ["ab", "admin!", "-admin", "admin name", &"x".repeat(33)] {
        let error = BootstrapConfig::from_parts(invalid, "LongEnough!23".to_owned())
            .expect_err("invalid username");
        assert_eq!(error, BootstrapError::InvalidUsername, "username {invalid}");
    }
}

#[test]
fn weak_or_oversized_passwords_are_rejected() {
    assert_eq!(
        BootstrapConfig::from_parts("admin", WEAK.to_owned()).expect_err("short password"),
        BootstrapError::WeakPassword(password::PasswordPolicyError::TooShort)
    );
    assert_eq!(
        BootstrapConfig::from_parts("admin", "x".repeat(201)).expect_err("long password"),
        BootstrapError::WeakPassword(password::PasswordPolicyError::TooLong)
    );
}

#[test]
fn password_file_is_read_and_only_the_trailing_newline_is_stripped() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("superadmin-password");
    std::fs::write(&path, "  LongEnough!23  \r\n").expect("write secret file");

    let config = BootstrapConfig::from_env_map([
        ("BOOTSTRAP_SUPERADMIN_USERNAME", "admin"),
        (
            "BOOTSTRAP_SUPERADMIN_PASSWORD_FILE",
            path.to_str().expect("utf-8 path"),
        ),
    ])
    .expect("read secret file");
    assert_eq!(
        config.password_secret().expose_secret(),
        "  LongEnough!23  "
    );
}

#[test]
fn missing_or_empty_password_file_fails_closed() {
    let error = BootstrapConfig::from_env_map([
        ("BOOTSTRAP_SUPERADMIN_USERNAME", "admin"),
        (
            "BOOTSTRAP_SUPERADMIN_PASSWORD_FILE",
            "/definitely/not/a/secret",
        ),
    ])
    .expect_err("missing file");
    assert_eq!(error, BootstrapError::PasswordFileUnavailable);

    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("empty");
    std::fs::write(&path, "\n").expect("write empty secret");
    let error = BootstrapConfig::from_env_map([
        ("BOOTSTRAP_SUPERADMIN_USERNAME", "admin"),
        (
            "BOOTSTRAP_SUPERADMIN_PASSWORD_FILE",
            path.to_str().expect("utf-8 path"),
        ),
    ])
    .expect_err("empty file");
    assert_eq!(error, BootstrapError::MissingPassword);
}

#[test]
fn configuration_debug_and_errors_never_contain_the_password() {
    let config = bootstrap::BootstrapConfig::from_parts("admin", "SuperSecret!23".to_owned())
        .expect("valid config");
    let rendered = format!("{config:?}");
    assert!(!rendered.contains("SuperSecret!23"), "{rendered}");
    assert!(rendered.contains("[redacted]"), "{rendered}");

    let error = BootstrapConfig::from_parts("admin", WEAK.to_owned()).expect_err("weak");
    assert!(!error.to_string().contains(WEAK), "{error}");
}

#[tokio::test]
async fn creates_exactly_one_active_superadmin_and_no_sample_data() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&dir).await;
    let input = config("Admin", "SuperSecret!23");

    let outcome = bootstrap::bootstrap_superadmin(&store, &input)
        .await
        .expect("bootstrap");
    let BootstrapOutcome::Created { account_id, .. } = outcome else {
        panic!("first bootstrap must create the account");
    };
    assert!(!account_id.is_empty());
    assert_eq!(active_superadmins(&store).await, 1);
    assert_eq!(
        count(&store, "SELECT count(*) AS total FROM accounts").await,
        1
    );

    let row = store
        .query_one(
            "SELECT username, password_hash, role, active, session_version FROM accounts",
            &[],
        )
        .await
        .expect("read account")
        .expect("account row");
    assert_eq!(row.text("username"), Some("admin"));
    assert_eq!(row.text("role"), Some(Role::Superadmin.as_str()));
    assert_eq!(row.integer("active"), Some(1));
    assert_eq!(row.integer("session_version"), Some(0));

    let hash = row.text("password_hash").expect("password hash");
    assert_ne!(hash, "SuperSecret!23");
    assert!(password::verify_password(hash, "SuperSecret!23"));
    assert!(!password::verify_password(hash, "wrong password"));

    for table in ["exams", "attempts", "logs", "settings"] {
        assert_eq!(
            count(&store, &format!("SELECT count(*) AS total FROM {table}")).await,
            0,
            "bootstrap must not create sample rows in {table}"
        );
    }
}

#[tokio::test]
async fn second_bootstrap_is_idempotent_and_never_rewrites_the_account() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&dir).await;
    let first = config("admin", "SuperSecret!23");

    let BootstrapOutcome::Created {
        account_id: first_id,
        ..
    } = bootstrap::bootstrap_superadmin(&store, &first)
        .await
        .expect("first bootstrap")
    else {
        panic!("expected creation");
    };
    let first_hash = store
        .query_one(
            "SELECT password_hash FROM accounts WHERE id = ?1",
            &[SqlValue::Text(first_id.clone())],
        )
        .await
        .expect("read hash")
        .expect("row")
        .text("password_hash")
        .expect("hash")
        .to_owned();

    let second = config("other", "DifferentSecret!23");
    let outcome = bootstrap::bootstrap_superadmin(&store, &second)
        .await
        .expect("second bootstrap");
    assert_eq!(outcome, BootstrapOutcome::AlreadyBootstrapped);
    assert_eq!(active_superadmins(&store).await, 1);
    assert_eq!(
        count(&store, "SELECT count(*) AS total FROM accounts").await,
        1
    );

    let row = store
        .query_one(
            "SELECT id, username, password_hash FROM accounts WHERE id = ?1",
            &[SqlValue::Text(first_id)],
        )
        .await
        .expect("read account")
        .expect("row");
    assert_eq!(row.text("username"), Some("admin"));
    assert_eq!(row.text("password_hash"), Some(first_hash.as_str()));
}

#[tokio::test]
async fn existing_username_is_rejected_without_overwriting_it() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&dir).await;

    store
        .execute(
            "INSERT INTO accounts (id, username, password_hash, role, active, session_version) \
             VALUES ('teacher-1', 'admin', ?1, 'teacher', 1, 0)",
            &[SqlValue::Text(
                password::hash_password("TeacherSecret!23").expect("hash"),
            )],
        )
        .await
        .expect("insert teacher");
    let teacher_hash = store
        .query_one(
            "SELECT password_hash FROM accounts WHERE id = 'teacher-1'",
            &[],
        )
        .await
        .expect("read")
        .expect("row")
        .text("password_hash")
        .expect("hash")
        .to_owned();

    let error = bootstrap::bootstrap_superadmin(&store, &config("admin", "SuperSecret!23"))
        .await
        .expect_err("username collision");
    assert_eq!(error, BootstrapError::UsernameTaken);
    assert_eq!(active_superadmins(&store).await, 0);
    assert_eq!(
        count(&store, "SELECT count(*) AS total FROM accounts").await,
        1
    );

    let row = store
        .query_one(
            "SELECT password_hash FROM accounts WHERE id = 'teacher-1'",
            &[],
        )
        .await
        .expect("read")
        .expect("row");
    assert_eq!(row.text("password_hash"), Some(teacher_hash.as_str()));
}

#[tokio::test]
async fn bootstrap_requires_the_committed_schema() {
    let dir = TempDir::new().expect("temp dir");
    let store = open_store(&database_path(&dir)).await;

    let error = bootstrap::bootstrap_superadmin(&store, &config("admin", "SuperSecret!23"))
        .await
        .expect_err("schema is missing");
    assert_eq!(error, BootstrapError::SchemaNotReady);
    assert_eq!(
        count(
            &store,
            "SELECT count(*) AS total FROM sqlite_master \
             WHERE type = 'table' AND name = 'accounts'",
        )
        .await,
        0
    );
}

#[tokio::test]
async fn inconsistent_schema_checksum_is_rejected() {
    let dir = TempDir::new().expect("temp dir");
    let store = migrated_store(&dir).await;
    store
        .execute(
            "UPDATE schema_migrations SET checksum = ?1 WHERE version = ?2",
            &[
                SqlValue::Text("0".repeat(64)),
                SqlValue::Text(embedded_migrations()[0].version.to_owned()),
            ],
        )
        .await
        .expect("tamper ledger");

    let error = bootstrap::bootstrap_superadmin(&store, &config("admin", "SuperSecret!23"))
        .await
        .expect_err("checksum mismatch");
    assert_eq!(error, BootstrapError::SchemaMismatch);
    assert_eq!(active_superadmins(&store).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_bootstrap_creates_exactly_one_active_superadmin() {
    const WORKERS: usize = 8;

    let dir = TempDir::new().expect("temp dir");
    let path = database_path(&dir);
    let store = open_store(&path).await;
    run_embedded_migrations(&store)
        .await
        .expect("apply committed migrations");

    let barrier = std::sync::Arc::new(std::sync::Barrier::new(WORKERS));
    let mut tasks = Vec::new();
    for index in 0..WORKERS {
        let path = path.clone();
        let barrier = std::sync::Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            let store = open_store(&path).await;
            tokio::task::spawn_blocking(move || barrier.wait())
                .await
                .expect("barrier");
            let input = config("admin", "SuperSecret!23");
            (index, bootstrap::bootstrap_superadmin(&store, &input).await)
        }));
    }

    let mut created = 0usize;
    let mut already = 0usize;
    let mut failures = Vec::new();
    for task in tasks {
        match task.await.expect("join") {
            (_, Ok(BootstrapOutcome::Created { .. })) => created += 1,
            (_, Ok(BootstrapOutcome::AlreadyBootstrapped)) => already += 1,
            (index, Err(error)) => failures.push((index, error)),
        }
    }

    assert!(
        failures.is_empty(),
        "concurrent bootstrap must not fail: {failures:?}"
    );
    assert_eq!(created, 1, "exactly one worker creates the superadmin");
    assert_eq!(already, WORKERS - 1);
    assert_eq!(active_superadmins(&store).await, 1);
    assert_eq!(
        count(&store, "SELECT count(*) AS total FROM accounts").await,
        1
    );
}
