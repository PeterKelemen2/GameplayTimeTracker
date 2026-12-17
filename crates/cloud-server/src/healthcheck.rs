//! The container healthcheck: `cloud-server healthcheck` ([ADR 0040]).
//!
//! The runtime image has no shell and no `curl`, so the binary checks itself. It sends `GET /healthz` over a plain TCP
//! connection to the address that `GTT_BIND` names and succeeds on a `200` status line. `/healthz` answers `200` only
//! when the database answers, so a server without its database counts as unhealthy.
//!
//! The check needs only `GTT_BIND` ([`crate::config::bind_from_env`]), not the database URL or any other setting.
//!
//! [ADR 0040]: ../../../docs/decisions/0040-docker-image-and-example-compose.md

use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use thiserror::Error;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

/// The most time the whole check may take: connect, request and the status line. A little over the 2 s that
/// `/healthz` itself waits for the database.
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// The status line is the only part of the answer that the check reads. A line longer than this is not a status line.
const MAX_STATUS_LINE: usize = 256;

/// Why the server counts as unhealthy. The messages are one line, for stderr.
#[derive(Debug, Error)]
pub enum HealthError {
    #[error("no answer from {addr} within {} s", .limit.as_secs_f32())]
    Timeout { addr: SocketAddr, limit: Duration },
    #[error("cannot connect to {addr}: {source}")]
    Connect { addr: SocketAddr, source: io::Error },
    #[error("cannot talk to {addr}: {source}")]
    Io { addr: SocketAddr, source: io::Error },
    #[error("{addr} did not answer with an HTTP status line")]
    NotHttp { addr: SocketAddr },
    #[error("GET /healthz on {addr} answered {status}")]
    Status { addr: SocketAddr, status: u16 },
}

/// The address that the check connects to, for a server that listens on `bind`.
///
/// An unspecified address (`0.0.0.0` or `[::]`) means "every interface", so the check uses the loopback address of the
/// same family. A specific address is used as it is: the server does not listen on loopback then.
pub fn target(bind: SocketAddr) -> SocketAddr {
    match bind {
        SocketAddr::V4(addr) if addr.ip().is_unspecified() => {
            SocketAddr::from((Ipv4Addr::LOCALHOST, addr.port()))
        }
        SocketAddr::V6(addr) if addr.ip().is_unspecified() => {
            SocketAddr::from((Ipv6Addr::LOCALHOST, addr.port()))
        }
        specific => specific,
    }
}

/// Checks the server that listens on `bind`. Gives up after `limit`.
pub async fn check(bind: SocketAddr, limit: Duration) -> Result<(), HealthError> {
    let addr = target(bind);
    timeout(limit, request(addr))
        .await
        .map_err(|_| HealthError::Timeout { addr, limit })?
}

async fn request(addr: SocketAddr) -> Result<(), HealthError> {
    let mut stream = TcpStream::connect(addr)
        .await
        .map_err(|source| HealthError::Connect { addr, source })?;
    let io_error = |source| HealthError::Io { addr, source };

    // `Connection: close`: the check reads one line and drops the connection.
    let request = format!(
        "GET /healthz HTTP/1.1\r\nHost: {addr}\r\nUser-Agent: cloud-server-healthcheck\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(io_error)?;

    // Read until the end of the first line, the end of the answer, or the size limit.
    let mut head = Vec::with_capacity(64);
    let mut chunk = [0u8; 64];
    while !head.contains(&b'\n') && head.len() < MAX_STATUS_LINE {
        let n = stream.read(&mut chunk).await.map_err(io_error)?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&chunk[..n]);
    }

    match status_code(&head) {
        Some(200) => Ok(()),
        Some(status) => Err(HealthError::Status { addr, status }),
        None => Err(HealthError::NotHttp { addr }),
    }
}

/// The status code of the first line of an HTTP/1.x answer (`HTTP/1.1 200 OK`), or `None` when the bytes do not start
/// with a status line.
fn status_code(head: &[u8]) -> Option<u16> {
    let line = head.split(|&byte| byte == b'\n').next()?;
    let line = std::str::from_utf8(line).ok()?.trim_end_matches('\r');
    let mut parts = line.split(' ');
    if !parts.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let code = parts.next()?;
    if code.len() != 3 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    code.parse().ok()
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    fn addr(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    #[test]
    fn an_unspecified_address_becomes_loopback_of_the_same_family() {
        assert_eq!(target(addr("0.0.0.0:8080")), addr("127.0.0.1:8080"));
        assert_eq!(target(addr("[::]:9000")), addr("[::1]:9000"));
    }

    #[test]
    fn a_specific_address_is_used_as_it_is() {
        for bind in [
            "127.0.0.1:8080",
            "192.168.1.10:8080",
            "172.30.0.5:80",
            "[::1]:8080",
            "[fd00::5]:8080",
            "[fe80::1%3]:8080",
        ] {
            assert_eq!(target(addr(bind)), addr(bind), "{bind}");
        }
    }

    #[test]
    fn only_a_200_status_line_has_the_code_200() {
        for (head, code) in [
            ("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok", Some(200)),
            ("HTTP/1.1 200\r\n", Some(200)),
            ("HTTP/1.0 200 OK\n", Some(200)),
            ("HTTP/1.1 200 OK", Some(200)),
            ("HTTP/1.1 503 Service Unavailable\r\n\r\n", Some(503)),
            ("HTTP/1.1 404 Not Found\r\n", Some(404)),
            ("HTTP/1.1 301 Moved\r\n", Some(301)),
        ] {
            assert_eq!(status_code(head.as_bytes()), code, "{head:?}");
        }
    }

    #[test]
    fn anything_else_is_not_a_status_line() {
        for head in [
            "",
            "\r\n",
            "HTTP/1.1",
            "HTTP/1.1 ",
            "HTTP/1.1 20 OK\r\n",
            "HTTP/1.1 2000 OK\r\n",
            "HTTP/1.1 20x OK\r\n",
            "HTTP/1.1 +200 OK\r\n",
            "HTTP/2 200\r\n",
            "HTTP/1.1  200 OK\r\n",
            "SSH-2.0-OpenSSH_9.9\r\n",
            "200 OK\r\n",
            "\u{0}\u{1}\u{2}",
        ] {
            assert_eq!(status_code(head.as_bytes()), None, "{head:?}");
        }
        assert_eq!(status_code(&[0xff, 0xfe, b'\n']), None);
    }

    /// Serves one connection with `answer`, written byte for byte, then closes it. Returns the address and the
    /// request that the client sent.
    async fn serve_once(answer: &'static str) -> (SocketAddr, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 256];
            while !request.ends_with(b"\r\n\r\n") {
                let n = stream.read(&mut chunk).await.unwrap();
                assert_ne!(n, 0, "the client closed before it finished the request");
                request.extend_from_slice(&chunk[..n]);
            }
            stream.write_all(answer.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });
        (addr, task)
    }

    #[tokio::test]
    async fn a_200_answer_is_healthy_and_the_request_is_a_plain_get() {
        let (addr, server) = serve_once("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok").await;
        check(addr, TIMEOUT).await.unwrap();

        let request = server.await.unwrap();
        assert!(
            request.starts_with("GET /healthz HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains(&format!("Host: {addr}\r\n")), "{request}");
        assert!(request.contains("Connection: close\r\n"), "{request}");
    }

    #[tokio::test]
    async fn a_503_answer_is_unhealthy() {
        let (addr, _server) = serve_once("HTTP/1.1 503 Service Unavailable\r\n\r\n").await;
        let error = check(addr, TIMEOUT).await.unwrap_err();
        assert!(matches!(error, HealthError::Status { status: 503, .. }));
        assert_eq!(
            error.to_string(),
            format!("GET /healthz on {addr} answered 503")
        );
    }

    #[tokio::test]
    async fn an_answer_that_is_not_http_is_unhealthy() {
        for answer in ["", "garbage\r\n", "HTTP/1.1 OK\r\n"] {
            let (addr, _server) = serve_once(answer).await;
            let error = check(addr, TIMEOUT).await.unwrap_err();
            assert!(
                matches!(error, HealthError::NotHttp { .. }),
                "{answer:?}: {error}"
            );
        }
    }

    #[tokio::test]
    async fn a_closed_port_is_unhealthy() {
        // Bind and drop, so the port is free and nothing listens on it.
        let addr = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        let error = check(addr, TIMEOUT).await.unwrap_err();
        assert!(matches!(error, HealthError::Connect { .. }), "{error}");
        assert!(!error.to_string().contains('\n'));
    }

    #[tokio::test]
    async fn a_server_that_never_answers_times_out() {
        // The listener accepts into the backlog but nobody reads or writes.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let error = check(addr, Duration::from_millis(200)).await.unwrap_err();
        assert!(matches!(error, HealthError::Timeout { .. }), "{error}");
        assert_eq!(
            error.to_string(),
            format!("no answer from {addr} within 0.2 s")
        );
    }
}
