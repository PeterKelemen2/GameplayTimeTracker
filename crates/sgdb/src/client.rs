//! The HTTP client for the SteamGridDB API and its image CDN.
//!
//! Everything that comes back is untrusted network input:
//!
//! - Every body is read as a stream and counted. The client stops at the cap (2 MiB for JSON,
//!   20 MiB for an image by default) and never holds more than the cap plus one network chunk. A
//!   `Content-Length` above the cap fails before the body is read; a smaller one is not trusted.
//! - Image URLs come from API responses, but the API is not trusted to name a safe host. A URL
//!   must use HTTPS, the default port, no user info, and a host on [`CDN_HOSTS`]. The check runs
//!   when a list is read, again before a download, on every redirect, and on the final URL.
//! - The API itself follows no redirects; a download follows at most [`Limits::max_redirects`],
//!   each checked like the first URL.
//! - Each call has a total time limit (`tokio::time::timeout` around the request *and* the body),
//!   so a server that sends one byte a second cannot hold a call open.

use std::error::Error as StdError;
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER};
use reqwest::{Response, Url, redirect};
use serde::de::DeserializeOwned;
use tracing::debug;

use crate::model::{
    Asset, AssetKind, DownloadedImage, Envelope, Game, ImageFormat, MAX_LIST_ITEMS, WireAsset,
    WireGame,
};
use crate::{ApiKey, SgdbError, SgdbFuture, SgdbSource};

/// The API base URL. It is a constant: production code cannot point the key at another server.
pub const API_BASE: &str = "https://www.steamgriddb.com/api/v2/";

/// The hosts images may be downloaded from. `cdn2.steamgriddb.com` serves every `url` and `thumb`
/// in current API responses. `cdn.steamgriddb.com` is SGDB's older CDN name: it serves no images
/// itself, and only redirects old-format links (`/grid/<hash>.png`) to `cdn2`. It stays allowed so
/// that such a link still downloads; each redirect hop is checked again. Both are subdomains SGDB
/// runs. The match is exact: no wildcard, no other subdomain, and not `www.steamgriddb.com` (the
/// API host never serves images).
pub const CDN_HOSTS: &[&str] = &["cdn2.steamgriddb.com", "cdn.steamgriddb.com"];

/// The longest search term, in characters (the same cap as the cloud proxy, cloud.md § SGDB
/// proxy).
pub const MAX_TERM_CHARS: usize = 100;

/// The `User-Agent` of every request. It names the app, nothing about the user.
const USER_AGENT: &str = concat!("GameplayTimeTracker/", env!("CARGO_PKG_VERSION"));

/// The most bytes reserved up front for a body, whatever `Content-Length` claims. A server that
/// claims 20 MiB and sends 10 bytes then costs at most this much.
const MAX_PREALLOC: u64 = 1024 * 1024;

/// The longest `Retry-After` that is passed on. A larger value is capped, not trusted.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(3600);

/// Time and size limits. [`Limits::default`] holds the desktop values (desktop.md § Assets); the
/// cloud proxy sets its own (cloud.md § SGDB proxy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// The limit to open a TCP and TLS connection.
    pub connect_timeout: Duration,
    /// The total limit of one API call, body included.
    pub api_timeout: Duration,
    /// The total limit of one image download, redirects and body included.
    pub download_timeout: Duration,
    /// The largest API JSON body.
    pub max_api_bytes: u64,
    /// The largest image.
    pub max_image_bytes: u64,
    /// The most redirects a download follows. `0` refuses every redirect.
    pub max_redirects: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            api_timeout: Duration::from_secs(20),
            download_timeout: Duration::from_secs(60),
            max_api_bytes: 2 * 1024 * 1024,
            max_image_bytes: 20 * 1024 * 1024,
            max_redirects: 3,
        }
    }
}

/// Which hosts and schemes a download may use.
#[derive(Debug)]
struct HostPolicy {
    hosts: Vec<String>,
    /// Test builds only: plain HTTP and any port, to `localhost` and loopback addresses only. The
    /// host must still be on `hosts`.
    plain_http_to_loopback: bool,
}

impl HostPolicy {
    fn check(&self, url: &Url) -> Result<(), SgdbError> {
        let loopback_exception = self.plain_http_to_loopback
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        match url.scheme() {
            "https" => {}
            "http" if loopback_exception => {}
            _ => return Err(SgdbError::DisallowedScheme),
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(SgdbError::DisallowedHost);
        }
        // `Url` lowercases domain names; a trailing dot or an IP literal does not match.
        let host = url.host_str().ok_or(SgdbError::DisallowedHost)?;
        if !self.hosts.iter().any(|allowed| allowed == host) {
            return Err(SgdbError::DisallowedHost);
        }
        // `port()` is `None` for the scheme's default port.
        if url.port().is_some() && !loopback_exception {
            return Err(SgdbError::DisallowedHost);
        }
        Ok(())
    }

    fn allows(&self, url: &str) -> bool {
        Url::parse(url).is_ok_and(|url| self.check(&url).is_ok())
    }
}

/// Carries the reason a redirect was refused through `reqwest`'s error, so that the caller gets
/// [`SgdbError::DisallowedHost`] and not a generic network error.
#[derive(Debug)]
struct RedirectRefused(SgdbError);

impl fmt::Display for RedirectRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "redirect refused: {}", self.0.code())
    }
}

impl StdError for RedirectRefused {}

/// A SteamGridDB client with the user's (or the server admin's) API key.
///
/// Cloning is cheap: the connection pools are shared.
#[derive(Clone)]
pub struct SgdbClient {
    /// API requests: no redirects.
    api: reqwest::Client,
    /// Image downloads: redirects checked by `hosts`, and never the `Authorization` header.
    download: reqwest::Client,
    /// `Bearer <key>`, marked sensitive. The key is kept nowhere else.
    auth: HeaderValue,
    base: Url,
    hosts: Arc<HostPolicy>,
    limits: Limits,
}

impl fmt::Debug for SgdbClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SgdbClient")
            .field("base", &self.base.host_str())
            .field("hosts", &self.hosts.hosts)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl SgdbClient {
    /// A client for the real SteamGridDB API.
    ///
    /// The TLS stack is rustls with the platform's certificate store. It uses the process's
    /// default rustls crypto provider if one is installed, else aws-lc-rs.
    ///
    /// # Errors
    ///
    /// [`SgdbError::Network`] if the TLS stack cannot start (for example, no certificate store).
    pub fn new(key: &ApiKey, limits: Limits) -> Result<Self, SgdbError> {
        let base = Url::parse(API_BASE).expect("API_BASE is a valid URL");
        let hosts = HostPolicy {
            hosts: CDN_HOSTS.iter().map(|&h| h.to_owned()).collect(),
            plain_http_to_loopback: false,
        };
        Self::build(key, base, hosts, limits)
    }

    /// A client for a local mock server. Test builds only (`cfg(test)` or the `test-util`
    /// feature): it takes any base URL, and allows plain HTTP and any port, but only to
    /// `localhost` and loopback addresses. Downloads still pass the host allowlist, which the test
    /// supplies.
    ///
    /// # Errors
    ///
    /// [`SgdbError::InvalidInput`] if `base_url` does not parse, else as [`SgdbClient::new`].
    #[cfg(any(test, feature = "test-util"))]
    pub fn for_tests(
        key: &ApiKey,
        base_url: &str,
        allowed_hosts: &[&str],
        limits: Limits,
    ) -> Result<Self, SgdbError> {
        let base = Url::parse(base_url).map_err(|_| SgdbError::invalid("invalid base URL"))?;
        let hosts = HostPolicy {
            hosts: allowed_hosts.iter().map(|&h| h.to_owned()).collect(),
            plain_http_to_loopback: true,
        };
        Self::build(key, base, hosts, limits)
    }

    fn build(
        key: &ApiKey,
        base: Url,
        hosts: HostPolicy,
        limits: Limits,
    ) -> Result<Self, SgdbError> {
        let https_only = !hosts.plain_http_to_loopback;
        let hosts = Arc::new(hosts);

        let builder = || {
            let builder = reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .connect_timeout(limits.connect_timeout)
                .https_only(https_only)
                .referer(false);
            // A test must not depend on the proxy settings of the machine it runs on.
            if https_only {
                builder
            } else {
                builder.no_proxy()
            }
        };

        let api = builder()
            .redirect(redirect::Policy::none())
            .build()
            .map_err(|e| startup_error(&e))?;

        let policy = Arc::clone(&hosts);
        let max_redirects = limits.max_redirects;
        let download = builder()
            .redirect(redirect::Policy::custom(move |attempt| {
                if let Err(error) = policy.check(attempt.url()) {
                    return attempt.error(RedirectRefused(error));
                }
                // `previous` holds the first URL and every earlier redirect.
                if attempt.previous().len() > max_redirects {
                    return attempt.error(RedirectRefused(SgdbError::bad("too many redirects")));
                }
                attempt.follow()
            }))
            .build()
            .map_err(|e| startup_error(&e))?;

        Ok(Self {
            api,
            download,
            auth: key.bearer_header(),
            base,
            hosts,
            limits,
        })
    }

    /// The limits this client applies.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Searches games by name (`/search/autocomplete/{term}`).
    ///
    /// The term is trimmed and must be 1 to [`MAX_TERM_CHARS`] characters without control
    /// characters. It is percent-encoded as one path segment, so `/`, `?`, `#` and `%` stay part
    /// of the term. Items that fail the checks in [`crate::model`] are left out.
    ///
    /// # Errors
    ///
    /// [`SgdbError::InvalidInput`] for a bad term, else any API error.
    pub async fn search(&self, term: &str) -> Result<Vec<Game>, SgdbError> {
        let term = check_term(term)?;
        let url = self.api_url(&["search", "autocomplete", term], None)?;
        let items: Vec<serde_json::Value> = self.get_json::<Envelope<_>>(url).await?.into_data()?;
        Ok(items
            .into_iter()
            .take(MAX_LIST_ITEMS)
            .filter_map(|item| serde_json::from_value::<WireGame>(item).ok())
            .filter_map(WireGame::into_game)
            .collect())
    }

    /// Gets a game by its SGDB ID (`/games/id/{id}`).
    ///
    /// # Errors
    ///
    /// [`SgdbError::NotFound`] if SGDB has no such game, else any API error.
    pub async fn game(&self, id: u64) -> Result<Game, SgdbError> {
        check_id(id)?;
        let url = self.api_url(&["games", "id", &id.to_string()], None)?;
        let wire: WireGame = self.get_json::<Envelope<_>>(url).await?.into_data()?;
        wire.into_game()
            .ok_or(SgdbError::bad("game without an ID or a name"))
    }

    /// Lists the icons or heroes of a game (`/icons/game/{id}`, `/heroes/game/{id}`), with the
    /// filters of [`AssetKind`]. Items that are flagged, have an image type the kind does not
    /// allow, or a URL off the host allowlist are left out.
    ///
    /// # Errors
    ///
    /// [`SgdbError::NotFound`] if SGDB has no such game, else any API error.
    pub async fn assets(&self, game_id: u64, kind: AssetKind) -> Result<Vec<Asset>, SgdbError> {
        check_id(game_id)?;
        let url = self.api_url(
            &[kind.endpoint(), "game", &game_id.to_string()],
            Some(kind.filter_query()),
        )?;
        let items: Vec<serde_json::Value> = self.get_json::<Envelope<_>>(url).await?.into_data()?;
        Ok(items
            .into_iter()
            .take(MAX_LIST_ITEMS)
            .filter_map(|item| serde_json::from_value::<WireAsset>(item).ok())
            .filter_map(|wire| wire.into_asset(game_id, kind, |url| self.hosts.allows(url)))
            .collect())
    }

    /// Downloads the image of an asset. The URL passes the host allowlist, the response must have
    /// an image `Content-Type` the kind allows, the bytes must start with the magic number of an
    /// allowed format, and the body may not exceed [`Limits::max_image_bytes`]. The bytes are not
    /// decoded here.
    ///
    /// # Errors
    ///
    /// [`SgdbError::DisallowedScheme`] or [`SgdbError::DisallowedHost`] for a URL (or redirect)
    /// off the allowlist, [`SgdbError::TooLarge`] past the cap, [`SgdbError::BadResponse`] for a
    /// body that is not an allowed image, else a network or HTTP error.
    pub async fn download(&self, asset: &Asset) -> Result<DownloadedImage, SgdbError> {
        let url = Url::parse(&asset.url).map_err(|_| SgdbError::bad("invalid image URL"))?;
        self.hosts.check(&url)?;
        let allowed = asset.kind.allowed_formats();
        let max = self.limits.max_image_bytes;

        let work = async {
            let response = self
                .download
                .get(url)
                .send()
                .await
                .map_err(|e| transport_error(&e))?;
            // The redirect policy checked every hop; this catches a gap in that reasoning.
            self.hosts.check(response.url())?;
            check_status(&response, false)?;
            let declared = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(ImageFormat::from_mime);
            if !declared.is_some_and(|f| allowed.contains(&f)) {
                return Err(SgdbError::bad("not an allowed image type"));
            }
            let bytes = read_capped(response, max).await?;
            match ImageFormat::sniff(&bytes) {
                Some(format) if allowed.contains(&format) => Ok(DownloadedImage { format, bytes }),
                _ => Err(SgdbError::bad("not an allowed image type")),
            }
        };
        with_timeout(self.limits.download_timeout, work).await
    }

    /// `base` plus the encoded path segments and a fixed query.
    fn api_url(&self, segments: &[&str], query: Option<&str>) -> Result<Url, SgdbError> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| SgdbError::invalid("invalid base URL"))?
            .pop_if_empty()
            .extend(segments);
        url.set_query(query);
        Ok(url)
    }

    /// One API GET: the key in the `Authorization` header, a capped body, strict JSON.
    async fn get_json<T: DeserializeOwned>(&self, url: Url) -> Result<T, SgdbError> {
        let work = async {
            let response = self
                .api
                .get(url)
                .header(AUTHORIZATION, self.auth.clone())
                .header(ACCEPT, "application/json")
                .send()
                .await
                .map_err(|e| transport_error(&e))?;
            check_status(&response, true)?;
            let body = read_capped(response, self.limits.max_api_bytes).await?;
            serde_json::from_slice::<T>(&body).map_err(|e| {
                debug!(category = ?e.classify(), "SGDB sent JSON that does not parse");
                SgdbError::bad("malformed JSON")
            })
        };
        with_timeout(self.limits.api_timeout, work).await
    }
}

impl SgdbSource for SgdbClient {
    fn search<'a>(&'a self, term: &'a str) -> SgdbFuture<'a, Vec<Game>> {
        Box::pin(SgdbClient::search(self, term))
    }

    fn game(&self, id: u64) -> SgdbFuture<'_, Game> {
        Box::pin(SgdbClient::game(self, id))
    }

    fn assets(&self, game_id: u64, kind: AssetKind) -> SgdbFuture<'_, Vec<Asset>> {
        Box::pin(SgdbClient::assets(self, game_id, kind))
    }

    fn download<'a>(&'a self, asset: &'a Asset) -> SgdbFuture<'a, DownloadedImage> {
        Box::pin(SgdbClient::download(self, asset))
    }
}

fn check_term(term: &str) -> Result<&str, SgdbError> {
    let term = term.trim();
    if term.is_empty() {
        return Err(SgdbError::invalid("The search term is empty"));
    }
    if term.chars().count() > MAX_TERM_CHARS {
        return Err(SgdbError::invalid(
            "The search term is longer than 100 characters",
        ));
    }
    if term.chars().any(char::is_control) {
        return Err(SgdbError::invalid(
            "The search term contains control characters",
        ));
    }
    // A URL parser treats these as "this folder" and "parent folder", even percent-encoded, so
    // they cannot be sent as a path segment.
    if term == "." || term == ".." {
        return Err(SgdbError::invalid("The search term is not valid"));
    }
    Ok(term)
}

fn check_id(id: u64) -> Result<(), SgdbError> {
    if id == 0 {
        return Err(SgdbError::invalid("The SteamGridDB ID is not valid"));
    }
    Ok(())
}

async fn with_timeout<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, SgdbError>>,
) -> Result<T, SgdbError> {
    tokio::time::timeout(limit, work)
        .await
        .unwrap_or(Err(SgdbError::Timeout))
}

/// The error for a non-success status. `api` tells an API call (where 401 and 403 mean a bad key)
/// from a CDN download (where they do not).
fn check_status(response: &Response, api: bool) -> Result<(), SgdbError> {
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    debug!(
        status = status.as_u16(),
        api, "SGDB returned an error status"
    );
    Err(match status.as_u16() {
        401 | 403 if api => SgdbError::Unauthorized,
        404 => SgdbError::NotFound,
        429 => SgdbError::RateLimited {
            retry_after: retry_after(response.headers()),
        },
        code @ 500..=599 => SgdbError::Server { status: code },
        300..=399 => SgdbError::bad("unexpected redirect"),
        _ => SgdbError::bad("unexpected HTTP status"),
    })
}

/// `Retry-After` in seconds, capped. The HTTP-date form is ignored.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let seconds: u64 = headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds).min(MAX_RETRY_AFTER))
}

/// Reads a body up to `limit` bytes. The cap is checked against `Content-Length` before the first
/// byte and against the running count after every chunk, so no more than `limit` bytes are ever
/// kept.
async fn read_capped(mut response: Response, limit: u64) -> Result<Vec<u8>, SgdbError> {
    let declared = response.content_length();
    if declared.is_some_and(|len| len > limit) {
        return Err(SgdbError::TooLarge { limit });
    }
    let reserve = declared.unwrap_or(0).min(limit).min(MAX_PREALLOC);
    let mut body = Vec::with_capacity(usize::try_from(reserve).unwrap_or(0));
    while let Some(chunk) = response.chunk().await.map_err(|e| transport_error(&e))? {
        let total = body.len() as u64 + chunk.len() as u64;
        if total > limit {
            return Err(SgdbError::TooLarge { limit });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Maps a `reqwest` error. Its `Display` can hold the URL, so only the kind is logged.
fn transport_error(error: &reqwest::Error) -> SgdbError {
    let mut source = error.source();
    while let Some(inner) = source {
        if let Some(refused) = inner.downcast_ref::<RedirectRefused>() {
            return refused.0.clone();
        }
        source = inner.source();
    }
    if error.is_timeout() {
        return SgdbError::Timeout;
    }
    debug!(
        connect = error.is_connect(),
        body = error.is_body(),
        request = error.is_request(),
        "SGDB request failed"
    );
    SgdbError::Network
}

fn startup_error(error: &reqwest::Error) -> SgdbError {
    debug!(
        builder = error.is_builder(),
        "could not build the SGDB HTTP client"
    );
    SgdbError::Network
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(plain_http_to_loopback: bool) -> HostPolicy {
        HostPolicy {
            hosts: vec!["cdn2.steamgriddb.com".into(), "localhost".into()],
            plain_http_to_loopback,
        }
    }

    fn check(policy: &HostPolicy, url: &str) -> Result<(), SgdbError> {
        policy.check(&Url::parse(url).unwrap())
    }

    #[test]
    fn production_policy() {
        let p = policy(false);
        assert_eq!(check(&p, "https://cdn2.steamgriddb.com/icon/a.png"), Ok(()));
        assert_eq!(
            check(&p, "https://CDN2.SteamGridDB.com:443/icon/a.png"),
            Ok(())
        );
        for (url, error) in [
            (
                "http://cdn2.steamgriddb.com/a.png",
                SgdbError::DisallowedScheme,
            ),
            (
                "ftp://cdn2.steamgriddb.com/a.png",
                SgdbError::DisallowedScheme,
            ),
            ("file:///etc/passwd", SgdbError::DisallowedScheme),
            ("data:image/png;base64,AAAA", SgdbError::DisallowedScheme),
            ("http://localhost/a.png", SgdbError::DisallowedScheme),
            (
                "https://cdn2.steamgriddb.com:8443/a.png",
                SgdbError::DisallowedHost,
            ),
            (
                "https://user:pw@cdn2.steamgriddb.com/a.png",
                SgdbError::DisallowedHost,
            ),
            (
                "https://cdn2.steamgriddb.com./a.png",
                SgdbError::DisallowedHost,
            ),
            (
                "https://cdn2.steamgriddb.com.evil.example/a.png",
                SgdbError::DisallowedHost,
            ),
            (
                "https://evil.example/cdn2.steamgriddb.com/a.png",
                SgdbError::DisallowedHost,
            ),
            (
                "https://www.steamgriddb.com/a.png",
                SgdbError::DisallowedHost,
            ),
            ("https://127.0.0.1/a.png", SgdbError::DisallowedHost),
        ] {
            assert_eq!(check(&p, url), Err(error), "{url}");
        }
    }

    #[test]
    fn test_policy_allows_plain_http_only_to_loopback() {
        let p = policy(true);
        assert_eq!(check(&p, "http://localhost:1234/a.png"), Ok(()));
        assert_eq!(
            check(&p, "http://cdn2.steamgriddb.com/a.png"),
            Err(SgdbError::DisallowedScheme)
        );
        assert_eq!(
            check(&p, "https://cdn2.steamgriddb.com:8443/a.png"),
            Err(SgdbError::DisallowedHost)
        );
        // Loopback, but not on the allowlist.
        assert_eq!(
            check(&p, "http://127.0.0.1:1234/a.png"),
            Err(SgdbError::DisallowedHost)
        );
    }

    #[test]
    fn search_terms() {
        assert_eq!(check_term("  Half-Life 2 "), Ok("Half-Life 2"));
        assert_eq!(check_term(&"é".repeat(100)).map(str::len), Ok(200));
        for bad in ["", "   ", ".", "..", "a\nb", "a\u{0}", "\u{7f}x"] {
            assert_eq!(
                check_term(bad).unwrap_err().code(),
                "sgdb.invalid_input",
                "{bad:?}"
            );
        }
        assert!(check_term(&"a".repeat(101)).is_err());
    }

    #[test]
    fn retry_after_header() {
        let mut headers = HeaderMap::new();
        assert_eq!(retry_after(&headers), None);
        headers.insert(RETRY_AFTER, HeaderValue::from_static("30"));
        assert_eq!(retry_after(&headers), Some(Duration::from_secs(30)));
        headers.insert(RETRY_AFTER, HeaderValue::from_static("99999999"));
        assert_eq!(retry_after(&headers), Some(MAX_RETRY_AFTER));
        headers.insert(
            RETRY_AFTER,
            HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"),
        );
        assert_eq!(retry_after(&headers), None);
        headers.insert(RETRY_AFTER, HeaderValue::from_static("-5"));
        assert_eq!(retry_after(&headers), None);
    }
}
