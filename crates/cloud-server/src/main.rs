//! The cloud server binary: reads the config from the environment, prepares the database and serves.
//!
//! ```text
//! cloud-server [serve]      serve (the default)
//! cloud-server healthcheck  GET /healthz on this server; exit 0 when it answers 200, otherwise 1 (ADR 0040)
//! ```
//!
//! The variables are listed in `cloud_server::config`. `RUST_LOG` sets the log filter; the default is `info`.

use std::{env, ffi::OsString, process::ExitCode, sync::Arc};

use anyhow::Context;
use cloud_server::{
    AppState, Config, Embedded, Hasher, app, config::bind_from_env, db, healthcheck, server,
    warn_about_config,
};
use tokio::net::TcpListener;
use tracing_subscriber::{EnvFilter, filter::LevelFilter};

const USAGE: &str = "usage: cloud-server [serve | healthcheck]";

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Serve,
    Healthcheck,
}

/// Reads the command line without the program name. The error is the text for stderr.
fn parse_command(mut args: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let command = match args.next() {
        None => return Ok(Command::Serve),
        Some(arg) if arg == "serve" => Command::Serve,
        Some(arg) if arg == "healthcheck" => Command::Healthcheck,
        Some(arg) => {
            return Err(format!("cloud-server: unknown command {arg:?}\n{USAGE}"));
        }
    };
    match args.next() {
        None => Ok(command),
        Some(arg) => Err(format!(
            "cloud-server: unexpected argument {arg:?}\n{USAGE}"
        )),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<ExitCode> {
    match parse_command(env::args_os().skip(1)) {
        Ok(Command::Serve) => {
            serve().await?;
            Ok(ExitCode::SUCCESS)
        }
        Ok(Command::Healthcheck) => Ok(run_healthcheck().await),
        Err(usage) => {
            eprintln!("{usage}");
            Ok(ExitCode::from(2))
        }
    }
}

/// The Docker `HEALTHCHECK`. It reads `GTT_BIND` only: no database URL, no secret files. One line on stderr when
/// the server is not healthy, nothing otherwise.
async fn run_healthcheck() -> ExitCode {
    let result = match bind_from_env() {
        Ok(bind) => healthcheck::check(bind, healthcheck::TIMEOUT)
            .await
            .map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("healthcheck failed: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn serve() -> anyhow::Result<()> {
    // JSON lines on stdout.
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .from_env()
        .context("invalid RUST_LOG")?;
    tracing_subscriber::fmt()
        .json()
        .with_span_list(false)
        .with_env_filter(filter)
        .init();

    let config = Config::from_env().context("invalid configuration")?;

    warn_about_config(&config);

    // Makes the dummy hash, which takes one hash's time.
    let hasher = Arc::new(Hasher::new(config.hash_concurrency)?);

    let pool = db::pool(&config);
    db::prepare(&pool, &config, &hasher).await?;

    let listener = TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("cannot listen on {}", config.bind))?;
    tracing::info!(address = %listener.local_addr()?, "listening");

    let options = server::Options::new(config.max_connections.get());
    let sgdb_client = config
        .sgdb_api_key
        .as_ref()
        .map(|key| cloud_server::sgdb_proxy::client(key.expose()))
        .transpose()
        .context("cannot build the SteamGridDB client")?;
    let mut state = AppState::new(pool.clone(), config, hasher, Embedded);
    if let Some(client) = sgdb_client {
        // ADR 0046: search and game lookup for users without a key of their own.
        tracing::info!("the SteamGridDB proxy is on");
        state = state.with_sgdb(Arc::new(client));
    }
    // Prunes the rate limit state every minute (ADR 0039) and deletes expired grace rows and codes every 10 minutes
    // (ADR 0043); ends with the server.
    let housekeeping = state.spawn_housekeeping();
    // The timeouts, the connection cap and the graceful shutdown (ADR 0042). The peer address feeds the client IP
    // (`cloud_server::request_context`).
    server::serve(listener, app(state), options, shutdown_signal()).await;

    housekeeping.abort();
    pool.close().await;
    tracing::info!("stopped");
    Ok(())
}

/// Completes on Ctrl-C, or on SIGTERM (which is what `docker stop` sends).
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("cannot install the Ctrl-C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("cannot install the SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutting down");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_command(args.iter().map(OsString::from))
    }

    #[test]
    fn no_argument_or_serve_serves() {
        assert_eq!(parse(&[]), Ok(Command::Serve));
        assert_eq!(parse(&["serve"]), Ok(Command::Serve));
    }

    #[test]
    fn healthcheck_is_a_command() {
        assert_eq!(parse(&["healthcheck"]), Ok(Command::Healthcheck));
    }

    #[test]
    fn anything_else_prints_the_usage() {
        for args in [
            &["help"][..],
            &["--help"],
            &["Serve"],
            &["serve", "now"],
            &["healthcheck", "--verbose"],
            &[""],
        ] {
            let text = parse(args).unwrap_err();
            assert!(text.contains(USAGE), "{args:?}: {text}");
        }
    }
}
