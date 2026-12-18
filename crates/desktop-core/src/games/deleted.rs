//! The deleted-games view ([ADR 0050], desktop.md § Deleted games): the list of soft-deleted games,
//! restoring one, and purging one after a native confirmation.
//!
//! [ADR 0050]: ../../../../docs/decisions/0050-the-deleted-games-view-on-the-desktop.md

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use super::{GameDetail, Games, emit_changed, load_detail, write_tx};
use crate::assets::{ImageKind, ImageStore};
use crate::backups::{BackupConfirmRequest, BackupConfirmer};
use crate::cloud::outbox;
use crate::db;
use crate::error::{CoreError, CoreResult, Entity};
use crate::ids::{GameId, SessionId};
use crate::launcher::Confirmation;
use crate::model::LaunchKind;

/// A soft-deleted game in the list (`games_list_deleted`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type, sqlx::FromRow)]
pub struct DeletedGame {
    pub id: GameId,
    pub name: String,
    pub sgdb_id: Option<i64>,
    /// The absolute path of the icon, as in `GameSummary::icon_file`, or `None`.
    pub icon_file: Option<String>,
    /// Every session of the game, of any source.
    pub session_count: i64,
    /// Every ended session plus the imported playtime, from the `game_totals` view.
    pub total_seconds: i64,
    /// The save snapshots the game keeps.
    pub snapshot_count: i64,
}

impl DeletedGame {
    fn resolve_icon(mut self, images: Option<&ImageStore>) -> Self {
        let id = self.id;
        self.icon_file = self.icon_file.take().and_then(|relative| {
            images?
                .resolve(id, ImageKind::Icon, &relative)?
                .into_os_string()
                .into_string()
                .ok()
        });
        self
    }
}

/// What `games_purge_via_dialog` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum PurgeOutcome {
    Purged,
    /// The user declined, or the dialog could not open. Nothing changed.
    Declined,
}

/// What the purge confirmation shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeInfo {
    pub game_name: String,
    pub session_count: i64,
    pub snapshot_count: i64,
}

/// The purge confirmation: the counts first, the game's name last (as the backup dialogs do). The
/// approve button is **Purge**.
#[must_use]
pub fn purge_confirm_request(info: &PurgeInfo) -> BackupConfirmRequest {
    let lines = [
        "The game is deleted for good, with its play sessions, its save backup settings and its \
         save snapshots. This cannot be undone. The files in the save folder are not touched."
            .to_owned(),
        "If this PC is connected to a server, the sessions are removed there too.".to_owned(),
        String::new(),
        format!("Sessions: {}", info.session_count),
        format!("Snapshots: {}", info.snapshot_count),
        format!(
            "Game: {}",
            crate::backups::confirm::shown_name(&info.game_name)
        ),
    ];
    BackupConfirmRequest {
        title: "Purge this game?".to_owned(),
        message: lines.join("\n"),
        approve: "Purge".to_owned(),
        cancel: "Cancel".to_owned(),
    }
}

/// `Some(is_deleted)` of a game, or `None` if there is no such game.
async fn deleted_state(conn: &mut SqliteConnection, id: GameId) -> CoreResult<Option<bool>> {
    Ok(
        sqlx::query_scalar("SELECT is_deleted FROM game WHERE id = ?1")
            .bind(id)
            .fetch_optional(conn)
            .await?,
    )
}

/// Fails with `game.not_found` for an unknown game and `game.not_deleted` for one that is not
/// deleted.
async fn require_deleted(conn: &mut SqliteConnection, id: GameId) -> CoreResult<()> {
    match deleted_state(conn, id).await? {
        None => Err(CoreError::not_found(Entity::Game, id)),
        Some(false) => Err(CoreError::GameNotDeleted { id }),
        Some(true) => Ok(()),
    }
}

/// Fails with `game.conflict`, naming the other game, if an active game has the deleted game's
/// `sgdb_id` or the `target_key` of one of its executable launch configs (ADR 0020).
async fn reject_restore_conflict(conn: &mut SqliteConnection, id: GameId) -> CoreResult<()> {
    let same_sgdb: Option<(GameId, String)> = sqlx::query_as(
        "SELECT o.id, o.name FROM game AS g
         JOIN game AS o ON o.sgdb_id = g.sgdb_id AND o.id != g.id AND o.is_deleted = 0
         WHERE g.id = ?1
         LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((other, name)) = same_sgdb {
        return Err(CoreError::conflict(
            Entity::Game,
            other,
            format!("\"{name}\" is already this SteamGridDB game"),
        ));
    }
    let same_target: Option<(GameId, String)> = sqlx::query_as(
        "SELECT o.id, o.name
         FROM game_launch_config AS c
         JOIN game AS o ON o.id = c.game_id
         WHERE c.kind = ?2 AND o.is_deleted = 0 AND o.id != ?1
           AND c.target_key IN (SELECT target_key FROM game_launch_config
                                WHERE game_id = ?1 AND kind = ?2 AND target_key IS NOT NULL)
         ORDER BY o.created_at, o.id
         LIMIT 1",
    )
    .bind(id)
    .bind(LaunchKind::Executable)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((other, name)) = same_target {
        return Err(CoreError::conflict(
            Entity::Game,
            other,
            format!("\"{name}\" already starts this file"),
        ));
    }
    Ok(())
}

impl Games {
    /// The soft-deleted games (`games_list_deleted`), by name without regard to case, with their
    /// session count, total time and snapshot count.
    pub async fn list_deleted(&self) -> CoreResult<Vec<DeletedGame>> {
        let games: Vec<DeletedGame> = sqlx::query_as(
            "SELECT g.id, g.name, g.sgdb_id, g.icon_path AS icon_file,
                    (SELECT count(*) FROM game_session AS s WHERE s.game_id = g.id)
                        AS session_count,
                    t.total_seconds,
                    (SELECT count(*) FROM backup_snapshot AS b WHERE b.game_id = g.id)
                        AS snapshot_count
             FROM game AS g
             JOIN game_totals AS t ON t.game_id = g.id
             WHERE g.is_deleted = 1",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut games: Vec<DeletedGame> = games
            .into_iter()
            .map(|game| game.resolve_icon(self.images.as_ref()))
            .collect();
        games.sort_by_cached_key(|game| (game.name.to_lowercase(), game.id));
        Ok(games)
    }

    /// Undeletes a game (`games_restore`) and returns it, then emits `games-changed`. Matchers
    /// and launch configs that a replace import removed stay gone ([ADR 0050]).
    ///
    /// The same transaction writes `game.resolve` to the sync outbox for each cloud account that
    /// takes changes ([ADR 0045]).
    ///
    /// # Errors
    ///
    /// - `game.not_found` if there is no such game
    /// - `game.not_deleted` if the game is not deleted
    /// - `game.conflict` if an active game has the same `sgdb_id`, or an executable launch config
    ///   with the same target; `details.id` names it
    ///
    /// [ADR 0045]: ../../../../docs/decisions/0045-game-identity-and-mapping.md
    /// [ADR 0050]: ../../../../docs/decisions/0050-the-deleted-games-view-on-the-desktop.md
    pub async fn restore(&self, id: GameId) -> CoreResult<GameDetail> {
        let detail = write_tx(&self.pool, async |conn| {
            require_deleted(conn, id).await?;
            reject_restore_conflict(conn, id).await?;
            let now = db::now();
            sqlx::query("UPDATE game SET is_deleted = 0, updated_at = ?2 WHERE id = ?1")
                .bind(id)
                .bind(now)
                .execute(&mut *conn)
                .await?;
            outbox::game_needs_resolve(conn, id, now).await?;
            load_detail(conn, self.local_user_id, self.images.as_ref(), id).await
        })
        .await?;
        tracing::info!(game_id = %id, "game restored");
        self.events.outbox_written();
        emit_changed(&self.events, id);
        Ok(detail)
    }

    /// Purges a soft-deleted game after the user approves `confirmer`'s native dialog
    /// (`games_purge_via_dialog`, [ADR 0050]). The dialog names the game, its session count and
    /// its snapshot count. See [`purge_unconfirmed`](Self::purge_unconfirmed) for what a purge
    /// does.
    ///
    /// # Errors
    ///
    /// As [`purge_unconfirmed`](Self::purge_unconfirmed). The not-found and not-deleted checks
    /// run before the dialog too.
    ///
    /// [ADR 0050]: ../../../../docs/decisions/0050-the-deleted-games-view-on-the-desktop.md
    pub async fn purge<C: BackupConfirmer>(
        &self,
        id: GameId,
        confirmer: &C,
    ) -> CoreResult<PurgeOutcome> {
        let info = {
            let mut conn = self.pool.acquire().await?;
            require_deleted(&mut conn, id).await?;
            let (game_name, session_count, snapshot_count): (String, i64, i64) = sqlx::query_as(
                "SELECT name,
                        (SELECT count(*) FROM game_session WHERE game_id = ?1),
                        (SELECT count(*) FROM backup_snapshot WHERE game_id = ?1)
                 FROM game WHERE id = ?1",
            )
            .bind(id)
            .fetch_one(&mut *conn)
            .await?;
            PurgeInfo {
                game_name,
                session_count,
                snapshot_count,
            }
        };
        if confirmer.confirm(&purge_confirm_request(&info)).await != Confirmation::Approved {
            return Ok(PurgeOutcome::Declined);
        }
        self.purge_unconfirmed(id).await?;
        Ok(PurgeOutcome::Purged)
    }

    /// Purges a soft-deleted game without asking ([ADR 0050]). Under the backups root lock, one
    /// transaction deletes the game's snapshot rows, its sessions, its launch and backup configs,
    /// its matchers, its cloud mappings and the game. While any cloud account exists, the same
    /// transaction writes a `session.delete` tombstone for each session and drops the game's
    /// pending outbox rows. After the commit, the game's images folder is removed, GC step 1
    /// reclaims the blobs that no snapshot references, and `games-changed` and `backups-changed`
    /// go out.
    ///
    /// # Errors
    ///
    /// - `game.not_found` if there is no such game
    /// - `game.not_deleted` if the game is not deleted
    /// - `session.running` if the game still has a running session (the tracker ends it soon
    ///   after the delete)
    /// - `backups.busy` while another purge of the game waits or runs
    ///
    /// [ADR 0050]: ../../../../docs/decisions/0050-the-deleted-games-view-on-the-desktop.md
    pub async fn purge_unconfirmed(&self, id: GameId) -> CoreResult<()> {
        let lock = self.backups.lock_for_purge(id).await?;
        if let Some(running) = self.backups.unwritten_session_of(id) {
            return Err(CoreError::SessionRunning { id: running });
        }
        let sessions = write_tx(&self.pool, async |conn| {
            require_deleted(conn, id).await?;
            let running: Option<SessionId> = sqlx::query_scalar(
                "SELECT id FROM game_session WHERE game_id = ?1 AND ended_at IS NULL LIMIT 1",
            )
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?;
            if let Some(running) = running {
                return Err(CoreError::SessionRunning { id: running });
            }
            let now = db::now();
            // The files of each snapshot go with it (ON DELETE CASCADE); the blobs stay for GC.
            sqlx::query("DELETE FROM backup_snapshot WHERE game_id = ?1")
                .bind(id)
                .execute(&mut *conn)
                .await?;
            let sessions: Vec<SessionId> =
                sqlx::query_scalar("DELETE FROM game_session WHERE game_id = ?1 RETURNING id")
                    .bind(id)
                    .fetch_all(&mut *conn)
                    .await?;
            outbox::sessions_deleted(conn, &sessions, now).await?;
            outbox::game_purged(conn, id).await?;
            // Launch configs, matchers, the backup config and the cloud mappings go with the game
            // (ON DELETE CASCADE).
            sqlx::query("DELETE FROM game WHERE id = ?1")
                .bind(id)
                .execute(&mut *conn)
                .await?;
            Ok(sessions)
        })
        .await?;
        drop(lock);
        tracing::info!(game_id = %id, sessions = sessions.len(), "game purged");
        self.events.outbox_written();

        if let Some(store) = self.images.clone() {
            let removed = tokio::task::spawn_blocking(move || store.remove_game(id)).await;
            match removed {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::warn!(kind = ?error.kind(), "cannot remove a purged game's images");
                }
                Err(error) => tracing::warn!(%error, "cannot remove a purged game's images"),
            }
        }
        self.backups.after_purge(id);
        emit_changed(&self.events, id);
        Ok(())
    }
}
