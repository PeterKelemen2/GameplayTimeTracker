//! Session persistence: the writes the tracker makes, the running-session list for the UI, and crash
//! recovery (docs/architecture/desktop.md § Tracking).
//!
//! The tracker owns the session state machine. This service only stores what the tracker decided:
//!
//! 1. [`Sessions::start_tracked`] when a session reaches `tracking.min_session_s` ([ADR 0013])
//! 2. [`Sessions::heartbeat`] at most every `tracking.heartbeat_interval_s`
//! 3. [`Sessions::close`] when the grace period runs out
//!
//! The service does not send events. Each write returns the [`Session`], and
//! [`Session::started_event`] and [`Session::ended_event`] build the payload that the caller emits.
//!
//! All timestamps come from the caller. The tracker computes them as `started_at` plus the time
//! elapsed on a clock that a wall-clock change does not move (desktop.md § Failure handling), so they
//! are never before `started_at`. The database refuses a session that ends before it starts.
//!
//! Manual sessions (M3) will be added here, next to these writes.
//!
//! [ADR 0013]: ../../docs/decisions/0013-sessions-written-at-minimum-length.md

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

use crate::db;
use crate::error::{CoreError, CoreResult, Entity};
use crate::events::{SessionEnded, SessionStarted};
use crate::ids::{GameId, LocalUserId, SessionId};
use crate::model::{SessionSource, Timestamp, Visibility};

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

/// The sessions service. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Sessions {
    pool: SqlitePool,
    local_user_id: LocalUserId,
}

impl Sessions {
    pub(crate) const fn new(pool: SqlitePool, local_user_id: LocalUserId) -> Self {
        Self {
            pool,
            local_user_id,
        }
    }

    /// Writes a running tracked session: `ended_at = NULL`, `source = 'tracked'`.
    ///
    /// Visibility is `public`: the privacy mode it snapshots arrives with the cloud milestones.
    ///
    /// # Errors
    ///
    /// - `game.not_found` if the game does not exist or is deleted
    /// - `session.conflict` if the game already has a running session (details name it)
    /// - `validation.invalid` if `last_activity_at` is before `started_at`
    pub async fn start_tracked(
        &self,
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
        // can come in between.
        let inserted: Option<Session> = sqlx::query_as(concat!(
            "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at,
                                       last_activity_at, source, visibility, created_at, updated_at)
             SELECT ?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?8
             WHERE EXISTS (SELECT 1 FROM game WHERE id = ?2 AND is_deleted = 0)
               AND NOT EXISTS (SELECT 1 FROM game_session WHERE game_id = ?2 AND ended_at IS NULL)
             RETURNING ",
            session_columns!()
        ))
        .bind(SessionId::generate())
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

        // Nothing was inserted: find out why.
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
            Some(id) => Err(CoreError::conflict(
                Entity::Session,
                id,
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
    /// `updated_at` is not changed. The heartbeat is bookkeeping for crash recovery, not an edit.
    ///
    /// # Errors
    ///
    /// - `session.not_found` if there is no such session
    /// - `session.conflict` if the session has already ended
    /// - `validation.invalid` if `at` is before the session start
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
        Err(self.write_refused(id, "last_activity_at").await)
    }

    /// Closes a running session at `ended_at` and returns it, for the `session-ended` event.
    ///
    /// # Errors
    ///
    /// - `session.not_found` if there is no such session
    /// - `session.conflict` if the session has already ended
    /// - `validation.invalid` if `ended_at` is before the session start
    pub async fn close(&self, id: SessionId, ended_at: Timestamp) -> CoreResult<Session> {
        let closed: Option<Session> = sqlx::query_as(concat!(
            "UPDATE game_session SET ended_at = ?2, updated_at = ?3
             WHERE id = ?1 AND ended_at IS NULL AND started_at <= ?2
             RETURNING ",
            session_columns!()
        ))
        .bind(id)
        .bind(ended_at)
        .bind(db::now())
        .fetch_optional(&self.pool)
        .await?;
        match closed {
            Some(session) => {
                tracing::debug!(session_id = %id, game_id = %session.game_id, "session closed");
                Ok(session)
            }
            None => Err(self.write_refused(id, "ended_at").await),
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

    /// The error for a heartbeat or close that changed no row.
    async fn write_refused(&self, id: SessionId, field: &str) -> CoreError {
        match self.get(id).await {
            Err(error) => error,
            Ok(session) if session.ended_at.is_some() => {
                CoreError::conflict(Entity::Session, id, "The session has already ended")
            }
            Ok(_) => CoreError::invalid_field(field, "The time cannot be before the session start"),
        }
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
        let closed: Vec<SessionId> = sqlx::query_scalar(
            "UPDATE game_session SET ended_at = last_activity_at, updated_at = ?1
             WHERE ended_at IS NULL
             RETURNING id",
        )
        .bind(db::now())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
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
        Core::open_in_memory().await.expect("open core")
    }

    #[tokio::test]
    async fn tracked_session_lifecycle() {
        let core = core().await;
        let game = insert_game(&core, "Game").await;
        let sessions = core.sessions();

        let session = sessions
            .start_tracked(game, 1_000, 11_000)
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
        assert_eq!(closed.last_activity_at, Some(41_000));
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
            .start_tracked(game, 50_000, 60_000)
            .await
            .expect("second session");
    }

    #[tokio::test]
    async fn several_games_can_run_at_once_but_one_game_runs_one_session() {
        let core = core().await;
        let a = insert_game(&core, "A").await;
        let b = insert_game(&core, "B").await;
        let sessions = core.sessions();
        let first = sessions.start_tracked(a, 2_000, 12_000).await.expect("a");
        sessions.start_tracked(b, 1_000, 11_000).await.expect("b");

        let error = sessions
            .start_tracked(a, 3_000, 13_000)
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
            .start_tracked(game, 0, 10_000)
            .await
            .expect_err("deleted");
        assert_eq!(error.code(), "game.not_found");

        let error = core
            .sessions()
            .start_tracked(GameId::generate(), 0, 10_000)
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
            .start_tracked(game, 10_000, 9_999)
            .await
            .expect_err("before start");
        assert_eq!(error.code(), "validation.invalid");

        let session = sessions
            .start_tracked(game, 10_000, 20_000)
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
            .expect_err("closed twice");
        assert_eq!(error.code(), "session.conflict");
        let error = sessions
            .heartbeat(session.id, 40_000)
            .await
            .expect_err("closed");
        assert_eq!(error.code(), "session.conflict");

        let missing = SessionId::generate();
        assert_eq!(
            sessions
                .heartbeat(missing, 1)
                .await
                .expect_err("missing")
                .code(),
            "session.not_found"
        );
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
            .start_tracked(game, 0, 10_000)
            .await
            .expect("start");
        core.games().delete(game).await.expect("delete game");
        core.sessions()
            .close(session.id, 12_000)
            .await
            .expect("close");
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
            .start_tracked(d, 100, 200)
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
                .start_tracked(game, 1_000, 11_000)
                .await
                .expect("start");
            core.sessions()
                .heartbeat(running.id, 41_000)
                .await
                .expect("heartbeat");
            let zero = core
                .sessions()
                .start_tracked(other, 2_000, 2_000)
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
