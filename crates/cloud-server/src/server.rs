//! The accept loop: HTTP/1.1 and HTTP/2 (cleartext) on one port, with the connection timeouts, the connection cap
//! and the graceful shutdown of [ADR 0042].
//!
//! `axum::serve` has no header read timeout and no connection cap, so one client could hold any number of
//! connections open by sending a request slowly (slowloris). This loop serves the router with hyper-util's `auto`
//! builder instead:
//!
//! - **Header read timeout**, [`HEADER_READ_TIMEOUT`]: an HTTP/1 connection must send a complete request head within
//!   this time, or it is closed. hyper starts the timer whenever it waits for a request head: at the first request
//!   and again after each response of a keep-alive connection. So the same timeout also closes an idle keep-alive
//!   connection, 10 s after its last response. The `auto` builder applies it while it reads the first bytes to tell
//!   HTTP/1 from HTTP/2, too.
//! - **HTTP/2 keep-alive**: a ping every [`H2_KEEP_ALIVE_INTERVAL`]; a peer that does not answer within
//!   [`H2_KEEP_ALIVE_TIMEOUT`] is dropped. HTTP/2 has no idle timeout: an idle but live HTTP/2 connection keeps its
//!   slot until the client closes it. The cap below bounds that.
//! - **Connection cap**, `GTT_MAX_CONNECTIONS`: each accepted socket holds a semaphore permit until it closes. When
//!   every permit is taken, the loop stops calling `accept`, so new connections wait in the kernel's backlog; it
//!   does not spin.
//! - **Graceful shutdown**: when `shutdown` completes, the loop stops accepting and asks every connection to finish
//!   (HTTP/1: close after the current response; HTTP/2: `GOAWAY`). It waits at most [`SHUTDOWN_GRACE`] for them.
//!
//! The request timeouts (the body and the whole request) are layers of the router ([`crate::app`]).
//!
//! The peer address goes into every request as `ConnectInfo<SocketAddr>`, as `axum::serve` does, for
//! [`crate::request_context`].
//!
//! [ADR 0042]: ../../../docs/decisions/0042-m5-security-review-decisions.md

use std::{future::Future, io, net::SocketAddr, sync::Arc, time::Duration};

use axum::Router;
use hyper_util::{
    rt::{TokioExecutor, TokioIo, TokioTimer},
    server::{conn::auto, graceful::GracefulShutdown},
    service::TowerToHyperService,
};
use tokio::{net::TcpListener, sync::Semaphore};
use tower::Service;

/// How long an HTTP/1 client has to send a request head, also the idle time of a keep-alive connection.
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// How often an HTTP/2 connection is pinged.
pub const H2_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(20);
/// How long an HTTP/2 ping may go unanswered before the connection is closed.
pub const H2_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the shutdown waits for open connections to finish.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);
/// How long the loop pauses after an `accept` error such as "too many open files".
const ACCEPT_ERROR_PAUSE: Duration = Duration::from_secs(1);

/// The settings of [`serve`]. [`Options::new`] gives the production values; tests shorten them.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// The most connections open at once, at least 1.
    pub max_connections: usize,
    pub header_read_timeout: Duration,
    pub h2_keep_alive_interval: Duration,
    pub h2_keep_alive_timeout: Duration,
    pub shutdown_grace: Duration,
}

impl Options {
    /// The production timeouts, with this connection cap.
    pub fn new(max_connections: usize) -> Self {
        Self {
            max_connections: max_connections.max(1),
            header_read_timeout: HEADER_READ_TIMEOUT,
            h2_keep_alive_interval: H2_KEEP_ALIVE_INTERVAL,
            h2_keep_alive_timeout: H2_KEEP_ALIVE_TIMEOUT,
            shutdown_grace: SHUTDOWN_GRACE,
        }
    }

    fn builder(&self) -> auto::Builder<TokioExecutor> {
        let mut builder = auto::Builder::new(TokioExecutor::new());
        builder
            .http1()
            .timer(TokioTimer::new())
            .keep_alive(true)
            .header_read_timeout(self.header_read_timeout);
        builder
            .http2()
            .timer(TokioTimer::new())
            .keep_alive_interval(self.h2_keep_alive_interval)
            .keep_alive_timeout(self.h2_keep_alive_timeout);
        builder
    }
}

/// Serves `router` on `listener` until `shutdown` completes, then drains the open connections for at most
/// [`Options::shutdown_grace`].
pub async fn serve(
    listener: TcpListener,
    router: Router,
    options: Options,
    shutdown: impl Future<Output = ()>,
) {
    let builder = Arc::new(options.builder());
    let permits = Arc::new(Semaphore::new(options.max_connections));
    let graceful = GracefulShutdown::new();
    let mut make_service = router.into_make_service_with_connect_info::<SocketAddr>();
    tokio::pin!(shutdown);

    loop {
        // A free slot first: while every slot is taken, nothing is accepted.
        let permit = tokio::select! {
            () = &mut shutdown => break,
            permit = permits.clone().acquire_owned() => permit.expect("the semaphore is never closed"),
        };
        let (stream, peer) = tokio::select! {
            () = &mut shutdown => break,
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(error) => {
                    if !is_connection_error(&error) {
                        tracing::error!(%error, "cannot accept a connection");
                        tokio::time::sleep(ACCEPT_ERROR_PAUSE).await;
                    }
                    continue;
                }
            },
        };

        let Ok(service) = make_service.call(peer).await;
        let service = TowerToHyperService::new(service);
        let builder = builder.clone();
        let watcher = graceful.watcher();
        tokio::spawn(async move {
            let connection = builder
                .serve_connection_with_upgrades(TokioIo::new(stream), service)
                .into_owned();
            if let Err(error) = watcher.watch(connection).await {
                tracing::debug!(error = %error, %peer, "connection ended with an error");
            }
            drop(permit);
        });
    }

    drop(listener);
    let open = graceful.count();
    if open > 0 {
        tracing::info!(open, "waiting for open connections");
    }
    if tokio::time::timeout(options.shutdown_grace, graceful.shutdown())
        .await
        .is_err()
    {
        tracing::warn!(
            grace_secs = options.shutdown_grace.as_secs(),
            "connections still open after the shutdown grace period; closing them"
        );
    }
}

/// Errors of one connection that `accept` reports; the next `accept` works. Anything else (out of file descriptors,
/// for example) gets a pause, so the loop does not spin.
fn is_connection_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    )
}

#[cfg(test)]
mod tests;
