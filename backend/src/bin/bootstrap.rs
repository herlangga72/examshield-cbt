//! One-time superadmin bootstrap command (Task B3).
//!
//! Reads database configuration, the initial username, and the initial
//! password from the environment or a mounted secret file. It accepts no
//! command-line arguments, loads no `.env` file, prints no credentials, and
//! inserts no sample data.
//!
//! Run the separate migration command first. This command validates that the
//! committed schema is present and then inserts exactly one active superadmin
//! if none exists. Re-running it is a successful no-op.
//!
//! The bootstrap module is included directly because `lib.rs` is owned by the
//! coordinator and not yet wired.

use std::process::ExitCode;

use examshield_backend::{config::Config, storage::Store};

#[path = "../bootstrap.rs"]
mod bootstrap;

use bootstrap::{bootstrap_superadmin, BootstrapConfig, BootstrapOutcome};

#[tokio::main]
async fn main() -> ExitCode {
    if std::env::args_os().len() > 1 {
        eprintln!(
            "bootstrap failed: command-line arguments are not accepted; \
             use environment variables or a mounted secret file"
        );
        return ExitCode::FAILURE;
    }

    match run().await {
        Ok(outcome) => {
            // Outcomes contain no credentials and no account identifiers.
            println!("bootstrap complete: {outcome}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            // Messages come only from sanitized config, bootstrap, and storage
            // error types. They never include credentials or SQL text.
            eprintln!("bootstrap failed: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<BootstrapOutcome, String> {
    let config = Config::from_env().map_err(|error| error.to_string())?;
    let (Some(database_url), Some(auth_token)) =
        (config.turso_database_url, config.turso_auth_token)
    else {
        return Err(
            "TURSO_DATABASE_URL and TURSO_AUTH_TOKEN must both be set in the environment"
                .to_owned(),
        );
    };

    // Validate and read credentials before connecting, so misconfiguration
    // fails without touching the database.
    let bootstrap_config = BootstrapConfig::from_env().map_err(|error| error.to_string())?;

    let store = Store::connect_remote(&database_url, &auth_token)
        .await
        .map_err(|error| error.to_string())?;

    bootstrap_superadmin(&store, &bootstrap_config)
        .await
        .map_err(|error| error.to_string())
}
