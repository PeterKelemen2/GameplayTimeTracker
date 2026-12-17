//! Cloud server: auth, RBAC, storage, sync API, presence, SGDB proxy, and the web UI.
//!
//! [`Config`] reads the settings, [`db`] opens the pool and runs the migrations, and [`app`] builds the router.
//! `main.rs` puts them together.

pub mod assets;
pub mod config;
pub mod db;
pub mod error;
#[cfg(test)]
mod testing;
mod web;

use std::sync::Arc;

use axum::{Router, extract::FromRef, http::Request, routing::get};
use sqlx::PgPool;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::Level;

pub use assets::{Asset, AssetSource, Embedded};
pub use config::{Config, ConfigError};
pub use error::ApiError;

/// What every handler can reach. Cheap to clone.
#[derive(Clone)]
pub struct AppState {
    db: PgPool,
    config: Arc<Config>,
    assets: web::SharedAssets,
}

impl AppState {
    /// `assets` is where the web UI files come from: [`Embedded`] in production, a fake in tests.
    pub fn new(db: PgPool, config: Config, assets: impl AssetSource) -> Self {
        Self {
            db,
            config: Arc::new(config),
            assets: Arc::new(assets),
        }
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
        // Everything else: a 404 for an unknown `/api/...` path, otherwise the web UI.
        .fallback(web::fallback)
        .with_state(state)
        .layer(trace)
}

#[cfg(test)]
mod tests;
