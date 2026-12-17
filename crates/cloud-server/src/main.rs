//! The cloud server binary: reads the config from the environment, prepares the database and serves.
//!
//! The variables are listed in `cloud_server::config`. `RUST_LOG` sets the log filter; the default is `info`.

use std::{net::SocketAddr, sync::Arc};

use anyhow::Context;
use cloud_server::{AppState, Config, Embedded, Hasher, app, db, warn_about_config};
use tokio::net::TcpListener;
use tracing_subscriber::{EnvFilter, filter::LevelFilter};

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

    let state = AppState::new(pool.clone(), config, hasher, Embedded);
    // Prunes the rate limit state every minute (ADR 0039); ends with the server.
    let housekeeping = state.spawn_housekeeping();
    // The peer address feeds the client IP (`cloud_server::request_context`).
    axum::serve(
        listener,
        app(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .context("server error")?;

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
