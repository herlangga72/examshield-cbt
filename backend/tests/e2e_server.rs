//! Local end-to-end server harness for Playwright.
//!
//! This is a test-only binary, not the production entry point. It builds the
//! same combined Axum router as `main`, but against an isolated temporary
//! libSQL/SQLite database instead of remote Turso. It is compiled only with
//! the `test-local` feature and does nothing unless explicitly started with
//! `--ignored` and `E2E_*` environment variables.
//!
//! Safety rules:
//!
//! - Never reads `.env`, Turso credentials, or any deployed service.
//! - Binds to `127.0.0.1` only.
//! - Seeds two synthetic accounts from environment values; no default
//!   production credentials are created by the real bootstrap command.
//! - Never prints passwords or the session secret.

#![cfg(feature = "test-local")]

use std::{
    io::Write,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    time::Duration,
};

use examshield_backend::{
    accounts::{AccountRepository, NewAccount},
    auth::Role,
    config::{Config, SecretString},
    router::verify_schema,
    storage::{run_embedded_migrations, Store},
    AppState, Readiness,
};
use tokio::net::TcpListener;

fn required(name: &str) -> String {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => value,
        _ => {
            eprintln!("e2e server configuration error: {name} is required");
            std::process::exit(2);
        }
    }
}

fn with_default(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default.to_owned())
}

async fn seed_account(
    repository: &AccountRepository,
    username: &str,
    password: &str,
    role: Role,
) -> Result<(), String> {
    if repository
        .find_account_by_username(username)
        .await
        .map_err(|error| error.to_string())?
        .is_some()
    {
        return Ok(());
    }
    repository
        .create(NewAccount::with_role(username, password, role))
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Serves the integrated API and SPA until the test runner terminates it.
///
/// Run with:
/// `cargo test --manifest-path backend/Cargo.toml --features test-local \
///  --test e2e_server -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "starts a local HTTP server for Playwright; launched by tests/e2e"]
async fn serve_local_e2e() {
    if let Err(message) = run().await {
        eprintln!("e2e server failed: {message}");
        // The test harness cannot return ExitCode, so panic after an
        // already-sanitized message.
        panic!("e2e server failed");
    }
}

async fn run() -> Result<(), String> {
    let port: u16 = required("E2E_PORT")
        .parse()
        .map_err(|_| "E2E_PORT must be a valid port".to_owned())?;
    if port == 0 {
        return Err("E2E_PORT must not be zero".to_owned());
    }
    let path = PathBuf::from(required("E2E_DB_PATH"));
    let static_dir = PathBuf::from(required("E2E_STATIC_DIR"));
    let allowed_origin = required("E2E_ALLOWED_ORIGIN");
    let session_secret = required("E2E_SESSION_SECRET");
    let exit_pin = required("E2E_EXIT_PIN");
    let google_form_url = required("E2E_GOOGLE_FORM_URL");

    let teacher_username = with_default("E2E_TEACHER_USERNAME", "e2e_teacher");
    let teacher_password = required("E2E_TEACHER_PASSWORD");
    let admin_username = with_default("E2E_SUPERADMIN_USERNAME", "e2e_admin");
    let admin_password = required("E2E_SUPERADMIN_PASSWORD");

    if !static_dir.join("index.html").is_file() {
        return Err(format!(
            "static build not found at {}: run npm run build first",
            static_dir.display()
        ));
    }

    let store = Store::open_local(&path)
        .await
        .map_err(|error| error.to_string())?;
    run_embedded_migrations(&store)
        .await
        .map_err(|error| error.to_string())?;
    verify_schema(&store)
        .await
        .map_err(|error| error.to_string())?;

    let repository = AccountRepository::new(store.clone());
    seed_account(
        &repository,
        &teacher_username,
        &teacher_password,
        Role::Teacher,
    )
    .await?;
    seed_account(
        &repository,
        &admin_username,
        &admin_password,
        Role::Superadmin,
    )
    .await?;

    let config = Config {
        port,
        static_dir,
        session_secret: Some(SecretString::new(session_secret)),
        cookie_secure: false,
        allowed_origins: vec![allowed_origin],
        exit_pin: Some(SecretString::new(exit_pin)),
        google_form_url,
        ..Config::default()
    };

    let state = AppState::with_services(config, Readiness::ready(), store)
        .map_err(|error| error.to_string())?;
    // Match the production serve path, including the periodic bulk refresh.
    state.start_background_tasks();
    let app = examshield_backend::build_router(state);

    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = TcpListener::bind(address)
        .await
        .map_err(|_| "cannot bind local E2E listener".to_owned())?;

    // Printed without credentials so the orchestration script can wait for it.
    println!("E2E_SERVER_READY http://127.0.0.1:{port}");
    std::io::stdout()
        .flush()
        .map_err(|_| "cannot flush readiness line".to_owned())?;

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .map_err(|_| "local E2E server terminated with an error".to_owned())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => tokio::time::sleep(Duration::from_secs(3600)).await,
        }
    };

    #[cfg(not(unix))]
    let terminate = tokio::time::sleep(Duration::from_secs(3600));

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}
