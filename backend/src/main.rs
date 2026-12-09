//! ExamShield Rust service entry point.
//!
//! Listens on `$PORT` (Cloud Run) or 8080 and serves health probes, the JSON
//! API namespace, and the SPA static shell.

use std::{
    net::{Ipv4Addr, SocketAddr},
    process::ExitCode,
};

use examshield_backend::router::verify_schema;
use examshield_backend::storage::Store;
use examshield_backend::{build_router, AppState, Config, Readiness};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();

    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            // ConfigError never carries secret values.
            tracing::error!(error = %error, "invalid configuration");
            return ExitCode::FAILURE;
        }
    };

    if let Err(error) = config.validate_for_serve() {
        // ConfigError never carries secret values.
        tracing::error!(error = %error, "incomplete or unsafe deployment configuration");
        return ExitCode::FAILURE;
    }

    let (Some(database_url), Some(auth_token)) = (
        config.turso_database_url.as_deref(),
        config.turso_auth_token.as_ref(),
    ) else {
        // `validate_for_serve` guarantees this; keep the check local so the
        // compiler cannot be satisfied by a future refactor that drops it.
        tracing::error!("remote database configuration is missing");
        return ExitCode::FAILURE;
    };

    let store = match Store::connect_remote(database_url, auth_token).await {
        Ok(store) => store,
        Err(error) => {
            // StorageError is sanitized; it never includes the URL or token.
            tracing::error!(error = %error, "database connection failed");
            return ExitCode::FAILURE;
        }
    };

    if let Err(error) = verify_schema(&store).await {
        // Readiness stays unavailable: the process exits and the orchestrator
        // can restart or alert instead of serving against an unknown schema.
        tracing::error!(error = %error, "database schema verification failed");
        return ExitCode::FAILURE;
    }

    let port = config.port;
    let state = match AppState::with_services(config, Readiness::ready(), store) {
        Ok(state) => state,
        Err(error) => {
            tracing::error!(error = %error, "application service initialization failed");
            return ExitCode::FAILURE;
        }
    };
    // One large read every few seconds replaces one read per student per
    // heartbeat, so the database sees far fewer round trips.
    state.start_background_tasks();
    let app = build_router(state);

    let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
    let listener = match TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(%addr, error = %error, "failed to bind listener");
            return ExitCode::FAILURE;
        }
    };

    tracing::info!(%addr, "examshield backend listening");

    // Supply the socket peer address so trusted-proxy handling can derive a
    // client address. Proxies are honored only when configured through
    // TRUSTED_PROXY_CIDRS or the authenticated edge header.
    match axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(error = %error, "server terminated with an error");
            ExitCode::FAILURE
        }
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("examshield_backend=info,tower_http=info"));
    // Tests or embedders may already have installed a subscriber.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %error, "failed to listen for ctrl-c");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!(error = %error, "failed to listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }

    tracing::info!("shutdown signal received");
}
