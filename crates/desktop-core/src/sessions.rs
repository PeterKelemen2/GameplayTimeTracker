//! Session persistence: the writes the tracker makes, the running-session list for the UI, and crash
//! recovery (docs/architecture/desktop.md § Tracking).
//!
//! The tracker owns the session state machine. This service only stores what the tracker decided:
//!
//! 1. [`Sessions::start_tracked`] when a session reaches `tracking.min_session_s` ([ADR 0013]),
//!    with the session ID the tracker chose
//! 2. [`Sessions::heartbeat`] at most every `tracking.heartbeat_interval_s`
//! 3. [`Sessions::close`] when the grace period runs out
//!
//! The tracker retries a write whose result it did not see, so each of the three is idempotent
//! for its session ID: a repeated call with the same values succeeds and changes nothing.
//!
//! These writes send no events. Each returns the [`Session`], and [`Session::started_event`] and
//! [`Session::ended_event`] build the payload that the caller emits.
//!
//! All timestamps of these writes come from the caller. The tracker computes them as `started_at`
//! plus the time elapsed on a clock that a wall-clock change does not move (desktop.md § Failure
//! handling), so they are never before `started_at`. The database refuses a session that ends
//! before it starts.
//!
//! The user's own changes (desktop.md § Manual sessions, [ADR 0025]) are here too:
//! [`Sessions::list`], [`Sessions::add_manual`] and [`Sessions::delete`]. The last two emit
//! `games-changed` with the game's ID.
//!
//! [ADR 0013]: ../../docs/decisions/0013-sessions-written-at-minimum-length.md
//! [ADR 0025]: ../../docs/decisions/0025-manual-sessions-and-session-deletion.md

use std::sync::{Arc, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

use crate::cloud::outbox;
use crate::db;
use crate::error::{CoreError, CoreResult, Entity};
use crate::events::{EventBus, GamesChanged, SessionEnded, SessionStarted};
use crate::games::write_tx;
use crate::ids::{GameId, LocalUserId, SessionId};
use crate::model::{SessionSource, Timestamp, Visibility};
use crate::tracker::{Clocks, SystemClocks, UnwrittenSession, UnwrittenSessions};

/// The shortest manual session, in seconds.
pub const MANUAL_MIN_DURATION_S: i64 = 1;

/// The longest manual session, in seconds: 7 days, the cloud's limit for any session.
pub const MANUAL_MAX_DURATION_S: i64 = 604_800;

/// The earliest start of a manual session: 2000-01-01T00:00:00Z, the cloud's lower bound.
pub const MANUAL_EARLIEST_START: Timestamp = 946_684_800_000;

/// The most sessions [`Sessions::list`] returns at once.
pub const LIST_PAGE_SIZE: i64 = 200;

/// The columns of [`Session`], in its field order. A macro, so that `concat!` can build each query
/// as a `&'static str`.
macro_rules! session_columns {
    () => {
        "id, game_id, started_at, ended_at, last_activity_at, source, visibility"
    };
}

/// A row of `game_session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type, sqlx::FromRow)]
pub struct Session {
    pub id: SessionId,
    pub game_id: GameId,
    pub started_at: Timestamp,
    /// `None` while the session runs.
    pub ended_at: Option<Timestamp>,
    /// The last heartbeat.
    pub last_activity_at: Option<Timestamp>,
    pub source: SessionSource,
    pub visibility: Visibility,
}

impl Session {
    /// The `session-started` payload for this session.
    #[must_use]
    pub const fn started_event(&self) -> SessionStarted {
        SessionStarted {
            session_id: self.id,
            game_id: self.game_id,
            started_at: self.started_at,
        }
    }

    /// The `session-ended` payload, or `None` if the session still runs.
    #[must_use]
    pub fn ended_event(&self) -> Option<SessionEnded> {
        self.ended_at.map(|ended_at| SessionEnded {
            session_id: self.id,
            game_id: self.game_id,
            started_at: self.started_at,
            ended_at,
        })
    }
}

/// What crash recovery did on startup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recovery {
    /// Closed at their last heartbeat.
    pub closed: Vec<SessionId>,
    /// Deleted, because they had no length: `last_activity_at` was NULL or not after `started_at`.
    pub discarded: Vec<SessionId>,
}

/// The wall clock that a manual session's `now` is read from. While tracking runs, it is the
/// tracker's own clock, so that both sides of the overlap protocol read the same time.
#[derive(Clone)]
struct WallClock(Arc<RwLock<Arc<dyn Clocks>>>);

impl WallClock {
    fn now(&self) -> Timestamp {
        self.0.read().unwrap_or_else(PoisonError::into_inner).wall()
    }

    fn set(&self, clocks: Arc<dyn Clocks>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = clocks;
    }
}

impl Default for WallClock {
    fn default() -> Self {
        Self(Arc::new(RwLock::new(Arc::new(SystemClocks))))
    }
}

impl std::fmt::Debug for WallClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WallClock")
    }
}

/// A manual session that passed the bounds, with the unwritten sessions of the tracker that
/// overlap it, copied under the lock ([`Sessions::add_manual`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManualPlan {
    game_id: GameId,
    started_at: Timestamp,
    ended_at: Timestamp,
    unwritten: Vec<UnwrittenSession>,
}

/// Whether `[a_start, a_end)` and `[b_start, b_end)` overlap: each starts before the other ends.
/// An end of `None` is open (a running session).
const fn overlaps(
    a_start: Timestamp,
    a_end: Option<Timestamp>,
    b_start: Timestamp,
    b_end: Option<Timestamp>,
) -> bool {
    let a_before_b_ends = match b_end {
        Some(end) => a_start < end,
        None => true,
    };
    let b_before_a_ends = match a_end {
        Some(end) => b_start < end,
        None => true,
    };
    a_before_b_ends && b_before_a_ends
}

/// The fields of an overlapping session, for [`CoreError::SessionOverlap`].
#[derive(Debug, Clone, Copy, sqlx::FromRow)]
struct Overlapping {
    id: SessionId,
    started_at: Timestamp,
    ended_at: Option<Timestamp>,
    source: SessionSource,
}

impl From<Overlapping> for CoreError {
    fn from(o: Overlapping) -> Self {
        Self::SessionOverlap {
            session_id: o.id,
            started_at: o.started_at,
            ended_at: o.ended_at,
            session_source: o.source,
        }
    }
}

/// The sessions service. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Sessions {
    pool: SqlitePool,
    local_user_id: LocalUserId,
    events: EventBus,
    /// The tracker's sessions that have no row with their end yet (ADR 0025).
    unwritten: UnwrittenSessions,
    clock: WallClock,
}

impl Sessions {
    pub(crate) fn new(pool: SqlitePool, local_user_id: LocalUserId, events: EventBus) -> Self {
        Self {
            pool,
            local_user_id,
            events,
            unwritten: UnwrittenSessions::default(),
            clock: WallClock::default(),
        }
    }

    /// The list that the tracker publishes its unwritten sessions in.
    pub(crate) fn unwritten(&self) -> &UnwrittenSessions {
        &self.unwritten
    }

    /// `now` on the clock of manual sessions, and a copy of the tracker's unwritten sessions, both
    /// read under the tracker's lock, as [`plan_manual`](Self::plan_manual) reads them. For the
    /// JSON import (`transfer`), which checks its sessions with the same overlap rule.
    pub(crate) fn now_and_unwritten(&self) -> (Timestamp, Vec<UnwrittenSession>) {
        let list = self.unwritten.lock();
        let now = self.clock.now();
        let copy = list.clone();
        drop(list);
        (now, copy)
    }

    /// Reads `now` for manual sessions from `clocks`: the tracker's clocks, or fakes in tests.
    pub(crate) fn use_clocks(&self, clocks: Arc<dyn Clocks>) {
        self.clock.set(clocks);
    }

    /// The wall clock's `now` that manual sessions use: the tracker's clock while tracking runs.
    /// The v2 importer reads it too, so no imported session ends after the tracker's `now`.
    pub(crate) fn wall_now(&self) -> Timestamp {
        self.clock.now()
    }

    /// Writes a running tracked session with the ID the tracker chose: `ended_at = NULL`,
    /// `source = 'tracked'`.
    ///
    /// **Idempotent per session ID.** The tracker retries a write whose result it did not see
    /// (desktop.md § Tracking; [`SessionSink`](crate::tracker::SessionSink)). If a session with
    /// this ID already exists for the same game and start, it is returned as it is, and no second
    /// row is written. This holds even if that session has ended or its game was deleted since.
    ///
    /// Visibility is `public`: the privacy mode it snapshots arrives with the cloud milestones.
    ///
    /// # Errors
    ///
    /// - `game.not_found` if the game does not exist or is deleted
    /// - `session.conflict` if the game already has a running session with another ID (details
    ///   name it), or if the ID belongs to a different session
    /// - `validation.invalid` if `last_activity_at` is before `started_at`
    pub async fn start_tracked(
        &self,
        id: SessionId,
        game_id: GameId,
        started_at: Timestamp,
        last_activity_at: Timestamp,
    ) -> CoreResult<Session> {
        if last_activity_at < started_at {
            return Err(CoreError::invalid_field(
                "last_activity_at",
                "The last activity cannot be before the session start",
            ));
        }
        // One statement checks the game and the running session and inserts, so no other write
        // can come in between. `ON CONFLICT (id) DO NOTHING` makes a repeated start insert
        // nothing; the checks below then find the existing row.
        let inserted: Option<Session> = sqlx::query_as(concat!(
            "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at,
                                       last_activity_at, source, visibility, created_at, updated_at)
             SELECT ?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?8
             WHERE EXISTS (SELECT 1 FROM game WHERE id = ?2 AND is_deleted = 0)
               AND NOT EXISTS (SELECT 1 FROM game_session WHERE game_id = ?2 AND ended_at IS NULL)
             ON CONFLICT (id) DO NOTHING
             RETURNING ",
            session_columns!()
        ))
        .bind(id)
        .bind(game_id)
        .bind(self.local_user_id)
        .bind(started_at)
        .bind(last_activity_at)
        .bind(SessionSource::Tracked)
        .bind(Visibility::Public)
        .bind(db::now())
        .fetch_optional(&self.pool)
        .await?;
        if let Some(session) = inserted {
            tracing::debug!(session_id = %session.id, %game_id, "session written");
            return Ok(session);
        }

        // Nothing was inserted: find out why. A repeated start first.
        match self.get(id).await {
            Ok(existing) if existing.game_id == game_id && existing.started_at == started_at => {
                tracing::debug!(session_id = %id, %game_id, "session was already written");
                return Ok(existing);
            }
            Ok(_) => {
                return Err(CoreError::conflict(
                    Entity::Session,
                    id,
                    "Another session already has this ID",
                ));
            }
            Err(CoreError::NotFound { .. }) => {}
            Err(error) => return Err(error),
        }
        let deleted: Option<bool> = sqlx::query_scalar("SELECT is_deleted FROM game WHERE id = ?1")
            .bind(game_id)
            .fetch_optional(&self.pool)
            .await?;
        if deleted != Some(false) {
            return Err(CoreError::not_found(Entity::Game, game_id));
        }
        let running: Option<SessionId> = sqlx::query_scalar(
            "SELECT id FROM game_session WHERE game_id = ?1 AND ended_at IS NULL LIMIT 1",
        )
        .bind(game_id)
        .fetch_optional(&self.pool)
        .await?;
        match running {
            Some(running) => Err(CoreError::conflict(
                Entity::Session,
                running,
                "The game already has a running session",
            )),
            None => Err(CoreError::Internal {
                detail: format!("session insert for game {game_id} matched no rule"),
            }),
        }
    }

    /// Records a heartbeat of a running session. `last_activity_at` never moves back: an older `at`
    /// leaves it as it is.
    ///
    /// A heartbeat for a session that does not exist or has already ended does nothing and
    /// succeeds. The tracker may retry a heartbeat after the session's end was written, or after
    /// its start was dropped because its game was deleted, and neither is an error.
    ///
    /// `updated_at` is not changed. The heartbeat is bookkeeping for crash recovery, not an edit.
    ///
    /// # Errors
    ///
    /// `validation.invalid` if the session runs and `at` is before its start.
    pub async fn heartbeat(&self, id: SessionId, at: Timestamp) -> CoreResult<()> {
        let updated = sqlx::query(
            "UPDATE game_session SET last_activity_at = max(coalesce(last_activity_at, ?2), ?2)
             WHERE id = ?1 AND ended_at IS NULL AND started_at <= ?2",
        )
        .bind(id)
        .bind(at)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if updated > 0 {
            return Ok(());
        }
        match self.get(id).await {
            Ok(session) if session.ended_at.is_none() => Err(CoreError::invalid_field(
                "last_activity_at",
                "The time cannot be before the session start",
            )),
            Ok(_) | Err(CoreError::NotFound { .. }) => {
                tracing::debug!(session_id = %id, "heartbeat for a session that is not running; ignored");
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Closes a running session at `ended_at` and returns it, for the `session-ended` event. The
    /// end is also the last activity: `last_activity_at = ended_at`.
    ///
    /// **Idempotent per session ID.** Closing a session that has already ended at this same
    /// `ended_at` changes nothing and returns it. A session whose game was deleted can still be
    /// closed.
    ///
    /// The same transaction writes `session.upsert` to the sync outbox for each cloud account that
    /// takes sessions ([`crate::cloud::outbox`]). A repeated close writes nothing more.
    ///
    /// # Errors
    ///
    /// - `session.not_found` if there is no such session
    /// - `session.conflict` if the session has already ended at another time
    /// - `validation.invalid` if `ended_at` is before the session start
    pub async fn close(&self, id: SessionId, ended_at: Timestamp) -> CoreResult<Session> {
        let now = db::now();
        // The end and its `session.upsert` commit together (ADR 0047).
        let closed: Option<Session> = write_tx(&self.pool, async |conn| {
            let closed: Option<Session> = sqlx::query_as(concat!(
                "UPDATE game_session SET ended_at = ?2, last_activity_at = ?2, updated_at = ?3
                 WHERE id = ?1 AND ended_at IS NULL AND started_at <= ?2
                 RETURNING ",
                session_columns!()
            ))
            .bind(id)
            .bind(ended_at)
            .bind(now)
            .fetch_optional(&mut *conn)
            .await?;
            if closed.is_some() {
                outbox::sessions_ended(conn, &[id], now).await?;
            }
            Ok(closed)
        })
        .await?;
        if let Some(session) = closed {
            tracing::debug!(session_id = %id, game_id = %session.game_id, "session closed");
            self.events.outbox_written();
            return Ok(session);
        }
        let session = self.get(id).await?;
        match session.ended_at {
            Some(at) if at == ended_at => {
                tracing::debug!(session_id = %id, "session was already closed");
                Ok(session)
            }
            Some(_) => Err(CoreError::conflict(
                Entity::Session,
                id,
                "The session has already ended",
            )),
            None => Err(CoreError::invalid_field(
                "ended_at",
                "The time cannot be before the session start",
            )),
        }
    }

    /// The running sessions of the local user, oldest first (for `sessions_active`).
    pub async fn active(&self) -> CoreResult<Vec<Session>> {
        let sessions = sqlx::query_as(concat!(
            "SELECT ",
            session_columns!(),
            " FROM game_session
             WHERE local_user_id = ?1 AND ended_at IS NULL
             ORDER BY started_at, id"
        ))
        .bind(self.local_user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(sessions)
    }

    /// One session.
    ///
    /// # Errors
    ///
    /// `session.not_found` if there is no such session.
    pub async fn get(&self, id: SessionId) -> CoreResult<Session> {
        sqlx::query_as(concat!(
            "SELECT ",
            session_columns!(),
            " FROM game_session WHERE id = ?1"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| CoreError::not_found(Entity::Session, id))
    }

    /// The sessions of a game, at most [`LIST_PAGE_SIZE`]: the running one first, then newest
    /// first by `started_at`. With `before`, only sessions that start before it: pass the
    /// `started_at` of the last session of a page to get the next page. Works for a deleted game
    /// too.
    ///
    /// # Errors
    ///
    /// `game.not_found` if the game does not exist (deleted games do).
    pub async fn list(
        &self,
        game_id: GameId,
        before: Option<Timestamp>,
    ) -> CoreResult<Vec<Session>> {
        let sessions: Vec<Session> = sqlx::query_as(concat!(
            "SELECT ",
            session_columns!(),
            " FROM game_session
             WHERE game_id = ?1 AND (?2 IS NULL OR started_at < ?2)
             ORDER BY ended_at IS NULL DESC, started_at DESC, id DESC
             LIMIT ?3"
        ))
        .bind(game_id)
        .bind(before)
        .bind(LIST_PAGE_SIZE)
        .fetch_all(&self.pool)
        .await?;
        if sessions.is_empty() && self.game_state(game_id).await?.is_none() {
            return Err(CoreError::not_found(Entity::Game, game_id));
        }
        Ok(sessions)
    }

    /// Adds a manual session `[started_at, started_at + duration_s × 1000)` and returns it, then
    /// emits `games-changed` with the game's ID ([ADR 0025]). `last_activity_at = ended_at`,
    /// visibility `public`.
    ///
    /// The overlap check covers every session of the game, of any source: the rows (a running
    /// one counts up to now) and the tracker's sessions that have no row with their end yet. It
    /// reads the unwritten list and `now` under the tracker's lock, then one SQL statement checks
    /// the rows and inserts, so a session the tracker starts at the same moment cannot slip
    /// through (see the ADR for the argument).
    ///
    /// # Errors
    ///
    /// - `validation.invalid` with the field: `duration_s` outside 1 s to 7 days; `started_at`
    ///   before 2000-01-01, or a session that ends after now
    /// - `game.not_found` if the game does not exist or is deleted
    /// - `session.overlap` with the first overlapping session by `started_at`
    ///
    /// [ADR 0025]: ../../docs/decisions/0025-manual-sessions-and-session-deletion.md
    pub async fn add_manual(
        &self,
        game_id: GameId,
        started_at: Timestamp,
        duration_s: i64,
    ) -> CoreResult<Session> {
        let plan = self.plan_manual(game_id, started_at, duration_s)?;
        self.insert_manual(plan).await
    }

    /// The first half of [`add_manual`](Self::add_manual): the bounds, `now` and the copy of the
    /// overlapping unwritten sessions, all under the tracker's lock. No `.await` here.
    pub(crate) fn plan_manual(
        &self,
        game_id: GameId,
        started_at: Timestamp,
        duration_s: i64,
    ) -> CoreResult<ManualPlan> {
        if !(MANUAL_MIN_DURATION_S..=MANUAL_MAX_DURATION_S).contains(&duration_s) {
            return Err(CoreError::invalid_field(
                "duration_s",
                "The duration must be from 1 second to 7 days",
            ));
        }
        if started_at < MANUAL_EARLIEST_START {
            return Err(CoreError::invalid_field(
                "started_at",
                "The session cannot start before the year 2000",
            ));
        }
        let in_future =
            || CoreError::invalid_field("started_at", "The session cannot end in the future");
        // Within the bounds above the product cannot overflow; the sum can, near i64::MAX.
        let ended_at = started_at
            .checked_add(duration_s * 1000)
            .ok_or_else(in_future)?;
        let list = self.unwritten.lock();
        let now = self.clock.now();
        if ended_at > now {
            return Err(in_future());
        }
        let unwritten = list
            .iter()
            .filter(|u| {
                u.game_id == game_id
                    && overlaps(started_at, Some(ended_at), u.started_at, u.ended_at)
            })
            .copied()
            .collect();
        drop(list);
        Ok(ManualPlan {
            game_id,
            started_at,
            ended_at,
            unwritten,
        })
    }

    /// The second half of [`add_manual`](Self::add_manual): one statement checks the game and
    /// the rows and inserts.
    pub(crate) async fn insert_manual(&self, plan: ManualPlan) -> CoreResult<Session> {
        let ManualPlan {
            game_id,
            started_at,
            ended_at,
            unwritten,
        } = plan;
        if unwritten.is_empty() {
            let now = db::now();
            // The session and its `session.upsert` commit together (ADR 0047).
            let inserted: Option<Session> = write_tx(&self.pool, async |conn| {
                let inserted: Option<Session> = sqlx::query_as(concat!(
                    "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at,
                                               last_activity_at, source, visibility, created_at,
                                               updated_at)
                     SELECT ?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7, ?8, ?8
                     WHERE EXISTS (SELECT 1 FROM game WHERE id = ?2 AND is_deleted = 0)
                       AND NOT EXISTS (SELECT 1 FROM game_session
                                       WHERE game_id = ?2 AND started_at < ?5
                                         AND (ended_at IS NULL OR ended_at > ?4))
                     RETURNING ",
                    session_columns!()
                ))
                .bind(SessionId::generate())
                .bind(game_id)
                .bind(self.local_user_id)
                .bind(started_at)
                .bind(ended_at)
                .bind(SessionSource::Manual)
                .bind(Visibility::Public)
                .bind(now)
                .fetch_optional(&mut *conn)
                .await?;
                if let Some(session) = &inserted {
                    outbox::sessions_ended(conn, &[session.id], now).await?;
                }
                Ok(inserted)
            })
            .await?;
            if let Some(session) = inserted {
                tracing::debug!(session_id = %session.id, %game_id, "manual session added");
                self.events.outbox_written();
                self.events.emit(GamesChanged {
                    game_ids: vec![game_id],
                });
                return Ok(session);
            }
        }

        // Not inserted: find out why. The game first.
        if self.game_state(game_id).await? != Some(false) {
            return Err(CoreError::not_found(Entity::Game, game_id));
        }
        let row: Option<Overlapping> = sqlx::query_as(
            "SELECT id, started_at, ended_at, source FROM game_session
             WHERE game_id = ?1 AND started_at < ?3 AND (ended_at IS NULL OR ended_at > ?2)
             ORDER BY started_at, id LIMIT 1",
        )
        .bind(game_id)
        .bind(started_at)
        .bind(ended_at)
        .fetch_optional(&self.pool)
        .await?;
        // The first by `started_at` of the row and the unwritten sessions. A session can be in
        // both (written, its end not yet): the row wins a tie.
        // `min_by_key` keeps the first of equal keys, so the row comes first.
        let first = row
            .into_iter()
            .chain(unwritten.iter().map(|u| Overlapping {
                id: u.session_id,
                started_at: u.started_at,
                ended_at: u.ended_at,
                source: SessionSource::Tracked,
            }))
            .min_by_key(|o| o.started_at);
        match first {
            Some(first) => Err(first.into()),
            None => Err(CoreError::Internal {
                detail: format!("manual session insert for game {game_id} matched no rule"),
            }),
        }
    }

    /// Deletes an ended session of any source, also of a deleted game, then emits
    /// `games-changed` with its game's ID. There is no undo ([ADR 0025]).
    ///
    /// While any cloud account exists, the same transaction removes the session's pending
    /// `session.upsert` and writes a `session.delete` tombstone ([`crate::cloud::outbox`]).
    ///
    /// # Errors
    ///
    /// - `session.not_found` if there is no such session (also for the ID of a session the
    ///   tracker has not written yet)
    /// - `session.running` if the session still runs: the tracker owns it
    ///
    /// [ADR 0025]: ../../docs/decisions/0025-manual-sessions-and-session-deletion.md
    pub async fn delete(&self, id: SessionId) -> CoreResult<()> {
        // A second round only if the session ended between the two statements of the first.
        for _ in 0..2 {
            // The delete and its tombstone commit together (ADR 0047).
            let deleted: Option<GameId> = write_tx(&self.pool, async |conn| {
                let deleted: Option<GameId> = sqlx::query_scalar(
                    "DELETE FROM game_session WHERE id = ?1 AND ended_at IS NOT NULL
                     RETURNING game_id",
                )
                .bind(id)
                .fetch_optional(&mut *conn)
                .await?;
                if deleted.is_some() {
                    outbox::sessions_deleted(conn, &[id], db::now()).await?;
                }
                Ok(deleted)
            })
            .await?;
            if let Some(game_id) = deleted {
                tracing::debug!(session_id = %id, %game_id, "session deleted");
                self.events.outbox_written();
                self.events.emit(GamesChanged {
                    game_ids: vec![game_id],
                });
                return Ok(());
            }
            if self.get(id).await?.ended_at.is_none() {
                return Err(CoreError::SessionRunning { id });
            }
        }
        Err(CoreError::Internal {
            detail: format!("session {id} could not be deleted"),
        })
    }

    /// `Some(is_deleted)` of a game, or `None` if there is no such game.
    async fn game_state(&self, game_id: GameId) -> CoreResult<Option<bool>> {
        Ok(
            sqlx::query_scalar("SELECT is_deleted FROM game WHERE id = ?1")
                .bind(game_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Crash recovery, run once on startup before the tracker starts (desktop.md § Failure
    /// handling). Every session with `ended_at IS NULL` was left running by a crash or a power
    /// loss:
    ///
    /// - A session with a heartbeat after its start is closed at its last heartbeat:
    ///   `ended_at = last_activity_at`. At most one heartbeat interval of play is lost.
    /// - A session with no length (`last_activity_at` is NULL or not after `started_at`) is
    ///   **deleted**. It holds no playtime, so closing it would only leave a zero-length row in the
    ///   history. The tracker writes a session with `last_activity_at = started_at +
    ///   tracking.min_session_s` ([ADR 0013]), so this happens only with a minimum length of 0 or
    ///   with rows that the tracker did not write.
    ///
    /// No events are sent: no window is open yet, and the UI reads the state when it opens.
    ///
    /// The closed sessions go into the sync outbox as `session.upsert` in the same transaction,
    /// as a normal end does ([`crate::cloud::outbox`]).
    ///
    /// [ADR 0013]: ../../docs/decisions/0013-sessions-written-at-minimum-length.md
    pub(crate) async fn recover_crashed(&self) -> CoreResult<Recovery> {
        let mut tx = self.pool.begin().await?;
        let discarded: Vec<SessionId> = sqlx::query_scalar(
            "DELETE FROM game_session
             WHERE ended_at IS NULL AND (last_activity_at IS NULL OR last_activity_at <= started_at)
             RETURNING id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let now = db::now();
        let closed: Vec<SessionId> = sqlx::query_scalar(
            "UPDATE game_session SET ended_at = last_activity_at, updated_at = ?1
             WHERE ended_at IS NULL
             RETURNING id",
        )
        .bind(now)
        .fetch_all(&mut *tx)
        .await?;
        // The closed sessions ended: `session.upsert`, in the same transaction (ADR 0047). The
        // discarded ones ran, so they never went into the outbox and need no tombstone.
        outbox::sessions_ended(&mut tx, &closed, now).await?;
        tx.commit().await?;
        if !closed.is_empty() {
            self.events.outbox_written();
        }
        if !closed.is_empty() || !discarded.is_empty() {
            tracing::info!(
                closed = closed.len(),
                discarded = discarded.len(),
                "recovered sessions left running by the previous run"
            );
        }
        Ok(Recovery { closed, discarded })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Core;
    use crate::db::testing::insert_game;
    use crate::events::CoreEvent;

    async fn core() -> Core {
        Core::open_temporary().await.expect("open core")
    }

    #[tokio::test]
    async fn tracked_session_lifecycle() {
        let core = core().await;
        let game = insert_game(&core, "Game").await;
        let sessions = core.sessions();

        let session = sessions
            .start_tracked(SessionId::generate(), game, 1_000, 11_000)
            .await
            .expect("start");
        assert_eq!(session.game_id, game);
        assert_eq!(session.started_at, 1_000);
        assert_eq!(session.ended_at, None);
        assert_eq!(session.last_activity_at, Some(11_000));
        assert_eq!(session.source, SessionSource::Tracked);
        assert_eq!(session.visibility, Visibility::Public);
        assert_eq!(
            session.started_event(),
            SessionStarted {
                session_id: session.id,
                game_id: game,
                started_at: 1_000
            }
        );
        assert_eq!(session.ended_event(), None);
        assert_eq!(
            sessions.active().await.expect("active"),
            vec![session.clone()]
        );

        sessions
            .heartbeat(session.id, 41_000)
            .await
            .expect("heartbeat");
        // An older heartbeat does not move last_activity_at back.
        sessions
            .heartbeat(session.id, 20_000)
            .await
            .expect("heartbeat");
        assert_eq!(
            sessions
                .get(session.id)
                .await
                .expect("get")
                .last_activity_at,
            Some(41_000)
        );

        let closed = sessions.close(session.id, 45_000).await.expect("close");
        assert_eq!(closed.ended_at, Some(45_000));
        // The end is the last activity.
        assert_eq!(closed.last_activity_at, Some(45_000));
        assert_eq!(
            closed.ended_event().map(CoreEvent::from),
            Some(CoreEvent::SessionEnded(SessionEnded {
                session_id: session.id,
                game_id: game,
                started_at: 1_000,
                ended_at: 45_000,
            }))
        );
        assert!(sessions.active().await.expect("active").is_empty());

        // The game can start a new session once the old one ended.
        sessions
            .start_tracked(SessionId::generate(), game, 50_000, 60_000)
            .await
            .expect("second session");
    }

    #[tokio::test]
    async fn several_games_can_run_at_once_but_one_game_runs_one_session() {
        let core = core().await;
        let a = insert_game(&core, "A").await;
        let b = insert_game(&core, "B").await;
        let sessions = core.sessions();
        let first = sessions
            .start_tracked(SessionId::generate(), a, 2_000, 12_000)
            .await
            .expect("a");
        sessions
            .start_tracked(SessionId::generate(), b, 1_000, 11_000)
            .await
            .expect("b");

        let error = sessions
            .start_tracked(SessionId::generate(), a, 3_000, 13_000)
            .await
            .expect_err("conflict");
        assert_eq!(error.code(), "session.conflict");
        assert_eq!(
            crate::error::ErrorPayload::from(&error).details,
            Some(serde_json::json!({ "id": first.id.to_string() }))
        );

        let active = sessions.active().await.expect("active");
        assert_eq!(
            active.iter().map(|s| s.game_id).collect::<Vec<_>>(),
            vec![b, a]
        );
    }

    #[tokio::test]
    async fn start_is_refused_for_a_deleted_or_missing_game() {
        let core = core().await;
        let game = insert_game(&core, "Deleted").await;
        core.games().delete(game).await.expect("delete game");
        let error = core
            .sessions()
            .start_tracked(SessionId::generate(), game, 0, 10_000)
            .await
            .expect_err("deleted");
        assert_eq!(error.code(), "game.not_found");

        let error = core
            .sessions()
            .start_tracked(SessionId::generate(), GameId::generate(), 0, 10_000)
            .await
            .expect_err("missing");
        assert_eq!(error.code(), "game.not_found");
        assert!(core.sessions().active().await.expect("active").is_empty());
    }

    #[tokio::test]
    async fn invalid_times_and_states_are_refused() {
        let core = core().await;
        let game = insert_game(&core, "Game").await;
        let sessions = core.sessions();

        let error = sessions
            .start_tracked(SessionId::generate(), game, 10_000, 9_999)
            .await
            .expect_err("before start");
        assert_eq!(error.code(), "validation.invalid");

        let session = sessions
            .start_tracked(SessionId::generate(), game, 10_000, 20_000)
            .await
            .expect("start");
        let error = sessions
            .heartbeat(session.id, 9_000)
            .await
            .expect_err("before start");
        assert_eq!(error.code(), "validation.invalid");
        let error = sessions
            .close(session.id, 9_000)
            .await
            .expect_err("before start");
        assert_eq!(error.code(), "validation.invalid");

        sessions.close(session.id, 30_000).await.expect("close");
        let error = sessions
            .close(session.id, 40_000)
            .await
            .expect_err("closed twice at different times");
        assert_eq!(error.code(), "session.conflict");

        let missing = SessionId::generate();
        assert_eq!(
            sessions
                .close(missing, 1)
                .await
                .expect_err("missing")
                .code(),
            "session.not_found"
        );
        assert_eq!(
            sessions.get(missing).await.expect_err("missing").code(),
            "session.not_found"
        );
    }

    #[tokio::test]
    async fn a_running_session_can_close_after_its_game_was_deleted() {
        let core = core().await;
        let game = insert_game(&core, "Game").await;
        let session = core
            .sessions()
            .start_tracked(SessionId::generate(), game, 0, 10_000)
            .await
            .expect("start");
        core.games().delete(game).await.expect("delete game");
        core.sessions()
            .close(session.id, 12_000)
            .await
            .expect("close");
    }

    #[tokio::test]
    async fn a_repeated_start_with_the_same_id_writes_one_row() {
        let core = core().await;
        let game = insert_game(&core, "Game").await;
        let sessions = core.sessions();
        let id = SessionId::generate();

        let first = sessions
            .start_tracked(id, game, 1_000, 11_000)
            .await
            .expect("start");
        assert_eq!(first.id, id);
        let again = sessions
            .start_tracked(id, game, 1_000, 11_000)
            .await
            .expect("repeated start");
        assert_eq!(again, first);

        // Still true after the session ended, and after its game was deleted.
        sessions.close(id, 20_000).await.expect("close");
        core.games().delete(game).await.expect("delete game");
        let after = sessions
            .start_tracked(id, game, 1_000, 11_000)
            .await
            .expect("start after end");
        assert_eq!(after.ended_at, Some(20_000));

        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM game_session")
            .fetch_one(core.pool())
            .await
            .expect("count");
        assert_eq!(rows, 1);
    }

    #[tokio::test]
    async fn a_start_that_reuses_an_id_for_another_session_is_refused() {
        let core = core().await;
        let a = insert_game(&core, "A").await;
        let b = insert_game(&core, "B").await;
        let sessions = core.sessions();
        let id = SessionId::generate();
        sessions
            .start_tracked(id, a, 1_000, 11_000)
            .await
            .expect("start");
        for (game, started_at) in [(b, 1_000), (a, 2_000)] {
            let error = sessions
                .start_tracked(id, game, started_at, 12_000)
                .await
                .expect_err("same id, other session");
            assert_eq!(error.code(), "session.conflict");
        }
    }

    #[tokio::test]
    async fn heartbeats_for_unknown_or_ended_sessions_do_nothing() {
        let core = core().await;
        let game = insert_game(&core, "Game").await;
        let sessions = core.sessions();
        sessions
            .heartbeat(SessionId::generate(), 1)
            .await
            .expect("unknown session");

        let session = sessions
            .start_tracked(SessionId::generate(), game, 0, 10_000)
            .await
            .expect("start");
        sessions.close(session.id, 12_000).await.expect("close");
        sessions
            .heartbeat(session.id, 40_000)
            .await
            .expect("ended session");
        let row = sessions.get(session.id).await.expect("get");
        assert_eq!(row.ended_at, Some(12_000));
        assert_eq!(row.last_activity_at, Some(12_000));
    }

    #[tokio::test]
    async fn a_repeated_close_at_the_same_time_succeeds() {
        let core = core().await;
        let game = insert_game(&core, "Game").await;
        let sessions = core.sessions();
        let session = sessions
            .start_tracked(SessionId::generate(), game, 0, 10_000)
            .await
            .expect("start");
        let first = sessions.close(session.id, 12_000).await.expect("close");
        let again = sessions
            .close(session.id, 12_000)
            .await
            .expect("repeated close");
        assert_eq!(again, first);
        assert_eq!(again.last_activity_at, Some(12_000));
    }

    /// Inserts a running session directly, as a crashed run could leave it.
    async fn insert_running(
        core: &Core,
        game: GameId,
        started_at: i64,
        last: Option<i64>,
    ) -> SessionId {
        let id = SessionId::generate();
        sqlx::query(
            "INSERT INTO game_session (id, game_id, local_user_id, started_at, last_activity_at,
                                       created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?4)",
        )
        .bind(id)
        .bind(game)
        .bind(core.local_user_id())
        .bind(started_at)
        .bind(last)
        .execute(core.pool())
        .await
        .expect("insert");
        id
    }

    #[tokio::test]
    async fn recovery_closes_at_the_last_heartbeat_and_drops_zero_length_sessions() {
        let core = core().await;
        let a = insert_game(&core, "A").await;
        let b = insert_game(&core, "B").await;
        let c = insert_game(&core, "C").await;
        let d = insert_game(&core, "D").await;
        let with_heartbeat = insert_running(&core, a, 1_000, Some(31_000)).await;
        let zero_length = insert_running(&core, b, 5_000, Some(5_000)).await;
        let no_heartbeat = insert_running(&core, c, 7_000, None).await;
        let ended = core
            .sessions()
            .start_tracked(SessionId::generate(), d, 100, 200)
            .await
            .expect("start");
        core.sessions().close(ended.id, 300).await.expect("close");

        let recovery = core.sessions().recover_crashed().await.expect("recover");
        assert_eq!(recovery.closed, vec![with_heartbeat]);
        let mut discarded = recovery.discarded.clone();
        discarded.sort();
        let mut expected = vec![zero_length, no_heartbeat];
        expected.sort();
        assert_eq!(discarded, expected);

        let recovered = core.sessions().get(with_heartbeat).await.expect("get");
        assert_eq!(recovered.ended_at, Some(31_000));
        assert_eq!(
            core.sessions()
                .get(zero_length)
                .await
                .expect_err("gone")
                .code(),
            "session.not_found"
        );
        assert_eq!(
            core.sessions().get(ended.id).await.expect("get").ended_at,
            Some(300)
        );
        assert!(core.sessions().active().await.expect("active").is_empty());

        // Nothing left to recover.
        assert_eq!(
            core.sessions().recover_crashed().await.expect("recover"),
            Recovery::default()
        );
    }

    #[tokio::test]
    async fn opening_the_core_recovers_sessions_left_running() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gtt.db");
        let (running, zero) = {
            let core = Core::open(crate::CoreConfig::new(&path))
                .await
                .expect("open");
            let game = insert_game(&core, "Game").await;
            let other = insert_game(&core, "Other").await;
            let running = core
                .sessions()
                .start_tracked(SessionId::generate(), game, 1_000, 11_000)
                .await
                .expect("start");
            core.sessions()
                .heartbeat(running.id, 41_000)
                .await
                .expect("heartbeat");
            let zero = core
                .sessions()
                .start_tracked(SessionId::generate(), other, 2_000, 2_000)
                .await
                .expect("start");
            // The process dies here: no close.
            core.shutdown().await;
            (running.id, zero.id)
        };

        let core = Core::open(crate::CoreConfig::new(&path))
            .await
            .expect("reopen");
        assert!(core.sessions().active().await.expect("active").is_empty());
        assert_eq!(
            core.sessions().get(running).await.expect("get").ended_at,
            Some(41_000)
        );
        assert_eq!(
            core.sessions().get(zero).await.expect_err("gone").code(),
            "session.not_found"
        );
        core.shutdown().await;
    }
}

#[cfg(test)]
mod manual_tests;
