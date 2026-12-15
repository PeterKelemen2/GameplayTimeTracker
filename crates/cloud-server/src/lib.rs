//! Cloud server: auth, RBAC, storage, sync API, presence, SGDB proxy, and the web UI.
//!
//! M0 serves the web UI and nothing else. [`app`] builds the router. `main.rs` reads the config and serves it.

pub mod assets;
pub mod error;
mod web;

use std::sync::Arc;

use axum::{Router, http::Request, routing::get};
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::Level;

pub use assets::{Asset, AssetSource, Embedded};
pub use error::ApiError;

/// Builds the router. `assets` is where the web UI files come from: [`Embedded`] in production, a fake in tests.
pub fn app(assets: impl AssetSource) -> Router {
    let assets: web::SharedAssets = Arc::new(assets);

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
        .with_state(assets)
        .layer(trace)
}

#[cfg(test)]
mod tests;
