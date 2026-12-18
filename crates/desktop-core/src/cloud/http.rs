//! The HTTP client of the cloud API ([ADR 0044], [ADR 0047]).
//!
//! Everything the server sends is untrusted network input:
//!
//! - Each call has one time limit around the request *and* the body (10 s by default), so a server
//!   that sends one byte a second cannot hold a call open.
//! - A body is read as a stream and counted, and the call stops at the cap (64 KiB by default). A
//!   `Content-Length` above the cap fails before the body is read.
//! - No redirect is followed: a `3xx` is a bad response. The token and the address therefore
//!   never move to another host.
//! - No system proxy: the desktop talks to the address the user confirmed.
//! - TLS is rustls with the platform's certificate store. Plain `http` is allowed ([ADR 0003]):
//!   the address comes from the user, who confirmed the plain-HTTP warning.
//!
//! The bearer token goes into a header marked sensitive, and no error or log line holds it.
//!
//! [ADR 0003]: ../../../../docs/decisions/0003-plain-http-allowed.md
//! [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
//! [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md

use std::sync::OnceLock;
use std::time::Duration;

use protocol::{SecretToken, ServerInfo};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::{Method, StatusCode, redirect};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::url::ServerUrl;
use crate::error::{CloudFailure, CoreError, CoreResult};

/// The version of this desktop, as sent in `client_version` and checked against
/// `min_desktop_version`.
pub const DESKTOP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The `User-Agent` of every request. It names the app, nothing about the user.
const USER_AGENT: &str = concat!("GameplayTimeTracker/", env!("CARGO_PKG_VERSION"));

/// The time and size limits of the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClientLimits {
    /// The limit of one call, from the request to the last byte of the body.
    pub(crate) timeout: Duration,
    /// The largest body that is read.
    pub(crate) max_body: usize,
}

impl Default for ClientLimits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(10),
            max_body: 64 * 1024,
        }
    }
}

/// Why a call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HttpError {
    /// No answer: DNS, TCP, TLS, a timeout, or the connection broke during the body.
    Network,
    /// The server answered with a status other than 2xx (and not a redirect). `code` is the
    /// project's error code from the body, if it had one; `retry_after` the `Retry-After` header
    /// in seconds, capped at [`MAX_RETRY_AFTER`].
    Status {
        status: u16,
        code: Option<String>,
        retry_after: Option<Duration>,
    },
    /// A redirect, a body above the cap, or a body that is not the expected JSON.
    BadResponse,
}

impl HttpError {
    /// Whether the server answered `status`.
    pub(crate) fn has_status(&self, status: u16) -> bool {
        matches!(self, Self::Status { status: s, .. } if *s == status)
    }

    /// The server's error code, if it answered with one.
    pub(crate) fn code(&self) -> Option<&str> {
        match self {
            Self::Status { code, .. } => code.as_deref(),
            _ => None,
        }
    }
}

/// The longest `Retry-After` the desktop honours: 1 hour ([ADR 0047]).
///
/// [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
pub(crate) const MAX_RETRY_AFTER: Duration = Duration::from_secs(3600);

impl From<HttpError> for CoreError {
    fn from(error: HttpError) -> Self {
        match error {
            HttpError::Network => CloudFailure::Unreachable.into(),
            HttpError::BadResponse => CloudFailure::BadResponse.into(),
            HttpError::Status { status, code, .. } => Self::Cloud {
                failure: CloudFailure::ServerError,
                details: Some(serde_json::json!({ "status": status, "code": code })),
            },
        }
    }
}

/// The error body of the API: `{ code, message, details? }`. Only the code is read.
#[derive(serde::Deserialize)]
struct ErrorBody {
    code: String,
}

/// The cloud client. Cheap to clone: the connection pool is shared.
#[derive(Clone)]
pub(crate) struct CloudClient {
    limits: ClientLimits,
    http: std::sync::Arc<OnceLock<reqwest::Client>>,
}

impl std::fmt::Debug for CloudClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudClient")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl CloudClient {
    pub(crate) fn new(limits: ClientLimits) -> Self {
        Self {
            limits,
            http: std::sync::Arc::default(),
        }
    }

    /// The `reqwest` client, built on first use. A TLS stack that cannot start (no certificate
    /// store) fails this call and is tried again on the next.
    fn http(&self) -> CoreResult<&reqwest::Client> {
        if let Some(client) = self.http.get() {
            return Ok(client);
        }
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(self.limits.timeout)
            .redirect(redirect::Policy::none())
            .no_proxy()
            .referer(false)
            .build()
            .map_err(|e| CoreError::Internal {
                detail: format!("cannot start the HTTP client: {e}"),
            })?;
        Ok(self.http.get_or_init(|| client))
    }

    /// `GET /api/v1/server-info`.
    pub(crate) async fn server_info(&self, server: &ServerUrl) -> Result<ServerInfo, HttpError> {
        self.call(
            Method::GET,
            server,
            "/api/v1/server-info",
            None,
            None::<&()>,
        )
        .await
    }

    /// A call with a JSON answer. `bearer` goes into `Authorization`; `body` is sent as JSON.
    pub(crate) async fn call<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        method: Method,
        server: &ServerUrl,
        path: &str,
        bearer: Option<&SecretToken>,
        body: Option<&B>,
    ) -> Result<T, HttpError> {
        let request = Request {
            method,
            path,
            query: &[],
            max_body: None,
        };
        self.call_with(server, &request, bearer, body).await
    }

    /// [`call`](Self::call) with a query and a body cap of its own.
    pub(crate) async fn call_with<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        server: &ServerUrl,
        request: &Request<'_>,
        bearer: Option<&SecretToken>,
        body: Option<&B>,
    ) -> Result<T, HttpError> {
        let bytes = self.send(server, request, bearer, body).await?;
        serde_json::from_slice(&bytes).map_err(|_| HttpError::BadResponse)
    }

    /// A call whose answer has no body that matters (`204`).
    pub(crate) async fn call_empty(
        &self,
        method: Method,
        server: &ServerUrl,
        path: &str,
        bearer: Option<&SecretToken>,
    ) -> Result<(), HttpError> {
        let request = Request {
            method,
            path,
            query: &[],
            max_body: None,
        };
        self.send(server, &request, bearer, None::<&()>)
            .await
            .map(drop)
    }

    async fn send<B: Serialize + ?Sized>(
        &self,
        server: &ServerUrl,
        spec: &Request<'_>,
        bearer: Option<&SecretToken>,
        body: Option<&B>,
    ) -> Result<Vec<u8>, HttpError> {
        let http = self.http().map_err(|error| {
            tracing::error!(code = %error.code(), ?error, "no HTTP client");
            HttpError::Network
        })?;
        let mut url = server.endpoint(spec.path);
        if !spec.query.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(spec.query.iter().copied());
        }
        let mut request = http
            .request(spec.method.clone(), url)
            .header(ACCEPT, "application/json");
        if let Some(token) = bearer {
            let mut value = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
                .map_err(|_| HttpError::BadResponse)?;
            value.set_sensitive(true);
            request = request.header(AUTHORIZATION, value);
        }
        if let Some(body) = body {
            let json = serde_json::to_vec(body).map_err(|_| HttpError::BadResponse)?;
            request = request.header(CONTENT_TYPE, "application/json").body(json);
        }
        let max_body = spec.max_body.unwrap_or(self.limits.max_body);
        let exchange = async move {
            let mut response = request.send().await.map_err(|error| {
                // `reqwest` errors name the URL, never a header.
                tracing::debug!(%error, "cloud request failed");
                HttpError::Network
            })?;
            let status = response.status();
            let retry_after = retry_after(response.headers());
            if status.is_redirection() {
                tracing::warn!(status = status.as_u16(), "the server sent a redirect");
                return Err(HttpError::BadResponse);
            }
            if response
                .content_length()
                .is_some_and(|length| length > max_body as u64)
            {
                return Err(HttpError::BadResponse);
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| HttpError::Network)? {
                if bytes.len() + chunk.len() > max_body {
                    return Err(HttpError::BadResponse);
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok((status, retry_after, bytes))
        };
        let (status, retry_after, bytes) = tokio::time::timeout(self.limits.timeout, exchange)
            .await
            .map_err(|_| HttpError::Network)??;
        if status.is_success() {
            return Ok(bytes);
        }
        Err(status_error(status, retry_after, &bytes))
    }
}

/// One request: the method, the path, the query pairs (encoded here) and a body cap other than
/// the client's.
#[derive(Debug, Clone)]
pub(crate) struct Request<'a> {
    pub(crate) method: Method,
    pub(crate) path: &'a str,
    pub(crate) query: &'a [(&'a str, &'a str)],
    pub(crate) max_body: Option<usize>,
}

/// `Retry-After` in seconds, capped at [`MAX_RETRY_AFTER`]. The HTTP-date form is ignored.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let seconds: u64 = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds).min(MAX_RETRY_AFTER))
}

fn status_error(status: StatusCode, retry_after: Option<Duration>, body: &[u8]) -> HttpError {
    let code = serde_json::from_slice::<ErrorBody>(body)
        .ok()
        .map(|b| b.code)
        .filter(|c| c.len() <= 100 && c.chars().all(|c| c.is_ascii_graphic()));
    HttpError::Status {
        status: status.as_u16(),
        code,
        retry_after,
    }
}

/// Checks the answer of `server-info` against this desktop ([ADR 0044] § The server-info check):
/// exactly [`protocol::API_VERSION`], a `min_desktop_version` at most [`DESKTOP_VERSION`], and an
/// admin on the server.
///
/// # Errors
///
/// `cloud.server_too_old`, `cloud.server_too_new`, `cloud.desktop_too_old` (with
/// `min_desktop_version` in the details), `cloud.server_not_set_up` (with `registration_mode`),
/// or `cloud.bad_response` for a `min_desktop_version` that is no version.
///
/// [ADR 0044]: ../../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
pub(crate) fn check_server_info(info: &ServerInfo, desktop_version: &str) -> CoreResult<()> {
    match info.api_version.cmp(&protocol::API_VERSION) {
        std::cmp::Ordering::Less => return Err(CloudFailure::ServerTooOld.into()),
        std::cmp::Ordering::Greater => return Err(CloudFailure::ServerTooNew.into()),
        std::cmp::Ordering::Equal => {}
    }
    let min = semver::Version::parse(info.min_desktop_version.trim())
        .map_err(|_| CoreError::from(CloudFailure::BadResponse))?;
    let ours = semver::Version::parse(desktop_version).map_err(|e| CoreError::Internal {
        detail: format!("the desktop version is no semantic version: {e}"),
    })?;
    if ours < min {
        return Err(CoreError::Cloud {
            failure: CloudFailure::DesktopTooOld,
            details: Some(serde_json::json!({ "min_desktop_version": min.to_string() })),
        });
    }
    if info.setup_required {
        return Err(CoreError::Cloud {
            failure: CloudFailure::ServerNotSetUp,
            details: Some(serde_json::json!({
                "registration_mode": info.registration_mode.as_str(),
            })),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use protocol::RegistrationMode;

    use super::*;

    fn info(api_version: u32, min: &str, setup_required: bool) -> ServerInfo {
        ServerInfo {
            version: "3.0.0".to_owned(),
            min_desktop_version: min.to_owned(),
            registration_mode: RegistrationMode::Invite,
            tls: true,
            sgdb_proxy: false,
            setup_required,
            api_version,
        }
    }

    #[test]
    fn the_version_matrix() {
        let code = |info: &ServerInfo, ours: &str| {
            check_server_info(info, ours)
                .err()
                .map_or_else(|| "ok".to_owned(), |e| e.code())
        };
        assert_eq!(code(&info(1, "3.0.0", false), "3.0.0"), "ok");
        assert_eq!(code(&info(1, "3.0.0", false), "3.2.1"), "ok");
        assert_eq!(
            code(&info(0, "3.0.0", false), "3.0.0"),
            "cloud.server_too_old"
        );
        assert_eq!(
            code(&info(2, "3.0.0", false), "3.0.0"),
            "cloud.server_too_new"
        );
        assert_eq!(
            code(&info(1, "3.1.0", false), "3.0.0"),
            "cloud.desktop_too_old"
        );
        assert_eq!(
            code(&info(1, "3.0.0", false), "3.0.0-rc.1"),
            "cloud.desktop_too_old"
        );
        assert_eq!(code(&info(1, "4", false), "3.0.0"), "cloud.bad_response");
        assert_eq!(
            code(&info(1, "3.0.0", true), "3.0.0"),
            "cloud.server_not_set_up"
        );
        // The API version is checked first: an M5 server is "too old" whatever else it says.
        assert_eq!(
            code(&info(0, "9.0.0", true), "3.0.0"),
            "cloud.server_too_old"
        );
        // This build is accepted by a server of the same version.
        assert_eq!(
            code(
                &info(1, protocol::MIN_DESKTOP_VERSION, false),
                DESKTOP_VERSION
            ),
            "ok"
        );
    }

    #[test]
    fn the_details_name_the_versions_and_the_registration_mode() {
        let error = check_server_info(&info(1, "3.5.0", false), "3.0.0").expect_err("old");
        let payload = crate::error::ErrorPayload::from(error);
        assert_eq!(
            payload.details,
            Some(serde_json::json!({ "min_desktop_version": "3.5.0" }))
        );
        let error = check_server_info(&info(1, "3.0.0", true), "3.0.0").expect_err("setup");
        let payload = crate::error::ErrorPayload::from(error);
        assert_eq!(
            payload.details,
            Some(serde_json::json!({ "registration_mode": "invite" }))
        );
    }

    #[test]
    fn http_errors_become_cloud_codes() {
        assert_eq!(
            CoreError::from(HttpError::Network).code(),
            "cloud.unreachable"
        );
        assert_eq!(
            CoreError::from(HttpError::BadResponse).code(),
            "cloud.bad_response"
        );
        let payload = crate::error::ErrorPayload::from(CoreError::from(HttpError::Status {
            status: 503,
            code: Some("internal".to_owned()),
            retry_after: None,
        }));
        assert_eq!(payload.code, "cloud.server_error");
        assert_eq!(
            payload.details,
            Some(serde_json::json!({ "status": 503, "code": "internal" }))
        );
    }
}
