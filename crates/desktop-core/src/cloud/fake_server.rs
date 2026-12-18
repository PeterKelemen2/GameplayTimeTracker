//! A fake cloud server and a fake browser for the tests of the [`Cloud`](super::Cloud) service.
//!
//! The server answers `server-info`, `/oauth/token` (both grants, with PKCE, refresh rotation and
//! the retry grace), `GET` and `DELETE /api/v1/devices/me`, and records what it was sent. The
//! browser ([`FakeUi`]) plays the shell: it answers the native dialog, and on "open" it reads the
//! authorize address, has the server issue a code, and calls the loopback listener as a browser
//! would after the consent page.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use protocol::{
    Device, RegistrationMode, SecretToken, ServerInfo, TokenRequest, TokenResponse, TokenUser,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

use super::pkce::challenge;
use super::service::{BrowserOpen, ConnectUi};
use crate::backups::BackupConfirmRequest;
use crate::launcher::Confirmation;

/// How the server answers a refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefreshMode {
    Normal,
    /// The first refresh rotates, then waits this long before it answers: the answer is lost.
    StallFirst(Duration),
    /// Every refresh waits this long before it answers (for concurrent callers).
    Slow(Duration),
    /// `401 oauth.invalid_grant`.
    Reject,
}

/// A broken `server-info` answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InfoReply {
    /// A JSON body over 64 KiB.
    Huge,
    /// `302` to another address.
    Redirect,
    /// `200` with HTML.
    NotJson,
}

/// What the server knows and saw.
pub(crate) struct FakeState {
    pub(crate) info: ServerInfo,
    pub(crate) info_reply: Option<InfoReply>,
    pub(crate) user: TokenUser,
    /// Issued codes: code → (challenge, device name).
    codes: HashMap<String, (String, String)>,
    pub(crate) device: Option<Uuid>,
    /// The device `devices/me` names; `None` means the current one.
    pub(crate) devices_me_override: Option<Uuid>,
    access: Option<String>,
    refresh: Option<String>,
    /// The refresh token the last rotation replaced, and the pair it gave.
    previous: Option<(String, TokenResponse)>,
    pub(crate) refresh_mode: RefreshMode,
    /// Every `/oauth/token` body, as JSON.
    pub(crate) token_requests: Vec<serde_json::Value>,
    pub(crate) refresh_calls: usize,
    pub(crate) deletes: usize,
    pub(crate) devices_me_calls: usize,
    counter: u64,
}

impl FakeState {
    fn next(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}{}.secret{}", self.counter, Uuid::new_v4().simple())
    }

    fn pair(&mut self) -> TokenResponse {
        let device = self.device.expect("a device");
        let access = self.next("a");
        let refresh = self.next("r");
        self.access = Some(access.clone());
        self.refresh = Some(refresh.clone());
        TokenResponse {
            access_token: SecretToken::new(access),
            token_type: "Bearer".to_owned(),
            expires_in: 900,
            refresh_token: SecretToken::new(refresh),
            device_id: device,
            user: self.user.clone(),
        }
    }

    /// The refresh token the server would accept now.
    pub(crate) fn current_refresh(&self) -> Option<String> {
        self.refresh.clone()
    }

    pub(crate) fn current_access(&self) -> Option<String> {
        self.access.clone()
    }
}

/// The server, running on a loopback port until it drops.
#[derive(Clone)]
pub(crate) struct FakeServer {
    pub(crate) state: Arc<Mutex<FakeState>>,
    pub(crate) url: String,
    task: Arc<tokio::task::JoinHandle<()>>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        if Arc::strong_count(&self.task) == 1 {
            self.task.abort();
        }
    }
}

pub(crate) fn server_info() -> ServerInfo {
    ServerInfo {
        version: "3.0.0".to_owned(),
        min_desktop_version: protocol::MIN_DESKTOP_VERSION.to_owned(),
        registration_mode: RegistrationMode::Closed,
        tls: false,
        sgdb_proxy: false,
        setup_required: false,
        api_version: protocol::API_VERSION,
    }
}

pub(crate) fn user(name: &str) -> TokenUser {
    TokenUser {
        id: Uuid::new_v4(),
        username: name.to_owned(),
        display_name: Some(format!("{name} Lovelace")),
    }
}

impl FakeServer {
    pub(crate) async fn start() -> Self {
        let state = Arc::new(Mutex::new(FakeState {
            info: server_info(),
            info_reply: None,
            user: user("ada"),
            codes: HashMap::new(),
            device: None,
            devices_me_override: None,
            access: None,
            refresh: None,
            previous: None,
            refresh_mode: RefreshMode::Normal,
            token_requests: Vec::new(),
            refresh_calls: 0,
            deletes: 0,
            devices_me_calls: 0,
            counter: 0,
        }));
        let app = router(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!(
            "http://127.0.0.1:{}",
            listener.local_addr().expect("addr").port()
        );
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            state,
            url,
            task: Arc::new(task),
        }
    }

    /// A second address for the same server: the same state behind another port.
    pub(crate) async fn second_address(&self) -> Self {
        let app = router(Arc::clone(&self.state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!(
            "http://127.0.0.1:{}",
            listener.local_addr().expect("addr").port()
        );
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            state: Arc::clone(&self.state),
            url,
            task: Arc::new(task),
        }
    }

    pub(crate) fn with<T>(&self, f: impl FnOnce(&mut FakeState) -> T) -> T {
        f(&mut self.state.lock().expect("lock"))
    }

    /// What the consent page's approval does: a code for this challenge.
    fn issue_code(&self, challenge: &str, device_name: &str) -> String {
        self.with(|s| {
            let code = s.next("code");
            s.codes
                .insert(code.clone(), (challenge.to_owned(), device_name.to_owned()));
            code
        })
    }
}

type Shared = State<Arc<Mutex<FakeState>>>;

fn router(state: Arc<Mutex<FakeState>>) -> axum::Router {
    axum::Router::new()
        .route("/api/v1/server-info", get(info))
        .route("/oauth/token", post(token))
        .route("/api/v1/devices/me", get(devices_me).delete(delete_me))
        .with_state(state)
}

fn error(status: StatusCode, code: &str) -> Response {
    (
        status,
        Json(serde_json::json!({ "code": code, "message": "fake" })),
    )
        .into_response()
}

async fn info(State(state): Shared) -> Response {
    let s = state.lock().expect("lock");
    match s.info_reply {
        None => Json(s.info.clone()).into_response(),
        Some(InfoReply::Huge) => {
            let mut value = serde_json::to_value(&s.info).expect("json");
            value["padding"] = serde_json::Value::from("x".repeat(70 * 1024));
            Json(value).into_response()
        }
        Some(InfoReply::Redirect) => (
            StatusCode::FOUND,
            [("location", "https://elsewhere.example/api/v1/server-info")],
        )
            .into_response(),
        Some(InfoReply::NotJson) => "<html>hello</html>".into_response(),
    }
}

async fn token(State(state): Shared, Json(body): Json<serde_json::Value>) -> Response {
    let request: TokenRequest = match serde_json::from_value(body.clone()) {
        Ok(request) => request,
        Err(_) => return error(StatusCode::UNPROCESSABLE_ENTITY, "validation.failed"),
    };
    match request {
        TokenRequest::AuthorizationCode {
            code,
            code_verifier,
            ..
        } => {
            let mut s = state.lock().expect("lock");
            s.token_requests.push(body);
            let Some((expected, _name)) = s.codes.remove(code.expose()) else {
                return error(StatusCode::BAD_REQUEST, "oauth.invalid_grant");
            };
            if challenge(code_verifier.expose()) != expected {
                return error(StatusCode::BAD_REQUEST, "oauth.invalid_grant");
            }
            s.device = Some(Uuid::new_v4());
            s.previous = None;
            Json(s.pair()).into_response()
        }
        TokenRequest::RefreshToken { refresh_token, .. } => {
            let (mode, first) = {
                let mut s = state.lock().expect("lock");
                s.token_requests.push(body);
                s.refresh_calls += 1;
                (s.refresh_mode, s.refresh_calls == 1)
            };
            if mode == RefreshMode::Reject {
                return error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant");
            }
            let answer = {
                let mut s = state.lock().expect("lock");
                let presented = refresh_token.expose();
                if s.refresh.as_deref() == Some(presented) {
                    let pair = s.pair();
                    s.previous = Some((presented.to_owned(), pair.clone()));
                    Some(pair)
                } else {
                    s.previous
                        .as_ref()
                        .filter(|(old, _)| old == presented)
                        .map(|(_, pair)| pair.clone())
                }
            };
            match mode {
                RefreshMode::StallFirst(wait) if first => tokio::time::sleep(wait).await,
                RefreshMode::Slow(wait) => tokio::time::sleep(wait).await,
                _ => {}
            }
            match answer {
                Some(pair) => Json(pair).into_response(),
                None => error(StatusCode::UNAUTHORIZED, "oauth.invalid_grant"),
            }
        }
    }
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    headers
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::to_owned)
}

async fn devices_me(State(state): Shared, headers: HeaderMap) -> Response {
    let mut s = state.lock().expect("lock");
    s.devices_me_calls += 1;
    if bearer(&headers).is_none() || bearer(&headers) != s.access {
        return error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
    }
    let id = s.devices_me_override.or(s.device).expect("a device");
    Json(Device {
        id,
        name: "PC".to_owned(),
        platform: None,
        client_version: None,
        can_upload: true,
        can_download: true,
        last_seen: None,
        revoked_at: None,
        created_at: "2026-12-18T10:00:00Z".parse().expect("time"),
    })
    .into_response()
}

async fn delete_me(State(state): Shared, headers: HeaderMap) -> Response {
    let mut s = state.lock().expect("lock");
    if bearer(&headers).is_none() || bearer(&headers) != s.access {
        return error(StatusCode::UNAUTHORIZED, "auth.unauthenticated");
    }
    s.deletes += 1;
    s.access = None;
    s.refresh = None;
    s.previous = None;
    StatusCode::NO_CONTENT.into_response()
}

/// What the fake browser does with the authorize address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Browser {
    /// Approve on the consent page; first a stray request (a favicon) hits the listener.
    Approve,
    /// Deny on the consent page.
    Deny,
    /// Nobody does anything.
    Ignore,
    RateLimited,
    Fail,
}

/// The shell's part: the dialog and the browser.
pub(crate) struct FakeUi {
    pub(crate) approve_dialog: bool,
    pub(crate) browser: Browser,
    pub(crate) server: FakeServer,
    pub(crate) asked: Mutex<Vec<BackupConfirmRequest>>,
    pub(crate) opened: Mutex<Vec<String>>,
    pub(crate) done: AtomicUsize,
}

impl FakeUi {
    pub(crate) fn new(server: &FakeServer, approve_dialog: bool, browser: Browser) -> Self {
        Self {
            approve_dialog,
            browser,
            server: server.clone(),
            asked: Mutex::new(Vec::new()),
            opened: Mutex::new(Vec::new()),
            done: AtomicUsize::new(0),
        }
    }

    pub(crate) fn asked(&self) -> Vec<BackupConfirmRequest> {
        self.asked.lock().expect("lock").clone()
    }

    pub(crate) fn opened(&self) -> Vec<String> {
        self.opened.lock().expect("lock").clone()
    }
}

impl ConnectUi for FakeUi {
    async fn confirm(&self, request: &BackupConfirmRequest) -> Confirmation {
        self.asked.lock().expect("lock").push(request.clone());
        if self.approve_dialog {
            Confirmation::Approved
        } else {
            Confirmation::Declined
        }
    }

    fn confirmation_done(&self) {
        self.done.fetch_add(1, Ordering::SeqCst);
    }

    async fn open_browser(&self, url: &str) -> BrowserOpen {
        self.opened.lock().expect("lock").push(url.to_owned());
        let parsed = url::Url::parse(url).expect("authorize address");
        let query: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        let redirect = url::Url::parse(&query["redirect_uri"]).expect("redirect_uri");
        let port = redirect.port().expect("port");
        let state = query["state"].clone();
        let target = match self.browser {
            Browser::Approve => {
                let code = self
                    .server
                    .issue_code(&query["code_challenge"], &query["device_name"]);
                format!("/cb?code={code}&state={state}")
            }
            Browser::Deny => format!("/cb?error=access_denied&state={state}"),
            Browser::Ignore => return BrowserOpen::Opened,
            Browser::RateLimited => return BrowserOpen::RateLimited,
            Browser::Fail => return BrowserOpen::Failed,
        };
        tokio::spawn(async move {
            hit(port, "/favicon.ico").await;
            hit(port, &target).await;
        });
        BrowserOpen::Opened
    }
}

/// A browser's `GET` on the loopback listener.
async fn hit(port: u16, target: &str) {
    let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else {
        return;
    };
    let request = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    let _ = stream.write_all(request.as_bytes()).await;
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
}
