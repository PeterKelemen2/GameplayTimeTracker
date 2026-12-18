//! The sync worker and its runs ([ADR 0047] § The worker, [sync.md § The sync worker]).
//!
//! **The worker** is one tokio task ([`Cloud::start_sync`], started by [`Core::open`]). It runs
//! when it starts, after an outbox write (debounced: the writes within 5 s of the first make one
//! run), every 10 minutes, and when a row's backoff or the worker's own backoff ends. **Sync now**
//! ([`Cloud::sync_now`]) runs in the caller's task. A lock keeps one run at a time.
//!
//! **A run** of the active account, in this order:
//!
//! 1. `server-info`: a version that does not match pauses the worker with the error code as the
//!    reason, and touches no data. Only **Sync now** and the next start check again.
//! 2. `game.resolve` rows, 200 per call: `mapped` writes the mapping (and copies the user game's
//!    SGDB ID to a local game that has none), `needs_decision` drops the row (the game then
//!    "needs identifying": not deleted, not mapped, no `game.resolve` row), `rejected` drops the
//!    row into `sync_rejection`.
//! 3. Tombstones, 500 per call.
//! 4. Session upserts, 500 per call, only of sessions whose game is mapped and not deleted. The
//!    others wait, due, without an attempt. Each session is checked locally first
//!    ([`SessionUpsert::check`]); a session that fails is a rejection without a request.
//!    `not_mapped` clears the game's mapping and queues `game.resolve`; the row stays.
//!
//! The access token comes from [`Cloud::access_token`] only when there is something to send.
//! Every call goes through [`Cloud::api`]: a `401` refreshes once and retries once, and a refresh
//! that the server refuses sets `needs_reauth` (in [`Cloud::refresh`]), which stops the worker for
//! the account until a new pairing.
//!
//! **Failures.** A call that the server answers with an error fails its rows: each gets an attempt
//! and waits `min(30 s × 2^attempts, 1 h)` ± 20 % ([`outbox::mark_attempt`]), and the run goes on
//! with the next step. No answer at all (the network), `429` and `503` stop the run, and the worker
//! waits by the same formula, counted in failed runs, and at least the `Retry-After` (at most 1 h).
//! A run in which every call was answered sets `last_synced_at`.
//!
//! [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
//! [sync.md § The sync worker]: ../../../../docs/architecture/sync.md#the-sync-worker
//! [`Core::open`]: crate::Core::open

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use protocol::{
    ImportedOffset, ResolveItem, ResolveRequest, ResolveResponse, ResolveResult, SessionResult,
    SessionUpsert, SessionsBatchRequest, SessionsBatchResponse, TombstonesRequest,
    TombstonesResponse, UserGame, WireTime,
};
use reqwest::Method;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sqlx::SqliteConnection;
use tokio::sync::Notify;
use tokio::time::Instant;
use uuid::Uuid;

use super::accounts::{self, AccountStatus, BackfillChoice, CloudAccount, SessionSync};
use super::http::{DESKTOP_VERSION, HttpError, MAX_RETRY_AFTER, Request, check_server_info};
use super::outbox::{self, OutboxKind};
use super::url::ServerUrl;
use super::{Cloud, mapping, rejections};
use crate::db;
use crate::error::{CloudFailure, CoreError, CoreResult, Entity};
use crate::events::GamesChanged;
use crate::ids::{CloudAccountId, GameId, OutboxEntryId, SessionId};
use crate::model::{SessionSource, Timestamp, Visibility};

/// The schedule of the worker. [`SyncTiming::default`] holds the values of [ADR 0047]; tests use
/// short ones.
///
/// [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SyncTiming {
    /// The outbox writes within this time of the first make one run.
    pub(crate) debounce: Duration,
    /// A run every so often, also when nothing was written.
    pub(crate) tick: Duration,
    /// How long a `server-info` answer tells whether the SGDB proxy is on.
    pub(crate) proxy_info_ttl: Duration,
}

impl Default for SyncTiming {
    fn default() -> Self {
        Self {
            debounce: Duration::from_secs(5),
            tick: Duration::from_secs(10 * 60),
            proxy_info_ttl: Duration::from_secs(10 * 60),
        }
    }
}

/// The most games of one `games:resolve` call.
const RESOLVE_CHUNK: usize = protocol::RESOLVE_MAX_ITEMS;

/// The most IDs of one `sessions:delete` call.
const TOMBSTONE_CHUNK: usize = protocol::TOMBSTONES_MAX_ITEMS;

/// The most sessions of one `sessions:batch` call.
const UPSERT_CHUNK: usize = protocol::SESSIONS_BATCH_MAX_ITEMS;

/// The most calls of one kind in one run. Each call removes its rows or moves them to a later
/// attempt, so this only bounds a run against a server that answers nonsense.
const MAX_CALLS_PER_STEP: usize = 100;

/// The body caps of the answers. A resolve answer holds up to 10 candidates for each of 200
/// games; the user's user games can be many.
pub(super) const RESOLVE_MAX_ANSWER: usize = 4 * 1024 * 1024;
pub(super) const LIST_MAX_ANSWER: usize = 4 * 1024 * 1024;
const BATCH_MAX_ANSWER: usize = 512 * 1024;

/// The shortest wait the worker schedules, so that a clock step never makes it spin.
const MIN_WAKE: Duration = Duration::from_millis(50);

/// The batch of the history backfill: one transaction each.
const BACKFILL_CHUNK: i64 = 500;

/// What started a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    /// The worker started (the core opened).
    Start,
    /// Outbox rows were written (debounced).
    Outbox,
    /// The 10-minute tick.
    Tick,
    /// A row's backoff, or the worker's, ended.
    Due,
    /// **Sync now**: also after a pause, and without waiting for the worker's backoff.
    Manual,
}

/// What a run did, for the worker and for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RunOutcome {
    /// Nothing ran: no active account, paused, waiting for the backoff, or nothing to send.
    Skipped,
    /// Every step ran. `errors` is true when a call failed its rows.
    Done { errors: bool },
    /// The versions do not match; the reason is the error code.
    Paused(String),
    /// The run stopped; the worker waits `retry_in`.
    Failed { code: String, retry_in: Duration },
    /// The account cannot sync any more (`needs_reauth`, disconnected, gone).
    Stopped(String),
}

/// A run's outcome, and when the worker should look again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunReport {
    pub(crate) outcome: RunOutcome,
    /// The end of the worker's backoff, or the next row's attempt, whichever comes first.
    pub(crate) wake_in: Option<Duration>,
}

/// The worker's state, shared by the worker, **Sync now** and the status.
#[derive(Default)]
pub(crate) struct SyncShared {
    state: Mutex<SyncState>,
    /// One run at a time.
    run_lock: tokio::sync::Mutex<()>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[derive(Default)]
struct SyncState {
    paused_reason: Option<String>,
    last_error: Option<String>,
    /// Failed runs in a row, for the worker's backoff.
    failures: i64,
    backoff_until: Option<Instant>,
    /// `server-info.sgdb_proxy` of the last check whose versions matched.
    proxy: Option<(bool, Instant)>,
}

impl SyncShared {
    fn lock(&self) -> MutexGuard<'_, SyncState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The pause reason and the last error.
    pub(crate) fn reasons(&self) -> (Option<String>, Option<String>) {
        let state = self.lock();
        (state.paused_reason.clone(), state.last_error.clone())
    }

    /// Forgets the pause, the backoff, the last error and the proxy flag: a new pairing.
    pub(crate) fn reset(&self) {
        *self.lock() = SyncState::default();
    }

    fn worker(&self) -> MutexGuard<'_, Option<tokio::task::JoinHandle<()>>> {
        self.worker.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A run that stops before its end.
#[derive(Debug)]
enum RunError {
    /// The versions do not match.
    Pause(String),
    /// No answer, or the server asks to wait: the worker backs off, at least `at_least`.
    Wait {
        code: String,
        at_least: Option<Duration>,
    },
    /// The account cannot sync any more.
    Stopped(String),
}

impl From<CoreError> for RunError {
    fn from(error: CoreError) -> Self {
        match &error {
            CoreError::Cloud {
                failure:
                    CloudFailure::NeedsReauth | CloudFailure::NotConnected | CloudFailure::NoAccount,
                ..
            } => Self::Stopped(error.code()),
            _ => {
                tracing::warn!(code = %error.code(), "a sync run stopped");
                Self::Wait {
                    code: error.code(),
                    at_least: None,
                }
            }
        }
    }
}

/// A failed API call: the HTTP answer, or a failure before it (no token, a refused refresh).
#[derive(Debug)]
pub(crate) enum ApiError {
    Http(HttpError),
    Core(CoreError),
}

impl ApiError {
    /// The failure of a whole run, or `Ok` with a text for the rows of a call that failed.
    fn classify(self) -> Result<String, RunError> {
        match self {
            Self::Core(error) => Err(error.into()),
            Self::Http(HttpError::Network) => Err(RunError::Wait {
                code: CloudFailure::Unreachable.code(),
                at_least: None,
            }),
            Self::Http(HttpError::Status {
                status: status @ (429 | 503),
                code,
                retry_after,
            }) => Err(RunError::Wait {
                code: code.unwrap_or_else(|| format!("http.{status}")),
                at_least: retry_after,
            }),
            Self::Http(HttpError::Status {
                status: 401, code, ..
            }) => Err(RunError::Wait {
                code: code.unwrap_or_else(|| protocol::codes::AUTH_UNAUTHENTICATED.to_owned()),
                at_least: None,
            }),
            Self::Http(HttpError::Status { status, code, .. }) => Ok(code.map_or_else(
                || format!("HTTP {status}"),
                |code| format!("HTTP {status} {code}"),
            )),
            Self::Http(HttpError::BadResponse) => Ok(CloudFailure::BadResponse.code()),
        }
    }
}

impl CloudFailure {
    /// The error code, as [`CoreError::code`] gives it.
    pub(crate) fn code(self) -> String {
        format!("cloud.{}", self.as_str())
    }
}

/// What a run collects on its way.
#[derive(Default)]
struct RunContext {
    /// The last failure of a call that failed its rows.
    error: Option<String>,
    /// Outbox rows were written (`not_mapped` queued `game.resolve`).
    queued: bool,
    /// Games whose SGDB ID was copied from the server.
    games_changed: Vec<GameId>,
}

/// A game as the server learns of it: resolve and map.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(super) struct CloudGame {
    pub(super) id: GameId,
    pub(super) name: String,
    pub(super) sgdb_id: Option<i64>,
    pub(super) imported_seconds: i64,
    pub(super) legacy_key: Option<Uuid>,
    pub(super) is_deleted: bool,
}

impl CloudGame {
    pub(super) async fn load(conn: &mut SqliteConnection, id: GameId) -> CoreResult<Option<Self>> {
        Ok(sqlx::query_as(
            "SELECT id, name, sgdb_id, imported_seconds, legacy_key, is_deleted
             FROM game WHERE id = ?1",
        )
        .bind(id)
        .fetch_optional(conn)
        .await?)
    }

    /// The legacy playtime to send: only with a `legacy_key` and more than 0 seconds. The server
    /// checks the range.
    pub(super) fn imported(&self) -> Option<ImportedOffset> {
        let legacy_key = self.legacy_key?;
        (self.imported_seconds > 0).then(|| ImportedOffset {
            legacy_key,
            seconds: u32::try_from(self.imported_seconds).unwrap_or(u32::MAX),
        })
    }

    pub(super) fn sgdb(&self) -> Option<u64> {
        self.sgdb_id
            .and_then(|id| u64::try_from(id).ok())
            .filter(|id| *id > 0)
    }

    pub(super) fn resolve_item(&self) -> ResolveItem {
        ResolveItem {
            local_game_id: self.id.as_uuid(),
            name: self.name.trim().to_owned(),
            sgdb_id: self.sgdb(),
            imported: self.imported(),
        }
    }
}

/// Writes the game's mapping to `user_game`. With a user game that is identified, the local
/// game takes its SGDB ID: always with `overwrite` (the user picked it), else only when it has
/// none. Another game with that ID keeps it: the copy is logged and left. Returns `None` if the
/// game is gone, else whether the SGDB ID changed.
pub(super) async fn apply_mapping(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
    game: GameId,
    user_game: &UserGame,
    overwrite: bool,
    now: Timestamp,
) -> CoreResult<Option<bool>> {
    let local: Option<Option<i64>> = sqlx::query_scalar("SELECT sgdb_id FROM game WHERE id = ?1")
        .bind(game)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(local) = local else {
        return Ok(None);
    };
    mapping::set(conn, account, game, user_game.id, now).await?;
    let Some(remote) = user_game
        .sgdb_id
        .and_then(|id| i64::try_from(id).ok())
        .filter(|id| *id > 0)
    else {
        return Ok(Some(false));
    };
    if local == Some(remote) || (local.is_some() && !overwrite) {
        return Ok(Some(false));
    }
    if let Some((other, _)) = sgdb_owner(conn, remote, game).await? {
        tracing::warn!(
            game_id = %game,
            other = %other,
            "the user game's SteamGridDB ID belongs to another local game; not copied"
        );
        return Ok(Some(false));
    }
    sqlx::query("UPDATE game SET sgdb_id = ?2, updated_at = ?3 WHERE id = ?1")
        .bind(game)
        .bind(remote)
        .bind(now)
        .execute(conn)
        .await?;
    tracing::info!(game_id = %game, "the SteamGridDB ID came from the server");
    Ok(Some(true))
}

/// Another game (also a deleted one) that has this SGDB ID: `game.sgdb_id` is unique.
pub(super) async fn sgdb_owner(
    conn: &mut SqliteConnection,
    sgdb_id: i64,
    except: GameId,
) -> CoreResult<Option<(GameId, String)>> {
    Ok(
        sqlx::query_as("SELECT id, name FROM game WHERE sgdb_id = ?1 AND id != ?2 LIMIT 1")
            .bind(sgdb_id)
            .bind(except)
            .fetch_optional(conn)
            .await?,
    )
}

/// The `game.conflict` of a local SGDB ID that another game has.
pub(super) fn sgdb_conflict(other: GameId, name: &str) -> CoreError {
    CoreError::conflict(
        Entity::Game,
        other,
        format!("\"{name}\" is already this SteamGridDB game"),
    )
}

/// The condition on a `session.upsert` row `o` (with its session `s`, `LEFT JOIN`ed) that it can
/// be sent now: the session is gone (the row is dropped), or its game is mapped for the account
/// `?1` and not deleted. A session of an unmapped or deleted game waits.
macro_rules! upsert_sendable {
    () => {
        "(s.id IS NULL OR EXISTS (
            SELECT 1 FROM game AS g
            JOIN game_cloud_mapping AS m ON m.game_id = g.id AND m.cloud_account_id = ?1
            WHERE g.id = s.game_id AND g.is_deleted = 0))"
    };
}

/// A `session.upsert` row with its session, if it still exists.
#[derive(sqlx::FromRow)]
struct UpsertRow {
    id: OutboxEntryId,
    entity_id: Uuid,
    game_id: Option<GameId>,
    started_at: Option<Timestamp>,
    ended_at: Option<Timestamp>,
    source: Option<SessionSource>,
    visibility: Option<Visibility>,
}

impl UpsertRow {
    /// The upsert, or `None` when the session is gone or still runs.
    fn upsert(&self) -> Option<Result<SessionUpsert, &'static str>> {
        let (game, started, ended, source, visibility) = (
            self.game_id?,
            self.started_at?,
            self.ended_at?,
            self.source?,
            self.visibility?,
        );
        let (Some(started_at), Some(ended_at)) = (
            WireTime::from_unix_ms(started),
            WireTime::from_unix_ms(ended),
        ) else {
            return Some(Err(protocol::codes::SESSIONS_INVALID_RANGE));
        };
        Some(Ok(SessionUpsert {
            local_session_id: self.entity_id,
            local_game_id: game.as_uuid(),
            started_at,
            ended_at,
            source: match source {
                SessionSource::Tracked => protocol::SessionSource::Tracked,
                SessionSource::Manual => protocol::SessionSource::Manual,
                SessionSource::Imported => protocol::SessionSource::Imported,
            },
            visibility: match visibility {
                Visibility::Public => protocol::Visibility::Public,
                Visibility::Private => protocol::Visibility::Private,
            },
        }))
    }
}

async fn due_upserts(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
    now: Timestamp,
    limit: usize,
) -> CoreResult<Vec<UpsertRow>> {
    Ok(sqlx::query_as(concat!(
        "SELECT o.id, o.entity_id, s.game_id, s.started_at, s.ended_at, s.source, s.visibility
         FROM sync_outbox AS o
         LEFT JOIN game_session AS s ON s.id = o.entity_id
         WHERE o.cloud_account_id = ?1 AND o.kind = 'session.upsert' AND o.next_attempt_at <= ?2
           AND ",
        upsert_sendable!(),
        " ORDER BY o.created_at, o.id
         LIMIT ?3"
    ))
    .bind(account)
    .bind(now)
    .bind(i64::try_from(limit).unwrap_or(i64::MAX))
    .fetch_all(conn)
    .await?)
}

/// Whether a row can be sent now: a due `game.resolve` or tombstone, or a due upsert that
/// `upsert_sendable!` allows.
async fn has_sendable(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
    now: Timestamp,
) -> CoreResult<bool> {
    Ok(sqlx::query_scalar(concat!(
        "SELECT EXISTS (
             SELECT 1 FROM sync_outbox AS o
             LEFT JOIN game_session AS s ON s.id = o.entity_id AND o.kind = 'session.upsert'
             WHERE o.cloud_account_id = ?1 AND o.next_attempt_at <= ?2
               AND (o.kind IN ('game.resolve', 'session.delete')
                    OR (o.kind = 'session.upsert' AND ",
        upsert_sendable!(),
        ")))"
    ))
    .bind(account)
    .bind(now)
    .fetch_one(conn)
    .await?)
}

/// The next attempt after `now` of any row of the account.
async fn next_due(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
    now: Timestamp,
) -> CoreResult<Option<Timestamp>> {
    Ok(sqlx::query_scalar(
        "SELECT min(next_attempt_at) FROM sync_outbox
         WHERE cloud_account_id = ?1 AND next_attempt_at > ?2",
    )
    .bind(account)
    .bind(now)
    .fetch_one(conn)
    .await?)
}

/// Records a failed attempt of each row.
async fn fail_rows(cloud: &Cloud, ids: &[OutboxEntryId], error: &str) -> CoreResult<()> {
    let now = db::now();
    crate::games::write_tx(cloud.pool(), async |conn| {
        for id in ids {
            outbox::mark_attempt(conn, *id, error, now, cloud.jitter()).await?;
        }
        Ok(())
    })
    .await
}

/// What the worker needs of the service. [`Cloud`] (through a weak handle) is the real one; the
/// tests of the schedule use a fake.
pub(crate) trait Runner: Send + Sync + 'static {
    /// Runs once. `None`: the service is gone, stop. `Some(wake)`: look again after `wake`.
    fn run(&self, trigger: Trigger) -> impl Future<Output = Option<Option<Duration>>> + Send;

    /// Outbox rows were written: tell the UI the new number.
    fn written(&self) -> impl Future<Output = ()> + Send;
}

/// The worker's handle to the service. Weak, so that the worker never keeps the core alive.
struct WeakCloud(Weak<super::service::Inner>);

impl Runner for WeakCloud {
    async fn run(&self, trigger: Trigger) -> Option<Option<Duration>> {
        let cloud = Cloud::upgrade(&self.0)?;
        Some(cloud.run(trigger).await.wake_in)
    }

    async fn written(&self) {
        if let Some(cloud) = Cloud::upgrade(&self.0)
            && matches!(cloud.current_account().await, Ok(Some(_)))
        {
            cloud.emit_changed().await;
        }
    }
}

/// The worker's loop: see the module documentation.
pub(crate) async fn worker_loop<R: Runner>(runner: R, signal: Arc<Notify>, timing: SyncTiming) {
    let mut trigger = Some(Trigger::Start);
    let mut next_tick = Instant::now() + timing.tick;
    let mut debounce: Option<Instant> = None;
    let mut wake: Option<Instant> = None;
    loop {
        if let Some(trigger) = trigger.take() {
            match runner.run(trigger).await {
                None => return,
                Some(after) => wake = after.map(|d| Instant::now() + d.max(MIN_WAKE)),
            }
        }
        // A deadline for the branches that are off; `select!` does not poll them.
        let never = Instant::now() + Duration::from_secs(365 * 24 * 3600);
        tokio::select! {
            () = signal.notified() => {
                runner.written().await;
                debounce.get_or_insert_with(|| Instant::now() + timing.debounce);
            }
            () = tokio::time::sleep_until(debounce.unwrap_or(never)), if debounce.is_some() => {
                debounce = None;
                trigger = Some(Trigger::Outbox);
            }
            () = tokio::time::sleep_until(wake.unwrap_or(never)), if wake.is_some() => {
                wake = None;
                trigger = Some(Trigger::Due);
            }
            () = tokio::time::sleep_until(next_tick) => {
                next_tick = Instant::now() + timing.tick;
                trigger = Some(Trigger::Tick);
            }
        }
    }
}

impl Cloud {
    fn upgrade(inner: &Weak<super::service::Inner>) -> Option<Self> {
        inner.upgrade().map(Self::from_inner)
    }

    /// Starts the sync worker on the current tokio runtime. A second call does nothing.
    pub(crate) fn start_sync(&self) {
        let mut worker = self.sync_shared().worker();
        if worker.is_some() {
            return;
        }
        let runner = WeakCloud(self.downgrade());
        let signal = self.events().outbox_signal();
        let timing = self.timing().sync;
        *worker = Some(tokio::spawn(worker_loop(runner, signal, timing)));
        tracing::debug!("the sync worker started");
    }

    /// Stops the sync worker (the core shuts down). A run in progress stops at its next await.
    pub(crate) fn stop_sync(&self) {
        if let Some(worker) = self.sync_shared().worker().take() {
            worker.abort();
        }
    }

    /// An authenticated call: the access token (refreshed when it is missing or about to expire),
    /// and on any `401` one refresh and one retry ([ADR 0047] § The worker).
    ///
    /// [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
    pub(crate) async fn api<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        request: &Request<'_>,
        body: Option<&B>,
    ) -> Result<T, ApiError> {
        let (server, token) = self.access_token().await.map_err(ApiError::Core)?;
        match self
            .client()
            .call_with(&server, request, Some(&token), body)
            .await
        {
            Err(error) if error.has_status(401) => {
                tracing::info!(
                    code = error.code().unwrap_or("none"),
                    path = request.path,
                    "the server refused the access token; refreshing once"
                );
                drop(token);
                self.refresh().await.map_err(ApiError::Core)?;
                let (server, token) = self.access_token().await.map_err(ApiError::Core)?;
                self.client()
                    .call_with(&server, request, Some(&token), body)
                    .await
                    .map_err(ApiError::Http)
            }
            other => other.map_err(ApiError::Http),
        }
    }

    /// **Sync now**: a run now, also after a version pause, without waiting for the worker's
    /// backoff. It waits for a run that is in progress. The result shows in `cloud_status` and
    /// `cloud-sync-changed`.
    ///
    /// # Errors
    ///
    /// `cloud.no_account`; `cloud.needs_reauth` or `cloud.not_connected` when the account is not
    /// `active`.
    pub async fn sync_now(&self) -> CoreResult<()> {
        let account = self
            .current_account()
            .await?
            .ok_or_else(|| CoreError::from(CloudFailure::NoAccount))?;
        match account.status {
            AccountStatus::Active => {}
            AccountStatus::NeedsReauth => return Err(CloudFailure::NeedsReauth.into()),
            AccountStatus::Disconnected => return Err(CloudFailure::NotConnected.into()),
        }
        self.run(Trigger::Manual).await;
        Ok(())
    }

    /// One run (see the module documentation), after any run in progress.
    pub(crate) async fn run(&self, trigger: Trigger) -> RunReport {
        let _one_at_a_time = self.sync_shared().run_lock.lock().await;
        let account = match self.current_account().await {
            Ok(Some(account)) if account.status == AccountStatus::Active => account,
            Ok(_) => {
                return RunReport {
                    outcome: RunOutcome::Skipped,
                    wake_in: None,
                };
            }
            Err(error) => {
                tracing::warn!(code = %error.code(), "cannot read the cloud account");
                return RunReport {
                    outcome: RunOutcome::Skipped,
                    wake_in: None,
                };
            }
        };
        if trigger == Trigger::Manual {
            let mut state = self.sync_shared().lock();
            state.paused_reason = None;
            state.backoff_until = None;
        } else {
            let state = self.sync_shared().lock();
            if state.paused_reason.is_some() {
                return RunReport {
                    outcome: RunOutcome::Skipped,
                    wake_in: None,
                };
            }
            if let Some(until) = state.backoff_until
                && until > Instant::now()
            {
                return RunReport {
                    outcome: RunOutcome::Skipped,
                    wake_in: Some(until - Instant::now()),
                };
            }
        }
        if matches!(trigger, Trigger::Outbox | Trigger::Due) {
            match self.sendable(account.id).await {
                Ok(true) => {}
                Ok(false) => {
                    return RunReport {
                        outcome: RunOutcome::Skipped,
                        wake_in: self.next_wake(account.id).await,
                    };
                }
                Err(error) => {
                    tracing::warn!(code = %error.code(), "cannot read the outbox");
                    return RunReport {
                        outcome: RunOutcome::Skipped,
                        wake_in: None,
                    };
                }
            }
        }

        tracing::debug!(?trigger, "sync run");
        let mut context = RunContext::default();
        let result = self.run_steps(&account, &mut context).await;
        if context.queued {
            self.events().outbox_written();
        }
        if !context.games_changed.is_empty() {
            self.events().emit(GamesChanged {
                game_ids: std::mem::take(&mut context.games_changed),
            });
        }
        let outcome = self.finish_run(&account, result, context).await;
        self.emit_changed().await;
        let wake_in = match &outcome {
            RunOutcome::Failed { retry_in, .. } => Some(*retry_in),
            RunOutcome::Done { .. } => self.next_wake(account.id).await,
            _ => None,
        };
        RunReport { outcome, wake_in }
    }

    async fn sendable(&self, account: CloudAccountId) -> CoreResult<bool> {
        let mut conn = self.pool().acquire().await?;
        has_sendable(&mut conn, account, db::now()).await
    }

    async fn next_wake(&self, account: CloudAccountId) -> Option<Duration> {
        let now = db::now();
        let next = async {
            let mut conn = self.pool().acquire().await?;
            next_due(&mut conn, account, now).await
        };
        match next.await {
            Ok(next) => next.map(|at| Duration::from_millis(u64::try_from(at - now).unwrap_or(0))),
            Err(error) => {
                tracing::warn!(code = %error.code(), "cannot read the outbox");
                None
            }
        }
    }

    async fn run_steps(
        &self,
        account: &CloudAccount,
        context: &mut RunContext,
    ) -> Result<(), RunError> {
        self.check_versions(account).await?;
        self.resolve_step(account, context).await?;
        self.tombstone_step(account, context).await?;
        self.upsert_step(account, context).await?;
        Ok(())
    }

    /// Records the result of a run in the shared state and the account.
    async fn finish_run(
        &self,
        account: &CloudAccount,
        result: Result<(), RunError>,
        context: RunContext,
    ) -> RunOutcome {
        match result {
            Ok(()) => {
                let errors = context.error.is_some();
                {
                    let mut state = self.sync_shared().lock();
                    state.failures = 0;
                    state.backoff_until = None;
                    state.last_error = context.error;
                }
                if !errors {
                    let marked = async {
                        let mut conn = self.pool().acquire().await?;
                        accounts::set_last_synced(&mut conn, account.id, db::now()).await
                    };
                    if let Err(error) = marked.await {
                        tracing::warn!(code = %error.code(), "cannot record the sync time");
                    }
                }
                tracing::debug!(errors, "sync run done");
                RunOutcome::Done { errors }
            }
            Err(RunError::Pause(reason)) => {
                tracing::warn!(reason = %reason, "the server's version does not match; sync paused");
                self.sync_shared().lock().paused_reason = Some(reason.clone());
                RunOutcome::Paused(reason)
            }
            Err(RunError::Wait { code, at_least }) => {
                let mut state = self.sync_shared().lock();
                let formula = Duration::from_millis(
                    u64::try_from(outbox::backoff_ms(state.failures, self.jitter().unit()))
                        .unwrap_or(0),
                );
                let retry_in =
                    at_least.map_or(formula, |wait| formula.max(wait.min(MAX_RETRY_AFTER)));
                state.failures += 1;
                state.backoff_until = Some(Instant::now() + retry_in);
                state.last_error = Some(code.clone());
                tracing::info!(code = %code, ?retry_in, "sync run failed; waiting");
                RunOutcome::Failed { code, retry_in }
            }
            Err(RunError::Stopped(code)) => {
                tracing::info!(code = %code, "the account cannot sync; the worker stops for it");
                self.sync_shared().lock().last_error = Some(code.clone());
                RunOutcome::Stopped(code)
            }
        }
    }

    /// `server-info`: the versions, and whether the SGDB proxy is on.
    async fn check_versions(&self, account: &CloudAccount) -> Result<(), RunError> {
        let server = ServerUrl::from_stored(&account.server_url)?;
        let info = match self.client().server_info(&server).await {
            Ok(info) => info,
            Err(error) => {
                return match ApiError::Http(error).classify() {
                    Err(stop) => Err(stop),
                    // An error answer of `server-info` is a broken server: wait.
                    Ok(code) => Err(RunError::Wait {
                        code,
                        at_least: None,
                    }),
                };
            }
        };
        if let Err(error) = check_server_info(&info, DESKTOP_VERSION) {
            self.sync_shared().lock().proxy = None;
            return Err(RunError::Pause(error.code()));
        }
        self.sync_shared().lock().proxy = Some((info.sgdb_proxy, Instant::now()));
        Ok(())
    }

    /// The `game.resolve` rows, [`RESOLVE_CHUNK`] per call.
    async fn resolve_step(
        &self,
        account: &CloudAccount,
        context: &mut RunContext,
    ) -> Result<(), RunError> {
        for _ in 0..MAX_CALLS_PER_STEP {
            let rows = {
                let mut conn = self.pool().acquire().await.map_err(CoreError::from)?;
                outbox::due(
                    &mut conn,
                    account.id,
                    OutboxKind::GameResolve,
                    db::now(),
                    RESOLVE_CHUNK as i64,
                )
                .await?
            };
            if rows.is_empty() {
                return Ok(());
            }
            let full = rows.len() == RESOLVE_CHUNK;
            // The items, read now: a game that is gone or deleted is not resolved, and its row
            // goes (a restore queues it again).
            let (items, sent, dropped) = {
                let mut conn = self.pool().acquire().await.map_err(CoreError::from)?;
                let mut items = Vec::new();
                let mut sent: HashMap<Uuid, OutboxEntryId> = HashMap::new();
                let mut dropped = Vec::new();
                for row in &rows {
                    match CloudGame::load(&mut conn, GameId::from_uuid(row.entity_id)).await? {
                        Some(game) if !game.is_deleted => {
                            items.push(game.resolve_item());
                            sent.insert(row.entity_id, row.id);
                        }
                        _ => dropped.push(row.id),
                    }
                }
                (items, sent, dropped)
            };
            if !dropped.is_empty() {
                let mut conn = self.pool().acquire().await.map_err(CoreError::from)?;
                outbox::delete(&mut conn, &dropped).await?;
            }
            if !items.is_empty() {
                let request = Request {
                    method: Method::POST,
                    path: "/api/v1/devices/me/games:resolve",
                    query: &[],
                    max_body: Some(RESOLVE_MAX_ANSWER),
                };
                let body = ResolveRequest { games: items };
                match self.api::<ResolveResponse, _>(&request, Some(&body)).await {
                    Ok(answer) => {
                        self.apply_resolve(account.id, sent, answer.results, context)
                            .await?;
                    }
                    Err(error) => {
                        let text = error.classify()?;
                        tracing::warn!(error = %text, "games:resolve failed");
                        let ids: Vec<OutboxEntryId> = sent.into_values().collect();
                        fail_rows(self, &ids, &text).await?;
                        context.error = Some(text);
                        return Ok(());
                    }
                }
            }
            if !full {
                return Ok(());
            }
        }
        Ok(())
    }

    async fn apply_resolve(
        &self,
        account: CloudAccountId,
        mut sent: HashMap<Uuid, OutboxEntryId>,
        results: Vec<ResolveResult>,
        context: &mut RunContext,
    ) -> CoreResult<()> {
        let now = db::now();
        let mut copied = Vec::new();
        let mut decisions = 0_usize;
        crate::games::write_tx(self.pool(), async |conn| {
            for result in &results {
                let Some(row) = sent.remove(&result.local_game_id()) else {
                    continue;
                };
                let game = GameId::from_uuid(result.local_game_id());
                match result {
                    ResolveResult::Mapped { user_game, .. } => {
                        if apply_mapping(conn, account, game, user_game, false, now).await?
                            == Some(true)
                        {
                            copied.push(game);
                        }
                    }
                    ResolveResult::NeedsDecision { .. } => decisions += 1,
                    ResolveResult::Rejected { code, .. } => {
                        tracing::warn!(game_id = %game, code = %code, "the server refused a game");
                        rejections::insert(
                            conn,
                            account,
                            OutboxKind::GameResolve,
                            game.as_uuid(),
                            code,
                            None,
                            now,
                        )
                        .await?;
                    }
                }
                outbox::delete(conn, &[row]).await?;
            }
            // A game the answer left out is tried again later.
            for row in sent.values() {
                outbox::mark_attempt(conn, *row, "no answer for this game", now, self.jitter())
                    .await?;
            }
            Ok(())
        })
        .await?;
        if decisions > 0 {
            tracing::info!(games = decisions, "games need identifying");
        }
        context.games_changed.extend(copied);
        Ok(())
    }

    /// The tombstones, [`TOMBSTONE_CHUNK`] per call.
    async fn tombstone_step(
        &self,
        account: &CloudAccount,
        context: &mut RunContext,
    ) -> Result<(), RunError> {
        for _ in 0..MAX_CALLS_PER_STEP {
            let rows = {
                let mut conn = self.pool().acquire().await.map_err(CoreError::from)?;
                outbox::due(
                    &mut conn,
                    account.id,
                    OutboxKind::SessionDelete,
                    db::now(),
                    TOMBSTONE_CHUNK as i64,
                )
                .await?
            };
            if rows.is_empty() {
                return Ok(());
            }
            let ids: Vec<OutboxEntryId> = rows.iter().map(|row| row.id).collect();
            let body = TombstonesRequest {
                local_session_ids: rows.iter().map(|row| row.entity_id).collect(),
            };
            let request = Request {
                method: Method::POST,
                path: "/api/v1/sessions:delete",
                query: &[],
                max_body: None,
            };
            match self
                .api::<TombstonesResponse, _>(&request, Some(&body))
                .await
            {
                Ok(answer) => {
                    tracing::debug!(
                        sent = ids.len(),
                        deleted = answer.deleted,
                        "tombstones sent"
                    );
                    let mut conn = self.pool().acquire().await.map_err(CoreError::from)?;
                    outbox::delete(&mut conn, &ids).await?;
                }
                Err(error) => {
                    let text = error.classify()?;
                    tracing::warn!(error = %text, "sessions:delete failed");
                    fail_rows(self, &ids, &text).await?;
                    context.error = Some(text);
                    return Ok(());
                }
            }
            if rows.len() < TOMBSTONE_CHUNK {
                return Ok(());
            }
        }
        Ok(())
    }

    /// The session upserts of mapped games, [`UPSERT_CHUNK`] per call.
    async fn upsert_step(
        &self,
        account: &CloudAccount,
        context: &mut RunContext,
    ) -> Result<(), RunError> {
        for _ in 0..MAX_CALLS_PER_STEP {
            let now = db::now();
            let rows = {
                let mut conn = self.pool().acquire().await.map_err(CoreError::from)?;
                due_upserts(&mut conn, account.id, now, UPSERT_CHUNK).await?
            };
            if rows.is_empty() {
                return Ok(());
            }
            let full = rows.len() == UPSERT_CHUNK;
            let wire_now = WireTime::from_unix_ms(now).unwrap_or(WireTime::MAX);
            let mut gone = Vec::new();
            let mut refused = Vec::new();
            let mut sessions = Vec::new();
            let mut sent: HashMap<Uuid, (OutboxEntryId, GameId)> = HashMap::new();
            for row in &rows {
                match row.upsert() {
                    None => gone.push(row.id),
                    Some(Err(code)) => refused.push((row.id, row.entity_id, code)),
                    Some(Ok(upsert)) => match upsert.check(wire_now) {
                        Err(code) => refused.push((row.id, row.entity_id, code)),
                        Ok(()) => {
                            if let Some(game) = row.game_id {
                                sent.insert(upsert.local_session_id, (row.id, game));
                            }
                            sessions.push(upsert);
                        }
                    },
                }
            }
            if !gone.is_empty() || !refused.is_empty() {
                crate::games::write_tx(self.pool(), async |conn| {
                    outbox::delete(conn, &gone).await?;
                    for (row, session, code) in &refused {
                        tracing::warn!(session_id = %session, code = %code, "a session fails the server's checks; not sent");
                        rejections::insert(
                            conn,
                            account.id,
                            OutboxKind::SessionUpsert,
                            *session,
                            code,
                            Some("Refused on this PC before sending"),
                            now,
                        )
                        .await?;
                        outbox::delete(conn, &[*row]).await?;
                    }
                    Ok(())
                })
                .await?;
            }
            if !sessions.is_empty() {
                let request = Request {
                    method: Method::POST,
                    path: "/api/v1/sessions:batch",
                    query: &[],
                    max_body: Some(BATCH_MAX_ANSWER),
                };
                let body = SessionsBatchRequest { sessions };
                match self
                    .api::<SessionsBatchResponse, _>(&request, Some(&body))
                    .await
                {
                    Ok(answer) => {
                        self.apply_batch(account.id, sent, answer.results, context)
                            .await?;
                    }
                    Err(error) => {
                        let text = error.classify()?;
                        tracing::warn!(error = %text, "sessions:batch failed");
                        let ids: Vec<OutboxEntryId> =
                            sent.into_values().map(|(id, _)| id).collect();
                        fail_rows(self, &ids, &text).await?;
                        context.error = Some(text);
                        return Ok(());
                    }
                }
            }
            if !full {
                return Ok(());
            }
        }
        Ok(())
    }

    async fn apply_batch(
        &self,
        account: CloudAccountId,
        mut sent: HashMap<Uuid, (OutboxEntryId, GameId)>,
        results: Vec<SessionResult>,
        context: &mut RunContext,
    ) -> CoreResult<()> {
        let now = db::now();
        let mut queued = false;
        crate::games::write_tx(self.pool(), async |conn| {
            for result in &results {
                let Some((row, game)) = sent.remove(&result.local_session_id()) else {
                    continue;
                };
                match result {
                    SessionResult::Stored { .. } | SessionResult::Duplicate { .. } => {
                        outbox::delete(conn, &[row]).await?;
                    }
                    SessionResult::Rejected {
                        local_session_id,
                        code,
                    } => {
                        tracing::warn!(session_id = %local_session_id, code = %code, "the server refused a session");
                        rejections::insert(
                            conn,
                            account,
                            OutboxKind::SessionUpsert,
                            *local_session_id,
                            code,
                            None,
                            now,
                        )
                        .await?;
                        outbox::delete(conn, &[row]).await?;
                    }
                    SessionResult::NotMapped { .. } => {
                        // The mapping is gone on the server: map the game again; the session
                        // waits for it (ADR 0045 § A mapping that is gone).
                        if mapping::clear(conn, account, game).await? {
                            tracing::info!(game_id = %game, "the server lost the game's mapping; resolving it again");
                        }
                        outbox::enqueue(conn, account, OutboxKind::GameResolve, game.as_uuid(), now)
                            .await?;
                        queued = true;
                    }
                }
            }
            for (row, _) in sent.values() {
                outbox::mark_attempt(conn, *row, "no answer for this session", now, self.jitter())
                    .await?;
            }
            Ok(())
        })
        .await?;
        context.queued |= queued;
        Ok(())
    }

    // The backfill and the session sync setting.

    /// The account that takes changes (`active` or `needs_reauth`).
    async fn queuing_account(&self) -> CoreResult<CloudAccount> {
        let account = self
            .current_account()
            .await?
            .ok_or_else(|| CoreError::from(CloudFailure::NoAccount))?;
        if !account.status.queues_changes() {
            return Err(CloudFailure::NotConnected.into());
        }
        Ok(account)
    }

    /// Answers the backfill question of the first connect ([ADR 0047] § The backfill): **All**
    /// turns session sync on and queues every ended session of the games that are not deleted;
    /// **From now on** turns it on and queues nothing; **None** turns it off and drops the
    /// waiting upserts. The answer is kept, so the question is not asked again.
    ///
    /// # Errors
    ///
    /// `cloud.no_account`; `cloud.not_connected` for a disconnected account.
    ///
    /// [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
    pub async fn backfill(&self, choice: BackfillChoice) -> CoreResult<()> {
        let account = self.queuing_account().await?;
        let sync = if choice == BackfillChoice::None {
            SessionSync::Off
        } else {
            SessionSync::On
        };
        self.write_session_sync(account.id, sync, Some(choice))
            .await?;
        let queued = if choice == BackfillChoice::All {
            self.queue_history(account.id).await?
        } else {
            0
        };
        tracing::info!(?choice, queued, "the backfill question was answered");
        self.after_settings_change().await;
        Ok(())
    }

    /// Turns session sync on or off (Settings → Cloud). Off drops the waiting upserts; the
    /// tombstones stay.
    ///
    /// # Errors
    ///
    /// `cloud.no_account`.
    pub async fn set_session_sync(&self, on: bool) -> CoreResult<()> {
        let account = self
            .current_account()
            .await?
            .ok_or_else(|| CoreError::from(CloudFailure::NoAccount))?;
        let sync = if on {
            SessionSync::On
        } else {
            SessionSync::Off
        };
        self.write_session_sync(account.id, sync, None).await?;
        tracing::info!(on, "session sync changed");
        self.after_settings_change().await;
        Ok(())
    }

    /// **Upload all history** (Settings → Cloud): turns session sync on and queues every ended
    /// session of the games that are not deleted. Returns how many sessions were queued (also
    /// those that were queued already).
    ///
    /// # Errors
    ///
    /// `cloud.no_account`; `cloud.not_connected` for a disconnected account.
    pub async fn upload_history(&self) -> CoreResult<u32> {
        let account = self.queuing_account().await?;
        self.write_session_sync(account.id, SessionSync::On, None)
            .await?;
        let queued = self.queue_history(account.id).await?;
        tracing::info!(queued, "the session history was queued");
        self.after_settings_change().await;
        Ok(queued)
    }

    async fn after_settings_change(&self) {
        self.emit_changed().await;
        self.events().outbox_written();
    }

    async fn write_session_sync(
        &self,
        account: CloudAccountId,
        sync: SessionSync,
        choice: Option<BackfillChoice>,
    ) -> CoreResult<()> {
        let now = db::now();
        crate::games::write_tx(self.pool(), async |conn| {
            accounts::set_session_sync(conn, account, sync, now).await?;
            if let Some(choice) = choice {
                accounts::set_backfill_choice(conn, account, choice, now).await?;
            }
            if sync == SessionSync::Off {
                sqlx::query("DELETE FROM sync_outbox WHERE cloud_account_id = ?1 AND kind = ?2")
                    .bind(account)
                    .bind(OutboxKind::SessionUpsert)
                    .execute(&mut *conn)
                    .await?;
            }
            Ok(())
        })
        .await
    }

    /// Queues `session.upsert` for every ended session of the games that are not deleted, oldest
    /// first, [`BACKFILL_CHUNK`] per transaction, so that tracking never waits long for the
    /// database.
    async fn queue_history(&self, account: CloudAccountId) -> CoreResult<u32> {
        let mut after: Option<(Timestamp, SessionId)> = None;
        let mut queued: u32 = 0;
        loop {
            let now = db::now();
            let chunk = crate::games::write_tx(self.pool(), async |conn| {
                let (started, id) = after.unwrap_or((i64::MIN, SessionId::from_uuid(Uuid::nil())));
                let sessions: Vec<(Timestamp, SessionId)> = sqlx::query_as(
                    "SELECT s.started_at, s.id FROM game_session AS s
                     JOIN game AS g ON g.id = s.game_id
                     WHERE s.ended_at IS NOT NULL AND g.is_deleted = 0
                       AND (s.started_at > ?1 OR (s.started_at = ?1 AND s.id > ?2))
                     ORDER BY s.started_at, s.id
                     LIMIT ?3",
                )
                .bind(started)
                .bind(id)
                .bind(BACKFILL_CHUNK)
                .fetch_all(&mut *conn)
                .await?;
                for (_, session) in &sessions {
                    outbox::enqueue(
                        conn,
                        account,
                        OutboxKind::SessionUpsert,
                        session.as_uuid(),
                        now,
                    )
                    .await?;
                }
                Ok(sessions)
            })
            .await?;
            queued = queued.saturating_add(u32::try_from(chunk.len()).unwrap_or(u32::MAX));
            match chunk.last() {
                Some(last) if chunk.len() == BACKFILL_CHUNK as usize => after = Some(*last),
                _ => return Ok(queued),
            }
        }
    }

    /// The rejections of the account, newest first (`cloud_rejections`); none without an
    /// account.
    ///
    /// # Errors
    ///
    /// `internal.database`.
    pub async fn rejections(&self) -> CoreResult<Vec<CloudRejection>> {
        let Some(account) = self.current_account().await? else {
            return Ok(Vec::new());
        };
        let mut conn = self.pool().acquire().await?;
        Ok(rejections::list(&mut conn, account.id)
            .await?
            .into_iter()
            .map(|row| CloudRejection {
                kind: row.kind,
                entity_id: row.entity_id,
                code: row.code,
                message: row.message,
                rejected_at: row.rejected_at,
            })
            .collect())
    }

    // The SGDB proxy flag.

    /// Whether the account's server has the SGDB proxy on ([ADR 0046]): the account is `active`,
    /// and the last `server-info` (at most [`SyncTiming::proxy_info_ttl`] old, else asked now)
    /// matched the versions and said `sgdb_proxy: true`.
    ///
    /// [ADR 0046]: ../../../../docs/decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md
    pub(crate) async fn sgdb_proxy_on(&self) -> bool {
        let Ok(Some(account)) = self.current_account().await else {
            return false;
        };
        if account.status != AccountStatus::Active {
            return false;
        }
        let ttl = self.timing().sync.proxy_info_ttl;
        if let Some((on, checked)) = self.sync_shared().lock().proxy
            && checked.elapsed() < ttl
        {
            return on;
        }
        let Ok(server) = ServerUrl::from_stored(&account.server_url) else {
            return false;
        };
        // A server that does not answer, or does not match, counts as "off" for the same time,
        // so that each search does not wait for it again; a sync run that works sets it anew.
        let on = match self.client().server_info(&server).await {
            Ok(info) => check_server_info(&info, DESKTOP_VERSION).is_ok() && info.sgdb_proxy,
            Err(error) => {
                tracing::debug!(?error, "cannot ask the server whether its SGDB proxy is on");
                false
            }
        };
        self.sync_shared().lock().proxy = Some((on, Instant::now()));
        on
    }

    /// Forgets the cached `sgdb_proxy` flag, so that the next lookup asks `server-info`.
    #[cfg(test)]
    pub(crate) fn forget_sgdb_proxy_flag(&self) {
        self.sync_shared().lock().proxy = None;
    }

    /// The server said `sgdb.disabled`: the proxy is off until the next `server-info`.
    pub(crate) fn sgdb_proxy_gone(&self) {
        self.sync_shared().lock().proxy = Some((false, Instant::now()));
    }
}

/// A row of `sync_rejection` as the sync details show it (`cloud_rejections`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
pub struct CloudRejection {
    /// What was refused: `session.upsert`, `game.resolve`, …
    #[specta(type = String)]
    pub kind: OutboxKind,
    /// The session or game.
    pub entity_id: Uuid,
    /// The server's code (or the local check's), such as `sessions.too_long`.
    pub code: String,
    pub message: Option<String>,
    pub rejected_at: Timestamp,
}
