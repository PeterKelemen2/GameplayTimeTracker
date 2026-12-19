//! A fake cloud server and a fake browser for the tests of the [`Cloud`](super::Cloud) service.
//!
//! The server answers `server-info`, `/oauth/token` (both grants, with PKCE, refresh rotation and
//! the retry grace), `GET` and `DELETE /api/v1/devices/me`, and records what it was sent. The
//! browser ([`FakeUi`]) plays the shell: it answers the native dialog, and on "open" it reads the
//! authorize address, has the server issue a code, and calls the loopback listener as a browser
//! would after the consent page.
//!
//! For the sync worker it also answers the data routes of M6: `games:resolve`, `:map`,
//! `user-games`, `sessions:batch`, `sessions:delete` and the SGDB proxy. It keeps user games,
//! mappings and stored sessions as the server would, records every call in order
//! ([`FakeState::calls`]), and can be told to fail a route ([`FakeState::fail`]), to answer
//! `401 auth.token_expired` ([`FakeState::expire_next`]), or to answer slowly
//! ([`FakeState::data_delay`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use protocol::{
    Device, MapRequest, MapResponse, MapTarget, RegistrationMode, ResolveRequest, ResolveResponse,
    ResolveResult, SecretToken, ServerInfo, SessionResult, SessionUpsert, SessionsBatchRequest,
    SessionsBatchResponse, SgdbGame, TokenRequest, TokenResponse, TokenUser, TombstonesRequest,
    TombstonesResponse, UserGame, WireTime,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

use super::pkce::challenge;
use super::service::{BrowserOpen, ConnectUi};
use crate::backups::{BackupConfirmRequest, BackupConfirmer};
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
    // The data routes.
    /// The user's user games.
    pub(crate) user_games: Vec<UserGame>,
    /// This device's mappings: local game → user game.
    pub(crate) mappings: HashMap<Uuid, Uuid>,
    /// SGDB IDs that SGDB does not know.
    pub(crate) sgdb_unknown: HashSet<u64>,
    /// Stored sessions by `local_session_id`.
    pub(crate) stored: HashMap<Uuid, SessionUpsert>,
    /// Sessions the server refuses, with the code.
    pub(crate) refuse_sessions: HashMap<Uuid, String>,
    /// Every tombstone received.
    pub(crate) tombstones: Vec<Uuid>,
    /// Every data call and `server-info`, in order: `server-info`, `resolve`, `map`,
    /// `user-games`, `batch`, `delete`, `sgdb-search`, `sgdb-game`.
    pub(crate) calls: Vec<&'static str>,
    pub(crate) resolve_requests: Vec<ResolveRequest>,
    pub(crate) batch_requests: Vec<SessionsBatchRequest>,
    pub(crate) map_requests: Vec<(String, MapRequest)>,
    /// Failures to answer, first match first: (route, status, code, `Retry-After`).
    pub(crate) failures: VecDeque<(&'static str, u16, &'static str, Option<u64>)>,
    /// The next this many authenticated data calls answer `401 auth.token_expired`.
    pub(crate) expire_next: usize,
    /// How long `resolve`, `batch` and `delete` take.
    pub(crate) data_delay: Duration,
    in_flight: usize,
    /// The most data calls that ran at once.
    pub(crate) max_in_flight: usize,
    /// The SGDB proxy's games (only with `info.sgdb_proxy`).
    pub(crate) sgdb_games: Vec<SgdbGame>,
    /// Every token the server issued.
    pub(crate) issued: Vec<String>,
    /// Every request on this server's state: its path and its `Authorization` header.
    pub(crate) seen: Vec<(String, Option<String>)>,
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
        self.issued.push(access.clone());
        self.issued.push(refresh.clone());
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

    /// Makes the next call of `route` fail with `status` and `code`.
    pub(crate) fn fail(
        &mut self,
        route: &'static str,
        status: u16,
        code: &'static str,
        retry_after: Option<u64>,
    ) {
        self.failures.push_back((route, status, code, retry_after));
    }

    /// The calls of one route.
    pub(crate) fn count(&self, route: &str) -> usize {
        self.calls.iter().filter(|c| **c == route).count()
    }

    /// The calls other than `server-info`.
    pub(crate) fn data_calls(&self) -> Vec<&'static str> {
        self.calls
            .iter()
            .copied()
            .filter(|c| *c != "server-info")
            .collect()
    }

    /// Adds a user game.
    pub(crate) fn add_user_game(&mut self, name: &str, sgdb_id: Option<u64>) -> UserGame {
        let game = UserGame {
            id: Uuid::new_v4(),
            display_name: name.to_owned(),
            game_id: sgdb_id.map(|_| Uuid::new_v4()),
            sgdb_id,
            verified: sgdb_id.is_some(),
            created_at: WireTime::UNIX_EPOCH,
        };
        self.user_games.push(game.clone());
        game
    }

    /// The user game for `sgdb_id`, found or made.
    fn user_game_for(&mut self, sgdb_id: u64, name: &str) -> UserGame {
        if let Some(game) = self.user_games.iter().find(|g| g.sgdb_id == Some(sgdb_id)) {
            return game.clone();
        }
        self.add_user_game(name, Some(sgdb_id))
    }

    fn user_game(&self, id: Uuid) -> Option<UserGame> {
        self.user_games.iter().find(|g| g.id == id).cloned()
    }

    /// The call, recorded; an injected failure or a refused token as the answer.
    fn enter(&mut self, route: &'static str, headers: Option<&HeaderMap>) -> Result<(), Response> {
        self.calls.push(route);
        if let Some(at) = self.failures.iter().position(|f| f.0 == route) {
            let (_, status, code, retry_after) = self.failures.remove(at).expect("failure");
            let mut response = error(StatusCode::from_u16(status).expect("status"), code);
            if let Some(after) = retry_after {
                response
                    .headers_mut()
                    .insert("retry-after", after.to_string().parse().expect("header"));
            }
            return Err(response);
        }
        if let Some(headers) = headers {
            if bearer(headers).is_none() || bearer(headers) != self.access {
                return Err(error(StatusCode::UNAUTHORIZED, "auth.unauthenticated"));
            }
            if self.expire_next > 0 {
                self.expire_next -= 1;
                return Err(error(StatusCode::UNAUTHORIZED, "auth.token_expired"));
            }
        }
        Ok(())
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
            user_games: Vec::new(),
            mappings: HashMap::new(),
            sgdb_unknown: HashSet::new(),
            stored: HashMap::new(),
            refuse_sessions: HashMap::new(),
            tombstones: Vec::new(),
            calls: Vec::new(),
            resolve_requests: Vec::new(),
            batch_requests: Vec::new(),
            map_requests: Vec::new(),
            failures: VecDeque::new(),
            expire_next: 0,
            data_delay: Duration::ZERO,
            in_flight: 0,
            max_in_flight: 0,
            sgdb_games: Vec::new(),
            issued: Vec::new(),
            seen: Vec::new(),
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
        .route("/api/v1/devices/me/games:resolve", post(resolve))
        .route("/api/v1/devices/me/games/{tail}", post(map))
        .route("/api/v1/user-games", get(user_games))
        .route("/api/v1/sessions:batch", post(batch))
        .route("/api/v1/sessions:delete", post(tombstones))
        .route("/api/v1/sgdb/search", get(sgdb_search))
        .route("/api/v1/sgdb/games/{id}", get(sgdb_game))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            record,
        ))
        .with_state(state)
}

/// Records every request's path and `Authorization` header in [`FakeState::seen`].
async fn record(
    State(state): Shared,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let authorization = request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    state
        .lock()
        .expect("lock")
        .seen
        .push((request.uri().path().to_owned(), authorization));
    next.run(request).await
}

fn error(status: StatusCode, code: &str) -> Response {
    (
        status,
        Json(serde_json::json!({ "code": code, "message": "fake" })),
    )
        .into_response()
}

async fn info(State(state): Shared) -> Response {
    let mut s = state.lock().expect("lock");
    if let Err(response) = s.enter("server-info", None) {
        return response;
    }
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

impl FakeUi {
    fn answer(&self, request: &BackupConfirmRequest) -> Confirmation {
        self.asked.lock().expect("lock").push(request.clone());
        if self.approve_dialog {
            Confirmation::Approved
        } else {
            Confirmation::Declined
        }
    }
}

/// The dialogs of Forget server and of `connect_replace(true)`.
impl BackupConfirmer for FakeUi {
    async fn confirm(&self, request: &BackupConfirmRequest) -> Confirmation {
        self.answer(request)
    }
}

impl ConnectUi for FakeUi {
    async fn confirm(&self, request: &BackupConfirmRequest) -> Confirmation {
        self.answer(request)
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

// The data routes.

/// Runs `answer` as one data call: counted in flight, after the configured delay.
async fn timed<T>(state: &Arc<Mutex<FakeState>>, answer: impl FnOnce(&mut FakeState) -> T) -> T {
    let delay = {
        let mut s = state.lock().expect("lock");
        s.in_flight += 1;
        s.max_in_flight = s.max_in_flight.max(s.in_flight);
        s.data_delay
    };
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let mut s = state.lock().expect("lock");
    s.in_flight -= 1;
    answer(&mut s)
}

async fn resolve(
    State(state): Shared,
    headers: HeaderMap,
    Json(request): Json<ResolveRequest>,
) -> Response {
    if let Err(response) = state.lock().expect("lock").enter("resolve", Some(&headers)) {
        return response;
    }
    timed(&state, |s| {
        s.resolve_requests.push(request.clone());
        let mut results = Vec::new();
        for item in &request.games {
            let id = item.local_game_id;
            if let Some(sgdb) = item.sgdb_id
                && s.sgdb_unknown.contains(&sgdb)
            {
                results.push(ResolveResult::Rejected {
                    local_game_id: id,
                    code: protocol::codes::GAMES_SGDB_UNKNOWN.to_owned(),
                });
                continue;
            }
            let mapped = s.mappings.get(&id).and_then(|ug| s.user_game(*ug));
            match (mapped, item.sgdb_id) {
                (Some(game), None) => results.push(ResolveResult::Mapped {
                    local_game_id: id,
                    user_game: game,
                }),
                (Some(game), Some(sgdb)) if game.sgdb_id == Some(sgdb) => {
                    results.push(ResolveResult::Mapped {
                        local_game_id: id,
                        user_game: game,
                    });
                }
                (_, Some(sgdb)) => {
                    let game = s.user_game_for(sgdb, &item.name);
                    s.mappings.insert(id, game.id);
                    results.push(ResolveResult::Mapped {
                        local_game_id: id,
                        user_game: game,
                    });
                }
                (None, None) => results.push(ResolveResult::NeedsDecision {
                    local_game_id: id,
                    candidates: s.user_games.iter().take(10).cloned().collect(),
                }),
            }
        }
        Json(ResolveResponse { results }).into_response()
    })
    .await
}

async fn map(
    State(state): Shared,
    headers: HeaderMap,
    axum::extract::Path(tail): axum::extract::Path<String>,
    Json(request): Json<MapRequest>,
) -> Response {
    let mut s = state.lock().expect("lock");
    if let Err(response) = s.enter("map", Some(&headers)) {
        return response;
    }
    let Some(local) = tail
        .strip_suffix(":map")
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return error(StatusCode::NOT_FOUND, "not_found");
    };
    s.map_requests.push((tail.clone(), request.clone()));
    let game = match request.target {
        MapTarget::UserGameId(id) => match s.user_game(id) {
            Some(game) => game,
            None => return error(StatusCode::NOT_FOUND, "not_found"),
        },
        MapTarget::SgdbId(sgdb) if s.sgdb_unknown.contains(&sgdb) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                protocol::codes::GAMES_SGDB_UNKNOWN,
            );
        }
        MapTarget::SgdbId(sgdb) => s.user_game_for(sgdb, &request.name),
        MapTarget::Unidentified => s.add_user_game(&request.name, None),
    };
    s.mappings.insert(local, game.id);
    Json(MapResponse {
        local_game_id: local,
        user_game: game,
    })
    .into_response()
}

async fn user_games(State(state): Shared, headers: HeaderMap) -> Response {
    let mut s = state.lock().expect("lock");
    if let Err(response) = s.enter("user-games", Some(&headers)) {
        return response;
    }
    Json(s.user_games.clone()).into_response()
}

async fn batch(
    State(state): Shared,
    headers: HeaderMap,
    Json(request): Json<SessionsBatchRequest>,
) -> Response {
    if let Err(response) = state.lock().expect("lock").enter("batch", Some(&headers)) {
        return response;
    }
    timed(&state, |s| {
        s.batch_requests.push(request.clone());
        let now = WireTime::now();
        let results = request
            .sessions
            .iter()
            .map(|session| {
                let id = session.local_session_id;
                if let Some(code) = s.refuse_sessions.get(&id) {
                    return SessionResult::Rejected {
                        local_session_id: id,
                        code: code.clone(),
                    };
                }
                if !s.mappings.contains_key(&session.local_game_id) {
                    return SessionResult::NotMapped {
                        local_session_id: id,
                    };
                }
                if let Err(code) = session.check(now) {
                    return SessionResult::Rejected {
                        local_session_id: id,
                        code: code.to_owned(),
                    };
                }
                if s.stored.contains_key(&id) {
                    return SessionResult::Duplicate {
                        local_session_id: id,
                    };
                }
                s.stored.insert(id, session.clone());
                SessionResult::Stored {
                    local_session_id: id,
                }
            })
            .collect();
        Json(SessionsBatchResponse { results }).into_response()
    })
    .await
}

async fn tombstones(
    State(state): Shared,
    headers: HeaderMap,
    Json(request): Json<TombstonesRequest>,
) -> Response {
    if let Err(response) = state.lock().expect("lock").enter("delete", Some(&headers)) {
        return response;
    }
    timed(&state, |s| {
        let mut deleted = 0;
        for id in &request.local_session_ids {
            s.tombstones.push(*id);
            if s.stored.remove(id).is_some() {
                deleted += 1;
            }
        }
        Json(TombstonesResponse { deleted }).into_response()
    })
    .await
}

async fn sgdb_search(
    State(state): Shared,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    let mut s = state.lock().expect("lock");
    if let Err(response) = s.enter("sgdb-search", Some(&headers)) {
        return response;
    }
    if !s.info.sgdb_proxy {
        return error(StatusCode::NOT_FOUND, protocol::codes::SGDB_DISABLED);
    }
    let term = query
        .get("term")
        .cloned()
        .unwrap_or_default()
        .to_lowercase();
    let games: Vec<SgdbGame> = s
        .sgdb_games
        .iter()
        .filter(|g| g.name.to_lowercase().contains(&term))
        .cloned()
        .collect();
    Json(games).into_response()
}

async fn sgdb_game(
    State(state): Shared,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<u64>,
) -> Response {
    let mut s = state.lock().expect("lock");
    if let Err(response) = s.enter("sgdb-game", Some(&headers)) {
        return response;
    }
    if !s.info.sgdb_proxy {
        return error(StatusCode::NOT_FOUND, protocol::codes::SGDB_DISABLED);
    }
    match s.sgdb_games.iter().find(|g| g.id == id) {
        Some(game) => Json(game.clone()).into_response(),
        None => error(StatusCode::NOT_FOUND, "not_found"),
    }
}
