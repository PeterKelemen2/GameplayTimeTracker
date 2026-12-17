//! Cloud server: auth, RBAC, storage, sync API, presence, SGDB proxy, and the web UI.
//!
//! [`Config`] reads the settings, [`db`] opens the pool and runs the migrations, and [`app`] builds the router.
//! `main.rs` puts them together. [`healthcheck`] is the check that the `healthcheck` subcommand runs.

pub mod api;
pub mod assets;
pub mod audit;
pub mod auth;
#[cfg(test)]
mod bindings;
pub mod bootstrap;
pub mod config;
pub mod db;
pub mod error;
pub mod healthcheck;
pub mod invites;
pub mod request_context;
pub mod settings;
#[cfg(test)]
mod testing;
pub mod users;
mod web;

use std::sync::Arc;

use axum::{Router, extract::FromRef, http::Request, middleware, routing::get};
use sqlx::PgPool;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::Level;

pub use assets::{Asset, AssetSource, Embedded};
pub use auth::{Hasher, limits::Limits};
pub use config::{Config, ConfigError};
pub use error::ApiError;

/// What every handler can reach. Cheap to clone.
#[derive(Clone)]
pub struct AppState {
    db: PgPool,
    config: Arc<Config>,
    hasher: Arc<Hasher>,
    limits: Arc<Limits>,
    assets: web::SharedAssets,
}

impl AppState {
    /// `assets` is where the web UI files come from: [`Embedded`] in production, a fake in tests. The rate limits
    /// start empty, on the monotonic clock; `main` also starts their pruner ([`AppState::spawn_housekeeping`]).
    pub fn new(db: PgPool, config: Config, hasher: Arc<Hasher>, assets: impl AssetSource) -> Self {
        Self {
            db,
            config: Arc::new(config),
            hasher,
            limits: Arc::new(Limits::default()),
            assets: Arc::new(assets),
        }
    }

    /// Starts the background work of this state: pruning the rate limits every minute. The task ends when the last
    /// clone of the state is dropped.
    pub fn spawn_housekeeping(&self) -> tokio::task::JoinHandle<()> {
        auth::limits::spawn_pruner(&self.limits)
    }

    /// Replaces the rate limits, for tests that move their clock.
    #[cfg(test)]
    pub(crate) fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = Arc::new(limits);
        self
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn hasher(&self) -> &Hasher {
        &self.hasher
    }

    pub fn db(&self) -> &PgPool {
        &self.db
    }

    pub fn config(&self) -> &Config {
        &self.config
    }
}

impl FromRef<AppState> for PgPool {
    fn from_ref(state: &AppState) -> Self {
        state.db.clone()
    }
}

impl FromRef<AppState> for Arc<Config> {
    fn from_ref(state: &AppState) -> Self {
        state.config.clone()
    }
}

impl FromRef<AppState> for web::SharedAssets {
    fn from_ref(state: &AppState) -> Self {
        state.assets.clone()
    }
}

/// Builds the router.
pub fn app(state: AppState) -> Router {
    // The request log has the method and path only. A query string can carry a secret (for example the setup token).
    let trace = TraceLayer::new_for_http()
        .make_span_with(|request: &Request<_>| {
            tracing::info_span!(
                "request",
                method = %request.method(),
                path = request.uri().path(),
            )
        })
        .on_response(DefaultOnResponse::new().level(Level::INFO));

    Router::new()
        .route("/healthz", get(web::healthz))
        .merge(api::router(state.clone()))
        // Everything else: a 404 for an unknown `/api/...` path, otherwise the web UI.
        .fallback(web::fallback)
        // Runs before every route: the TLS status and the client IP, and the refreshed session cookie.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            request_context::layer,
        ))
        .with_state(state)
        .layer(trace)
}

/// Logs the warnings about the config that do not stop the server.
pub fn warn_about_config(config: &Config) {
    if config.public_url.is_none() {
        tracing::warn!(
            "GTT_PUBLIC_URL is not set: the CSRF check takes the server's origin from the Host header, and the setup \
             link is logged without a host. Set it to the address users open, for example https://gtt.example.com"
        );
    }
}

#[cfg(test)]
mod tests;
