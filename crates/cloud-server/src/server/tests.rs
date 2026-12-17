//! The accept loop over real TCP, with short timeouts.

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

use axum::{Router, extract::ConnectInfo, routing::get};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
};

use super::*;

const REQUEST: &[u8] = b"GET /peer HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";

fn test_router() -> Router {
    Router::new()
        .route(
            "/peer",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.ip().to_string() }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                "done"
            }),
        )
}

fn options(max_connections: usize, header_read_timeout: Duration) -> Options {
    Options {
        max_connections,
        header_read_timeout,
        h2_keep_alive_interval: Duration::from_secs(20),
        h2_keep_alive_timeout: Duration::from_secs(10),
        shutdown_grace: Duration::from_secs(2),
    }
}

struct Running {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Running {
    async fn start(options: Options) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(serve(listener, test_router(), options, async {
            let _ = stopped.await;
        }));
        Self {
            address,
            stop: Some(stop),
            task,
        }
    }

    async fn connect(&self) -> TcpStream {
        TcpStream::connect(self.address).await.unwrap()
    }

    /// Stops accepting, and returns once `serve` returned.
    async fn stop(mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), self.task)
            .await
            .expect("serve returns after the shutdown")
            .unwrap();
    }
}

/// Reads one response: the head, then a body of `Content-Length` bytes. `None` when the connection closes first.
async fn read_response(stream: &mut TcpStream) -> Option<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let text = String::from_utf8_lossy(&buffer).into_owned();
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            if buffer.len() >= end + 4 + length {
                return Some(text);
            }
        }
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
        }
    }
}

/// Waits until the server closes the connection, and returns how long that took. Fails after `limit`.
async fn time_until_closed(stream: &mut TcpStream, limit: Duration) -> Duration {
    let start = Instant::now();
    let mut chunk = [0u8; 1024];
    tokio::time::timeout(limit, async {
        loop {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    })
    .await
    .expect("the server closes the connection");
    start.elapsed()
}

#[tokio::test]
async fn a_request_head_that_never_ends_is_closed_after_the_header_read_timeout() {
    let server = Running::start(options(8, Duration::from_millis(300))).await;
    let mut stream = server.connect().await;
    // Half a request head, and then nothing.
    stream
        .write_all(b"GET /peer HTTP/1.1\r\nHost: 127.0.0.1\r\n")
        .await
        .unwrap();
    let took = time_until_closed(&mut stream, Duration::from_secs(5)).await;
    assert!(took >= Duration::from_millis(250), "{took:?}");

    // A connection that sends nothing at all is closed too: the timeout also covers telling HTTP/1 from HTTP/2.
    let mut silent = server.connect().await;
    time_until_closed(&mut silent, Duration::from_secs(5)).await;
    server.stop().await;
}

#[tokio::test]
async fn an_idle_keep_alive_connection_is_closed_after_the_header_read_timeout() {
    let server = Running::start(options(8, Duration::from_millis(300))).await;
    let mut stream = server.connect().await;
    for _ in 0..2 {
        stream.write_all(REQUEST).await.unwrap();
        let response = read_response(&mut stream).await.expect("a response");
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        // The peer address reaches the handler as `ConnectInfo`.
        assert!(response.ends_with("127.0.0.1"), "{response}");
    }
    let took = time_until_closed(&mut stream, Duration::from_secs(5)).await;
    assert!(took >= Duration::from_millis(250), "{took:?}");
    server.stop().await;
}

#[tokio::test]
async fn at_the_connection_cap_new_connections_wait_until_a_slot_frees() {
    let server = Running::start(options(1, Duration::from_secs(30))).await;
    let mut first = server.connect().await;
    first.write_all(REQUEST).await.unwrap();
    read_response(&mut first).await.expect("a response");

    // The kernel completes the handshake, but the server does not accept the second connection while the first one
    // holds the only slot.
    let mut second = server.connect().await;
    second.write_all(REQUEST).await.unwrap();
    let waiting =
        tokio::time::timeout(Duration::from_millis(500), read_response(&mut second)).await;
    assert!(waiting.is_err(), "no answer while the slot is taken");

    drop(first);
    let response = tokio::time::timeout(Duration::from_secs(5), read_response(&mut second))
        .await
        .expect("an answer once the slot is free")
        .expect("a response");
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    server.stop().await;
}

#[tokio::test]
async fn the_shutdown_lets_a_running_request_finish_and_stops_accepting() {
    let server = Running::start(options(8, Duration::from_secs(30))).await;
    let address = server.address;
    let mut stream = server.connect().await;
    stream
        .write_all(b"GET /slow HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .unwrap();
    // Let the request start, then shut down while it runs.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let reader = tokio::spawn(async move { read_response(&mut stream).await });
    server.stop().await;
    let response = reader
        .await
        .unwrap()
        .expect("the running request is answered");
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with("done"), "{response}");
    assert!(
        TcpStream::connect(address).await.is_err(),
        "no longer listening"
    );
}
