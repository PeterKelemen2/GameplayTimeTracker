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
pub mod devices;
pub mod error;
pub mod games;
pub mod hardening;
pub mod healthcheck;
pub mod invites;
pub mod oauth;
pub mod request_context;
pub mod reset_password;
pub mod server;
pub mod settings;
pub mod sgdb_proxy;
pub mod stats;
#[cfg(test)]
mod testing;
pub mod users;
mod web;

use std::sync::{Arc, atomic::AtomicBool};

use axum::{
    Router,
    extract::{DefaultBodyLimit, FromRef},
    http::{Request, StatusCode},
    middleware,
    routing::{get, post},
};
use sqlx::PgPool;
use tower_http::{
    timeout::{RequestBodyTimeoutLayer, TimeoutLayer},
    trace::{DefaultOnResponse, TraceLayer},
};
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
    /// The SGDB proxy, when the server has a key ([`AppState::with_sgdb`]).
    sgdb: Option<Arc<sgdb_proxy::SgdbProxy>>,
    /// Set once the warning about forwarding headers from an untrusted peer was logged ([`request_context`]).
    proxy_warning_sent: Arc<AtomicBool>,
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
            sgdb: None,
            proxy_warning_sent: Arc::default(),
        }
    }

    /// Turns the SGDB proxy on with this upstream: `main` passes [`sgdb_proxy::client`] when `GTT_SGDB_API_KEY` is
    /// set, tests a fake.
    pub fn with_sgdb(self, upstream: Arc<dyn sgdb::SgdbSource>) -> Self {
        let proxy = sgdb_proxy::SgdbProxy::new(self.db.clone(), upstream);
        self.with_sgdb_proxy(proxy)
    }

    /// Turns the SGDB proxy on with this proxy, for tests that set its upstream limit.
    pub fn with_sgdb_proxy(mut self, proxy: sgdb_proxy::SgdbProxy) -> Self {
        self.sgdb = Some(Arc::new(proxy));
        self
    }

    /// The SGDB proxy, if it is on.
    pub fn sgdb(&self) -> Option<&Arc<sgdb_proxy::SgdbProxy>> {
        self.sgdb.as_ref()
    }

    /// Starts the background work of this state: pruning the rate limits every minute, deleting expired grace rows
    /// and authorization codes every 10 minutes ([`oauth::spawn_cleanup`]), old SGDB cache rows daily
    /// ([`sgdb_proxy::spawn_cleanup`]), and, with the proxy on, checking unverified catalog games hourly
    /// ([`games::spawn_verifier`]). `main` aborts them at shutdown.
    pub fn spawn_housekeeping(&self) -> Housekeeping {
        let mut tasks = vec![
            auth::limits::spawn_pruner(&self.limits),
            oauth::spawn_cleanup(self.db.clone()),
            sgdb_proxy::spawn_cleanup(self.db.clone()),
        ];
        if let Some(proxy) = &self.sgdb {
            tasks.push(games::spawn_verifier(self.db.clone(), proxy.clone()));
        }
        Housekeeping(tasks)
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

    pub(crate) fn proxy_warning_sent(&self) -> &AtomicBool {
        &self.proxy_warning_sent
    }
}

/// The background tasks of [`AppState::spawn_housekeeping`].
#[derive(Debug)]
pub struct Housekeeping(Vec<tokio::task::JoinHandle<()>>);

impl Housekeeping {
    /// Stops every task.
    pub fn abort(&self) {
        for task in &self.0 {
            task.abort();
        }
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

    // The layers, from the outside in. axum runs the last `.layer` first.
    //
    // 1. trace: the request span (method and path).
    // 2. request context: the client IP and the TLS status ([ADR 0039]), which every layer below needs. It is the
    //    outermost of ours, so the security headers and the JSON 413 cover every response, also the 413 and 429
    //    that the layers below answer without a handler.
    // 3. request timeout, 30 s ([ADR 0042]): a plain 408 that 2 turns into `408 request.timeout`.
    // 4. general rate limiter: cheap, and before anything reads a body, so a flood (also of oversized bodies) is
    //    refused at once. It needs the client IP from 2.
    // 5. body timeout, 10 s between two parts of the body ([ADR 0042]): [`api::ApiJson`] answers a stalled body
    //    with `408 request.timeout`.
    // 6. body limit, 64 KiB, 256 KiB on the batch routes: [`hardening::limit_body`] refuses a large `Content-Length`
    //    before any handler runs and caps a streamed body; `DefaultBodyLimit` is the extractors' limit, raised on the
    //    batch routes themselves ([`hardening::LARGE_BODY_PATHS`]).
    // 7. CSRF, on the API routes only (`route_layer` in [`api::router`]), then the handlers.
    //
    // The connection timeouts (the request head, idle keep-alive) are in [`server`].
    //
    // [ADR 0039]: ../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md
    // [ADR 0042]: ../../../docs/decisions/0042-m5-security-review-decisions.md
    Router::new()
        .route("/healthz", get(web::healthz))
        // Not under `/api/`: no CSRF check, and it never reads cookies (ADR 0043). Its own per-IP limit.
        .route("/oauth/token", post(oauth::token::token))
        .merge(api::router(state.clone()))
        // Everything else: a 404 for an unknown `/api/...` path, otherwise the web UI.
        .fallback(web::fallback)
        .layer(DefaultBodyLimit::max(hardening::BODY_LIMIT))
        .layer(middleware::from_fn(hardening::limit_body))
        .layer(RequestBodyTimeoutLayer::new(
            hardening::REQUEST_BODY_TIMEOUT,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::limits::general,
        ))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            hardening::REQUEST_TIMEOUT,
        ))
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
            "GTT_PUBLIC_URL is not set: the CSRF check takes the server's origin from the Host header, but only when \
             it is an IP address or localhost, and the setup link is logged without a host. To reach the server by a \
             host name, set GTT_PUBLIC_URL to the address users open, for example https://gtt.example.com"
        );
    }
}

#[cfg(test)]
mod tests;
