//! What the server knows about where a request came from: whether it came over TLS, and the client's IP.
//!
//! [`layer`] is the outermost middleware of every request. It works the values out once, in [`resolve`], and puts a
//! [`RequestContext`] into the request extensions; every consumer (the extractor, the CSRF check, the rate limits,
//! the session cookie, server-info, the security headers) reads it from there. Nothing else looks at the peer
//! address or at forwarding headers.
//!
//! The trusted proxy rules of [ADR 0039]:
//!
//! - Only when the TCP peer (an IPv4-mapped IPv6 peer counts as IPv4) is in `GTT_TRUSTED_PROXIES` are
//!   `X-Forwarded-For` and `X-Forwarded-Proto` read. Otherwise the client is the peer and the request is not TLS.
//! - **Client IP.** Every `X-Forwarded-For` header, joined in order, split at commas, each entry trimmed. The walk
//!   goes from the right: a trusted entry is a proxy hop and the walk goes on, the first untrusted entry is the
//!   client. If every entry is trusted, the leftmost is the client. An entry that does not parse stops the walk, and
//!   the client is the last trusted hop (the peer when it is the rightmost entry). See [`parse_forwarded_ip`] for the
//!   accepted forms.
//! - **TLS.** The rightmost `X-Forwarded-Proto` value, over every such header, is `https` (any case).
//! - The standard `Forwarded` header (RFC 7239) and `X-Forwarded-Host` are never read, not even from a trusted proxy.
//! - A peer outside the list that sends `Forwarded` or any `X-Forwarded-*` header: the headers are ignored, and the
//!   server logs one warning, once per [`AppState`] (one per process: `main` builds one state).
//!
//! The same middleware also sends the session cookie that an extractor refreshed ([`ResponseCookie`]) and adds the
//! security headers ([`crate::hardening`]) to every response.
//!
//! [ADR 0039]: ../../../docs/decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md

use std::{
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use axum::{
    extract::{ConnectInfo, FromRequestParts, Request, State, connect_info::MockConnectInfo},
    http::{HeaderMap, HeaderValue, header, request::Parts},
    middleware::Next,
    response::Response,
};
use ipnet::IpNet;

use crate::{AppState, error::ApiError, hardening, web};

/// Where the request came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestContext {
    /// The client reached the server (or the trusted proxy in front of it) over TLS.
    pub tls: bool,
    /// The client's IP. `None` only when the server runs without connect info, which `main` never does.
    pub client_ip: Option<IpAddr>,
}

/// What [`resolve`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved {
    pub context: RequestContext,
    /// An untrusted peer sent forwarding headers, which were ignored.
    pub ignored_forwarding_headers: bool,
}

/// `X-Forwarded-For` and `X-Forwarded-Proto` are the only ones read; these are what an untrusted peer is warned about.
const X_FORWARDED_PREFIX: &str = "x-forwarded-";
const X_FORWARDED_FOR: &str = "x-forwarded-for";
const X_FORWARDED_PROTO: &str = "x-forwarded-proto";

/// The TCP peer of the request. `MockConnectInfo` is what tests insert instead; the `ConnectInfo` extractor reads it
/// the same way.
fn peer(request: &Request) -> Option<IpAddr> {
    let extensions = request.extensions();
    extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip())
        .or_else(|| {
            extensions
                .get::<MockConnectInfo<SocketAddr>>()
                .map(|MockConnectInfo(addr)| addr.ip())
        })
}

/// Works out the [`RequestContext`] of a request from the TCP peer, the trusted proxies and the headers.
pub fn resolve(trusted: &[IpNet], peer: Option<IpAddr>, headers: &HeaderMap) -> Resolved {
    let Some(peer) = peer.map(|ip| ip.to_canonical()) else {
        return Resolved {
            context: RequestContext {
                tls: false,
                client_ip: None,
            },
            ignored_forwarding_headers: false,
        };
    };
    if !is_trusted(trusted, peer) {
        return Resolved {
            context: RequestContext {
                tls: false,
                client_ip: Some(peer),
            },
            ignored_forwarding_headers: has_forwarding_headers(headers),
        };
    }
    Resolved {
        context: RequestContext {
            tls: forwarded_tls(headers),
            client_ip: Some(client_ip(trusted, peer, headers)),
        },
        ignored_forwarding_headers: false,
    }
}

fn is_trusted(trusted: &[IpNet], ip: IpAddr) -> bool {
    trusted.iter().any(|net| net.contains(&ip))
}

fn has_forwarding_headers(headers: &HeaderMap) -> bool {
    headers
        .keys()
        .any(|name| name == header::FORWARDED || name.as_str().starts_with(X_FORWARDED_PREFIX))
}

/// Every value of every `name` header, in order: the headers joined with commas, split at commas, trimmed. A header
/// value that is not visible ASCII becomes one entry that parses as nothing.
fn list_values<'a>(headers: &'a HeaderMap, name: &str) -> Vec<&'a str> {
    headers
        .get_all(name)
        .iter()
        .flat_map(|value| match value.to_str() {
            Ok(text) => text.split(',').map(str::trim).collect::<Vec<_>>(),
            Err(_) => vec!["\u{fffd}"],
        })
        .collect()
}

/// The client IP behind a trusted peer: see the module docs.
fn client_ip(trusted: &[IpNet], peer: IpAddr, headers: &HeaderMap) -> IpAddr {
    let entries = list_values(headers, X_FORWARDED_FOR);
    // A header with nothing in it adds no hop.
    if entries.iter().all(|entry| entry.is_empty()) {
        return peer;
    }
    let mut last_trusted = peer;
    for entry in entries.iter().rev() {
        let Some(ip) = parse_forwarded_ip(entry) else {
            return last_trusted;
        };
        if !is_trusted(trusted, ip) {
            return ip;
        }
        last_trusted = ip;
    }
    // Every entry is a trusted proxy: the leftmost, where the walk ended.
    last_trusted
}

/// One `X-Forwarded-For` entry as an IP, IPv4-mapped IPv6 as IPv4. Accepted: a bare IPv4 or IPv6 address, `[v6]`,
/// and the forms with a port, `v4:port` and `[v6]:port` (some proxies append the client's port). The port is
/// dropped. Anything else (`unknown`, an RFC 7239 obfuscated name, an empty entry, a host name) is `None`.
///
/// Ports are safe to accept: they change only how an entry parses, not which entry the walk picks, and an entry that
/// no proxy wrote is to the left of every trusted hop anyway.
pub fn parse_forwarded_ip(entry: &str) -> Option<IpAddr> {
    let ip = if let Ok(ip) = entry.parse::<IpAddr>() {
        ip
    } else if let Ok(addr) = entry.parse::<SocketAddr>() {
        addr.ip()
    } else {
        let inner = entry.strip_prefix('[')?.strip_suffix(']')?;
        IpAddr::V6(inner.parse().ok()?)
    };
    Some(ip.to_canonical())
}

/// The rightmost `X-Forwarded-Proto` value is `https`. The trusted peer set it; values to its left may come from the
/// client.
fn forwarded_tls(headers: &HeaderMap) -> bool {
    list_values(headers, X_FORWARDED_PROTO)
        .last()
        .is_some_and(|proto| proto.eq_ignore_ascii_case("https"))
}

/// Logs the warning about forwarding headers from an untrusted peer, the first time only.
fn warn_once(sent: &AtomicBool, peer: Option<IpAddr>) {
    if sent.swap(true, Ordering::Relaxed) {
        return;
    }
    let peer = peer.map_or_else(
        || "an unknown peer".to_owned(),
        |ip| ip.to_canonical().to_string(),
    );
    tracing::warn!(
        "a request from {peer} has X-Forwarded-* or Forwarded headers, but {peer} is not in GTT_TRUSTED_PROXIES, so \
         the headers are ignored. Behind a reverse proxy, set GTT_TRUSTED_PROXIES to the proxy's address: without it \
         every client shares the proxy's IP and its rate limits. This warning is logged once"
    );
}

/// A `Set-Cookie` value that an extractor wants on the response, for example a session cookie with a new `Max-Age`
/// after the sliding expiry moved. [`layer`] adds it, unless the handler set a cookie itself (login, logout): the
/// handler knows better.
#[derive(Debug, Clone, Default)]
pub struct ResponseCookie(Arc<Mutex<Option<HeaderValue>>>);

impl ResponseCookie {
    pub fn set(&self, value: HeaderValue) {
        *self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(value);
    }

    fn take(&self) -> Option<HeaderValue> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }
}

/// The middleware: inserts the [`RequestContext`] and a [`ResponseCookie`] slot, then adds the slot's cookie and the
/// security headers to the response.
pub async fn layer(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    let peer = peer(&request);
    let resolved = resolve(&state.config().trusted_proxies, peer, request.headers());
    if resolved.ignored_forwarding_headers {
        warn_once(state.proxy_warning_sent(), peer);
    }
    let context = resolved.context;
    // `/oauth/token` answers with tokens: no cache may keep them either (ADR 0043).
    let is_api = web::is_api_path(request.uri().path()) || request.uri().path() == "/oauth/token";
    let cookie = ResponseCookie::default();
    request.extensions_mut().insert(context);
    request.extensions_mut().insert(cookie.clone());

    let mut response = next.run(request).await;
    if let Some(value) = cookie.take()
        && !response.headers().contains_key(header::SET_COOKIE)
    {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    hardening::finish_response(response, context.tls, is_api)
}

impl<S: Send + Sync> FromRequestParts<S> for RequestContext {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<RequestContext>()
            .copied()
            .ok_or_else(|| {
                ApiError::internal(anyhow::anyhow!("the request context layer is missing"))
            })
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ResponseCookie {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<ResponseCookie>()
            .cloned()
            .ok_or_else(|| {
                ApiError::internal(anyhow::anyhow!("the request context layer is missing"))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER: &str = "10.0.0.2";

    fn nets(list: &[&str]) -> Vec<IpNet> {
        list.iter().map(|net| net.parse().unwrap()).collect()
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for &(name, value) in pairs {
            map.append(name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    /// The resolved client IP and TLS status from a trusted peer `10.0.0.2`, with the proxies `10.0.0.0/8` and
    /// `2001:db8:ffff::/48`.
    fn from_proxy(pairs: &[(&'static str, &str)]) -> (Option<IpAddr>, bool) {
        let trusted = nets(&["10.0.0.0/8", "2001:db8:ffff::/48"]);
        let resolved = resolve(&trusted, Some(ip(PEER)), &headers(pairs));
        assert!(!resolved.ignored_forwarding_headers);
        (resolved.context.client_ip, resolved.context.tls)
    }

    fn client(xff: &[&str]) -> IpAddr {
        let pairs: Vec<_> = xff
            .iter()
            .map(|value| ("x-forwarded-for", *value))
            .collect();
        from_proxy(&pairs).0.unwrap()
    }

    #[test]
    fn the_client_is_the_rightmost_untrusted_entry() {
        // One proxy.
        assert_eq!(client(&["198.51.100.9"]), ip("198.51.100.9"));
        // The client forged entries on the left; a chain of trusted proxies on the right.
        assert_eq!(
            client(&["1.1.1.1, 198.51.100.9, 10.1.1.1, 10.2.2.2"]),
            ip("198.51.100.9")
        );
        // No spaces, and several headers, joined in order.
        assert_eq!(
            client(&["1.1.1.1,198.51.100.9", "10.1.1.1", " 10.2.2.2 "]),
            ip("198.51.100.9")
        );
        assert_eq!(client(&["10.1.1.1", "198.51.100.9"]), ip("198.51.100.9"));
        // IPv6, bare and in brackets, and a trusted IPv6 proxy.
        assert_eq!(
            client(&["2001:db8:1::5, 2001:db8:ffff::1"]),
            ip("2001:db8:1::5")
        );
        assert_eq!(client(&["[2001:db8:1::5]"]), ip("2001:db8:1::5"));
        // With ports.
        assert_eq!(client(&["198.51.100.9:51234"]), ip("198.51.100.9"));
        assert_eq!(client(&["[2001:db8:1::5]:443"]), ip("2001:db8:1::5"));
        // IPv4-mapped IPv6 counts as IPv4, also for the trust check.
        assert_eq!(client(&["::ffff:198.51.100.9"]), ip("198.51.100.9"));
        assert_eq!(
            client(&["198.51.100.9, ::ffff:10.1.1.1"]),
            ip("198.51.100.9")
        );
    }

    #[test]
    fn when_every_entry_is_trusted_the_leftmost_is_the_client() {
        assert_eq!(client(&["10.9.9.9, 10.1.1.1"]), ip("10.9.9.9"));
        assert_eq!(client(&["10.9.9.9", "10.1.1.1"]), ip("10.9.9.9"));
    }

    #[test]
    fn an_entry_that_does_not_parse_stops_the_walk_at_the_last_trusted_hop() {
        // The garbage is the rightmost entry: the peer itself is the last trusted hop.
        assert_eq!(client(&["198.51.100.9, garbage"]), ip(PEER));
        assert_eq!(client(&["198.51.100.9, 10.1.1.1, unknown"]), ip(PEER));
        // Left of a trusted hop: that hop.
        assert_eq!(client(&["198.51.100.9, garbage, 10.1.1.1"]), ip("10.1.1.1"));
        // An empty entry, a host name, an IPv6 with a port but no brackets, an obfuscated name.
        for bad in [
            "1.1.1.1, , 10.1.1.1",
            "evil.example, 10.1.1.1",
            "2001:db8::1:80:x, 10.1.1.1",
            "_hidden, 10.1.1.1",
        ] {
            assert_eq!(client(&[bad]), ip("10.1.1.1"), "{bad:?}");
        }
        // Left of the first untrusted entry, garbage does not matter.
        assert_eq!(client(&["garbage, 198.51.100.9"]), ip("198.51.100.9"));
    }

    #[test]
    fn without_x_forwarded_for_the_client_is_the_peer() {
        assert_eq!(from_proxy(&[]).0, Some(ip(PEER)));
        assert_eq!(client(&[""]), ip(PEER));
        assert_eq!(client(&[" ", ""]), ip(PEER));
    }

    #[test]
    fn tls_is_the_rightmost_x_forwarded_proto() {
        let tls = |values: &[&str]| {
            let pairs: Vec<_> = values
                .iter()
                .map(|value| ("x-forwarded-proto", *value))
                .collect();
            from_proxy(&pairs).1
        };
        assert!(tls(&["https"]));
        assert!(tls(&["HTTPS"]));
        assert!(tls(&["http, https"]));
        assert!(tls(&["http", " https "]));
        assert!(!tls(&["https, http"]));
        assert!(!tls(&["https", "http"]));
        assert!(!tls(&["http"]));
        assert!(!tls(&["https, "]));
        assert!(!tls(&[]));
        // The standard header is not read.
        assert!(!from_proxy(&[("forwarded", "proto=https")]).1);
    }

    #[test]
    fn an_untrusted_peer_is_the_client_and_its_forwarding_headers_are_ignored() {
        let trusted = nets(&["10.0.0.0/8"]);
        let peer = Some(ip("198.51.100.20"));
        let forged = headers(&[
            ("x-forwarded-for", "1.2.3.4"),
            ("x-forwarded-proto", "https"),
        ]);
        let resolved = resolve(&trusted, peer, &forged);
        assert_eq!(
            resolved.context,
            RequestContext {
                tls: false,
                client_ip: peer
            }
        );
        assert!(resolved.ignored_forwarding_headers);
        for name in [
            "forwarded",
            "x-forwarded-host",
            "x-forwarded-port",
            "X-Forwarded-Proto",
        ] {
            let lone = headers(&[(name, "x")]);
            assert!(
                resolve(&trusted, peer, &lone).ignored_forwarding_headers,
                "{name}"
            );
        }
        assert!(
            !resolve(&trusted, peer, &headers(&[("x-real-ip", "1.2.3.4")]))
                .ignored_forwarding_headers
        );
        // No trusted proxies at all (the default).
        assert!(resolve(&[], peer, &forged).ignored_forwarding_headers);
        // The peer is normalised.
        let mapped = resolve(&[], Some(ip("::ffff:198.51.100.20")), &HeaderMap::new());
        assert_eq!(mapped.context.client_ip, peer);
        let mapped_trusted = resolve(&trusted, Some(ip("::ffff:10.0.0.2")), &forged);
        assert!(mapped_trusted.context.tls);
        // No peer (no connect info).
        assert_eq!(resolve(&trusted, None, &forged).context.client_ip, None);
    }

    #[test]
    fn a_header_that_is_not_text_is_garbage() {
        let trusted = nets(&["10.0.0.0/8"]);
        let mut map = HeaderMap::new();
        map.append("x-forwarded-for", HeaderValue::from_static("198.51.100.9"));
        map.append(
            "x-forwarded-for",
            HeaderValue::from_bytes(b"\xff\xfe").unwrap(),
        );
        let resolved = resolve(&trusted, Some(ip(PEER)), &map);
        assert_eq!(resolved.context.client_ip, Some(ip(PEER)));
    }

    #[test]
    fn the_forwarding_warning_is_logged_once() {
        let flag = AtomicBool::new(false);
        let log = crate::testing::LogCapture::start();
        warn_once(&flag, Some(ip("198.51.100.20")));
        warn_once(&flag, Some(ip("198.51.100.21")));
        let text = log.text();
        assert_eq!(text.matches("logged once").count(), 1, "{text}");
        assert!(text.contains("198.51.100.20"));
        assert!(!text.contains("198.51.100.21"));
    }
}
