//! The cloud server binary: reads the config from the environment, sets up logging and serves.
//!
//! - `GTT_BIND`: the address to listen on. Default `0.0.0.0:8080`.
//! - `RUST_LOG`: the log filter. Default `info`.

use std::env::{self, VarError};

use anyhow::Context;
use cloud_server::{Embedded, app};
use tokio::net::TcpListener;
use tracing_subscriber::{EnvFilter, filter::LevelFilter};

const DEFAULT_BIND: &str = "0.0.0.0:8080";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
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

    let bind = match env::var("GTT_BIND") {
        Ok(value) if !value.is_empty() => value,
        Ok(_) | Err(VarError::NotPresent) => DEFAULT_BIND.to_owned(),
        Err(error @ VarError::NotUnicode(_)) => return Err(error).context("invalid GTT_BIND"),
    };
    let listener = TcpListener::bind(&bind)
        .await
        .with_context(|| format!("cannot listen on {bind}"))?;
    tracing::info!(address = %listener.local_addr()?, "listening");

    axum::serve(listener, app(Embedded))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("server error")?;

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
