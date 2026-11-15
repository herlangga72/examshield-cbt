//! Explicit, one-shot schema migration command (Task B3).
//!
//! Connects to the configured remote Turso database and applies the committed
//! migrations through the serialized runner. It reads `TURSO_DATABASE_URL` and
//! `TURSO_AUTH_TOKEN` from the process environment only: it never loads `.env`,
//! accepts secrets on the command line, or prints the URL, token, or SQL.
//!
//! This command does not create an administrator or any seed data. Bootstrap
//! is a separate, idempotent command.

use std::process::ExitCode;

use examshield_backend::{
    config::Config,
    storage::{run_embedded_migrations, Store},
};

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            // Messages come only from sanitized config/storage/migration error
            // types; they never include credentials or SQL text.
            eprintln!("migration failed: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let config = Config::from_env().map_err(|error| error.to_string())?;
    let (Some(database_url), Some(auth_token)) =
        (config.turso_database_url, config.turso_auth_token)
    else {
        return Err(
            "TURSO_DATABASE_URL and TURSO_AUTH_TOKEN must both be set in the environment"
                .to_owned(),
        );
    };

    let store = Store::connect_remote(&database_url, &auth_token)
        .await
        .map_err(|error| error.to_string())?;
    let report = run_embedded_migrations(&store)
        .await
        .map_err(|error| error.to_string())?;

    for version in &report.applied {
        println!("applied {version}");
    }
    println!(
        "migrations complete: {} applied, {} already applied",
        report.applied.len(),
        report.already_applied
    );
    Ok(())
}
