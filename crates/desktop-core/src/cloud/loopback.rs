//! The loopback listener of the pairing ([ADR 0044] § PKCE and the loopback listener).
//!
//! Plain tokio, no HTTP framework: the listener reads one request head and answers one static
//! page, and the limits below are easier to see in a few lines of code than in a framework's
//! configuration.
//!
//! - It binds `127.0.0.1`, port 0, only: `redirect_uri = http://127.0.0.1:<port>/cb`.
//! - Each connection gets at most [`LoopbackLimits::max_head`] bytes of request head and
//!   [`LoopbackLimits::read_timeout`] to send it, so a local process cannot hold the listener
//!   with a slow or endless request. Connections are handled side by side.
//! - Exactly one `GET /cb` whose `state` matches (compared in constant time) ends it: with a
//!   `code`, the pairing goes on; with `error=access_denied`, it is cancelled.
//! - Any other request gets a static `404` and the listener keeps listening: a browser's favicon
//!   request or a local scan must not end the pairing.
//! - At most [`LoopbackLimits::max_concurrent`] connections are handled at the same time; a
//!   connection over the cap is closed at once, without an answer. The cap never ends the
//!   pairing: a web page that probes `127.0.0.1` ports can only take a slot for up to
//!   [`LoopbackLimits::read_timeout`], and the listener keeps listening.
//! - After [`LoopbackLimits::lifetime`] (10 minutes) it closes: `cloud.pairing_timeout`.
//! - Every answer is a static page with `Connection: close`. No page echoes the request.
//!
//! [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use protocol::SecretToken;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

/// The limits of the listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LoopbackLimits {
    /// The most bytes of one request head.
    pub(crate) max_head: usize,
    /// The time a connection has to send its head, and then to take the answer.
    pub(crate) read_timeout: Duration,
    /// How long the listener waits for the callback.
    pub(crate) lifetime: Duration,
    /// The most connections it handles at the same time.
    pub(crate) max_concurrent: usize,
}

impl Default for LoopbackLimits {
    fn default() -> Self {
        Self {
            max_head: 8 * 1024,
            read_timeout: Duration::from_secs(5),
            lifetime: Duration::from_secs(10 * 60),
            max_concurrent: 16,
        }
    }
}

/// The longest `code` that is accepted. The server's codes have 43 characters.
const MAX_CODE_LEN: usize = 512;

/// How the browser came back.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Callback {
    /// The user approved: the authorization code.
    Code(SecretToken),
    /// The user chose Deny.
    Denied,
}

/// Why the listener ended without a callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoopbackError {
    /// No callback within the lifetime.
    Timeout,
}

/// A bound listener.
#[derive(Debug)]
pub(crate) struct Loopback {
    listener: TcpListener,
    port: u16,
}

impl Loopback {
    /// Binds `127.0.0.1` on a port the OS picks.
    pub(crate) async fn bind() -> std::io::Result<Self> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
        let port = listener.local_addr()?.port();
        Ok(Self { listener, port })
    }

    /// `http://127.0.0.1:<port>/cb`.
    pub(crate) fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/cb", self.port)
    }

    #[cfg(test)]
    pub(crate) const fn port(&self) -> u16 {
        self.port
    }

    /// Waits for the callback with `state`. The listener closes when this returns (or is
    /// dropped), and any connection still being read is dropped with it.
    pub(crate) async fn wait(
        self,
        state: &SecretToken,
        limits: LoopbackLimits,
    ) -> Result<Callback, LoopbackError> {
        let state: Arc<[u8]> = Arc::from(state.expose().as_bytes());
        let deadline = tokio::time::sleep(limits.lifetime);
        tokio::pin!(deadline);
        let mut refused = 0_u64;
        let mut connections: JoinSet<Option<Callback>> = JoinSet::new();
        loop {
            tokio::select! {
                () = &mut deadline => {
                    tracing::info!("no pairing callback within the time limit");
                    return Err(LoopbackError::Timeout);
                }
                accepted = self.listener.accept() => {
                    match accepted {
                        Ok((stream, _)) if connections.len() >= limits.max_concurrent => {
                            // Over the cap: closed at once. The pairing goes on.
                            drop(stream);
                            refused += 1;
                            if refused.is_power_of_two() {
                                tracing::debug!(refused, "loopback connections over the cap closed");
                            }
                        }
                        Ok((stream, _)) => {
                            connections.spawn(handle(stream, Arc::clone(&state), limits));
                        }
                        Err(error) => {
                            // A failed accept (too many open files, for example) ends nothing.
                            tracing::debug!(%error, "loopback accept failed");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
                Some(joined) = connections.join_next() => {
                    if let Ok(Some(callback)) = joined {
                        return Ok(callback);
                    }
                }
            }
        }
    }
}

/// Reads one request head and answers it. Returns the callback when the request is the one.
async fn handle(
    mut stream: TcpStream,
    state: Arc<[u8]>,
    limits: LoopbackLimits,
) -> Option<Callback> {
    let head =
        match tokio::time::timeout(limits.read_timeout, read_head(&mut stream, limits.max_head))
            .await
        {
            Ok(Ok(Some(head))) => head,
            // Too large: answered like any other wrong request.
            Ok(Ok(None)) => {
                respond(&mut stream, Page::NotFound, limits.read_timeout).await;
                return None;
            }
            // A read error, or too slow: closed without an answer.
            Ok(Err(_)) | Err(_) => return None,
        };
    let callback = parse_callback(&head, &state);
    let page = match &callback {
        Some(Callback::Code(_)) => Page::Connected,
        Some(Callback::Denied) => Page::Cancelled,
        None => Page::NotFound,
    };
    respond(&mut stream, page, limits.read_timeout).await;
    callback
}

/// Reads up to the end of the request head (`\r\n\r\n`). `None` when `max` bytes hold no end.
async fn read_head(stream: &mut TcpStream, max: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut buffer = vec![0_u8; max];
    let mut filled = 0;
    loop {
        if filled == max {
            return Ok(None);
        }
        let read = stream.read(&mut buffer[filled..]).await?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let search_from = filled.saturating_sub(3);
        filled += read;
        if let Some(end) = buffer[search_from..filled]
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
        {
            buffer.truncate(search_from + end);
            return Ok(Some(buffer));
        }
    }
}

/// The callback in a request head, if it is `GET /cb` with the right `state` and either one
/// `code` or `error=access_denied`.
fn parse_callback(head: &[u8], state: &[u8]) -> Option<Callback> {
    let head = std::str::from_utf8(head).ok()?;
    let request_line = head.split("\r\n").next()?;
    let mut parts = request_line.split(' ');
    let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || method != "GET" || !version.starts_with("HTTP/1.") {
        return None;
    }
    let (path, query) = target.split_once('?')?;
    if path != "/cb" || query.contains('#') {
        return None;
    }
    let (mut got_state, mut code, mut error) = (None, None, None);
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let slot = match &*key {
            "state" => &mut got_state,
            "code" => &mut code,
            "error" => &mut error,
            _ => continue,
        };
        if slot.replace(value).is_some() {
            // A parameter twice: not what the server sends.
            return None;
        }
    }
    let got_state = got_state?;
    if !bool::from(got_state.as_bytes().ct_eq(state)) {
        return None;
    }
    match (code, error) {
        (Some(code), None) if !code.is_empty() && code.len() <= MAX_CODE_LEN => {
            Some(Callback::Code(SecretToken::new(code.into_owned())))
        }
        (None, Some(error)) if error == "access_denied" => Some(Callback::Denied),
        _ => None,
    }
}

/// A complete static HTML page from a literal title and text.
macro_rules! static_page {
    ($title:literal, $text:literal) => {
        concat!(
            "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">",
            "<title>",
            $title,
            " - Gameplay Time Tracker</title></head><body><h1>",
            $title,
            "</h1><p>",
            $text,
            "</p></body></html>"
        )
    };
}

/// The static pages of the listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Connected,
    Cancelled,
    NotFound,
}

impl Page {
    fn status_line(self) -> &'static str {
        match self {
            Self::Connected | Self::Cancelled => "HTTP/1.1 200 OK",
            Self::NotFound => "HTTP/1.1 404 Not Found",
        }
    }

    fn body(self) -> &'static str {
        match self {
            Self::Connected => static_page!(
                "Connected",
                "Gameplay Time Tracker is connected to the server. You can close this tab and go back to the app."
            ),
            Self::Cancelled => static_page!(
                "Not connected",
                "The connection was cancelled. You can close this tab and go back to the app."
            ),
            Self::NotFound => static_page!("Not found", "There is nothing here."),
        }
    }
}

/// Writes the page and closes the connection, within `timeout`.
async fn respond(stream: &mut TcpStream, page: Page, timeout: Duration) {
    let body = page.body();
    let response = format!(
        "{}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nContent-Security-Policy: default-src 'none'\r\n\
         Referrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n{body}",
        page.status_line(),
        body.len(),
    );
    let write = async {
        stream.write_all(response.as_bytes()).await?;
        stream.shutdown().await
    };
    if let Err(error) = tokio::time::timeout(timeout, write)
        .await
        .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
    {
        tracing::debug!(%error, "cannot answer on the loopback listener");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = "s7aTe-s7aTe-s7aTe-s7aTe-s7aTe-s7aTe-s7aTe_x";

    fn fast() -> LoopbackLimits {
        LoopbackLimits {
            max_head: 8 * 1024,
            read_timeout: Duration::from_millis(300),
            lifetime: Duration::from_secs(20),
            max_concurrent: 16,
        }
    }

    /// Sends `request` raw and returns the whole answer.
    async fn send(port: u16, request: &[u8]) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        stream.write_all(request).await.expect("write");
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer).await;
        String::from_utf8_lossy(&answer).into_owned()
    }

    fn get(target: &str) -> Vec<u8> {
        format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").into_bytes()
    }

    async fn start(
        limits: LoopbackLimits,
    ) -> (
        u16,
        tokio::task::JoinHandle<Result<Callback, LoopbackError>>,
    ) {
        let loopback = Loopback::bind().await.expect("bind");
        let port = loopback.port();
        assert_eq!(
            loopback.redirect_uri(),
            format!("http://127.0.0.1:{port}/cb")
        );
        let state = SecretToken::new(STATE);
        let task = tokio::spawn(async move { loopback.wait(&state, limits).await });
        (port, task)
    }

    #[tokio::test]
    async fn the_right_callback_ends_it_with_the_code() {
        let (port, task) = start(fast()).await;
        let answer = send(port, &get(&format!("/cb?code=the-code&state={STATE}"))).await;
        assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
        assert!(answer.contains("Connection: close\r\n"));
        assert!(answer.contains("Content-Security-Policy: default-src 'none'"));
        assert!(answer.contains("is connected"));
        assert!(!answer.contains("the-code"), "the page echoes the query");
        assert_eq!(
            task.await.expect("join"),
            Ok(Callback::Code(SecretToken::new("the-code")))
        );
        // The listener is closed.
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }

    #[tokio::test]
    async fn deny_with_the_right_state_cancels() {
        let (port, task) = start(fast()).await;
        let answer = send(
            port,
            &get(&format!("/cb?error=access_denied&state={STATE}")),
        )
        .await;
        assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
        assert!(answer.contains("cancelled"));
        assert_eq!(task.await.expect("join"), Ok(Callback::Denied));
    }

    #[tokio::test]
    async fn wrong_requests_get_a_404_and_the_listener_keeps_listening() {
        let (port, task) = start(fast()).await;
        let wrong: Vec<Vec<u8>> = vec![
            get("/favicon.ico"),
            get(&format!("/cb?code=x&state={STATE}x")),
            get("/cb?code=x&state=wrong"),
            get("/cb?code=x"),
            get(&format!("/cb/?code=x&state={STATE}")),
            get(&format!("/CB?code=x&state={STATE}")),
            get(&format!("/cb?code=x&code=y&state={STATE}")),
            get(&format!("/cb?code=x&state={STATE}&state={STATE}")),
            get(&format!("/cb?code=&state={STATE}")),
            get(&format!("/cb?code=x&error=access_denied&state={STATE}")),
            get(&format!("/cb?error=server_error&state={STATE}")),
            get(&format!("/cb?state={STATE}")),
            format!("POST /cb?code=x&state={STATE} HTTP/1.1\r\n\r\n").into_bytes(),
            format!("HEAD /cb?code=x&state={STATE} HTTP/1.1\r\n\r\n").into_bytes(),
            format!("GET /cb?code=x&state={STATE} HTTP/2\r\n\r\n").into_bytes(),
            b"\xff\xfe\r\n\r\n".to_vec(),
            get(&format!("/cb?code=<script>&state={STATE}<b>")),
        ];
        for request in &wrong {
            let answer = send(port, request).await;
            assert!(
                answer.starts_with("HTTP/1.1 404 Not Found\r\n"),
                "{}: {answer}",
                String::from_utf8_lossy(request)
            );
            assert!(!answer.contains("script"), "the page echoes the request");
            assert!(!answer.contains(STATE), "the page echoes the state");
        }
        assert!(!task.is_finished());
        send(port, &get(&format!("/cb?code=ok&state={STATE}"))).await;
        assert_eq!(
            task.await.expect("join"),
            Ok(Callback::Code(SecretToken::new("ok")))
        );
    }

    #[tokio::test]
    async fn an_oversized_head_is_refused() {
        let (port, task) = start(fast()).await;
        let mut request = format!("GET /cb?code=x&state={STATE} HTTP/1.1\r\n").into_bytes();
        request.extend(std::iter::repeat_n(b'a', 9 * 1024));
        request.extend_from_slice(b"\r\n\r\n");
        let answer = send(port, &request).await;
        assert!(
            answer.starts_with("HTTP/1.1 404") || answer.is_empty(),
            "{answer}"
        );
        assert!(!task.is_finished(), "a large head ends nothing");
        send(port, &get(&format!("/cb?code=ok&state={STATE}"))).await;
        assert!(matches!(task.await.expect("join"), Ok(Callback::Code(_))));
    }

    #[tokio::test]
    async fn a_slow_client_is_cut_off_and_does_not_block_the_callback() {
        let (port, task) = start(fast()).await;
        let mut slow = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        slow.write_all(b"GET /cb?code=x").await.expect("write");
        // While the slow one waits, the real callback gets through.
        let started = std::time::Instant::now();
        send(port, &get(&format!("/cb?code=ok&state={STATE}"))).await;
        assert!(started.elapsed() < Duration::from_millis(250));
        assert!(matches!(task.await.expect("join"), Ok(Callback::Code(_))));
    }

    #[tokio::test]
    async fn a_slow_client_is_closed_after_the_read_timeout() {
        let (port, task) = start(fast()).await;
        let mut slow = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        slow.write_all(b"GET /cb?code=x&st").await.expect("write");
        let started = std::time::Instant::now();
        let mut answer = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(5), slow.read_to_end(&mut answer))
            .await
            .expect("closed by the listener");
        assert!(read.is_ok() || read.is_err());
        assert!(answer.is_empty(), "no answer to a slow client");
        assert!(started.elapsed() >= Duration::from_millis(250));
        assert!(!task.is_finished());
        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn the_listener_closes_after_its_lifetime() {
        let loopback = Loopback::bind().await.expect("bind");
        let state = SecretToken::new(STATE);
        let result = loopback.wait(&state, LoopbackLimits::default()).await;
        assert_eq!(result, Err(LoopbackError::Timeout));
    }

    #[tokio::test]
    async fn many_connections_one_after_another_never_end_the_pairing() {
        let limits = LoopbackLimits {
            max_concurrent: 3,
            ..fast()
        };
        let (port, task) = start(limits).await;
        // Far more than the cap over the listener's life, as a page probing ports would make.
        for _ in 0..100 {
            let answer = send(port, &get("/x")).await;
            assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
        }
        assert!(!task.is_finished());
        send(port, &get(&format!("/cb?code=ok&state={STATE}"))).await;
        assert_eq!(
            task.await.expect("join"),
            Ok(Callback::Code(SecretToken::new("ok")))
        );
    }

    #[tokio::test]
    async fn connections_over_the_concurrent_cap_are_closed_at_once() {
        let limits = LoopbackLimits {
            max_concurrent: 2,
            read_timeout: Duration::from_secs(2),
            ..fast()
        };
        let (port, task) = start(limits).await;
        // Two slow clients hold both slots.
        let mut held = Vec::new();
        for _ in 0..2 {
            let mut slow = TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("connect");
            slow.write_all(b"GET /cb?code=x").await.expect("write");
            held.push(slow);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        // A third one is closed without an answer, long before the read timeout.
        let started = std::time::Instant::now();
        let answer = send(port, &get(&format!("/cb?code=early&state={STATE}"))).await;
        assert!(answer.is_empty(), "{answer}");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!task.is_finished(), "the cap ends nothing");
        // Once a slot is free, the real callback gets through.
        drop(held);
        tokio::time::sleep(Duration::from_millis(100)).await;
        send(port, &get(&format!("/cb?code=ok&state={STATE}"))).await;
        assert_eq!(
            task.await.expect("join"),
            Ok(Callback::Code(SecretToken::new("ok")))
        );
    }

    #[test]
    fn the_pages_are_static() {
        for page in [Page::Connected, Page::Cancelled, Page::NotFound] {
            assert!(page.body().starts_with("<!DOCTYPE html>"));
            assert!(!page.body().contains("<script"));
        }
    }
}
