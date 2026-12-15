//! Games, their launch configs and their process matchers (docs/architecture/desktop.md § IPC
//! surface, § Tracking, § Launcher).
//!
//! Three services share one module, because every change to them is a change to a game:
//!
//! - [`Games`] (`games_*`): the library, and [`Games::active_matchers`] for the tracker
//! - [`LaunchConfigs`] (`launch_configs_*`), from [`Games::launch_configs`]
//! - [`Matchers`] (`processes_*`), from [`Games::matchers`]
//!
//! Rules that hold for all three:
//!
//! - **Soft delete.** [`Games::delete`] sets `game.is_deleted`. A deleted game is not found by any
//!   call here, and its sessions stay, so totals and history survive. Its launch configs and matchers
//!   stay in the database, but nothing here returns them.
//! - **One transaction per change.** A write starts with `BEGIN IMMEDIATE`, so that it takes the write
//!   lock before it reads. The checks (for example "is there already such a matcher") then see the
//!   state that the write changes, and another writer cannot slip in between. A failed change rolls
//!   back before its error returns.
//! - **One event per change.** After the commit, the service emits [`GamesChanged`] with the affected
//!   game. A failed change emits nothing. The tracker rebuilds its matcher index on that event.
//! - **The UI is not trusted.** The `validate` module checks paths, URIs and matchers, as
//!   desktop.md § Webview hardening asks. Errors are `validation.invalid` with the field name.
//! - **Totals** come from the `game_totals` view only ([ADR 0009]).
//! - **One local user** ([ADR 0008]): `game.added_by_id` is the core's local user, and `last_played_at`
//!   looks only at that user's sessions.
//!
//! [ADR 0008]: ../../../docs/decisions/0008-single-local-user.md
//! [ADR 0009]: ../../../docs/decisions/0009-legacy-import-v2-only-with-last-session.md

mod launch_configs;
mod matchers;
mod validate;

#[cfg(test)]
mod tests;

use std::path::Path;

use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};

pub use self::launch_configs::{LaunchConfig, LaunchConfigPatch, LaunchConfigs, NewLaunchConfig};
pub use self::matchers::{Matcher, MatcherPatch, Matchers, NewMatcher};
use crate::db;
use crate::error::{CoreError, CoreResult, Entity};
use crate::events::{EventBus, GamesChanged};
use crate::ids::{GameId, LocalUserId};
use crate::model::{LaunchKind, MatcherKind, Timestamp};

/// The select of a [`GameSummary`] for the games that are not deleted, with the local user as `?1`.
/// A macro, so that `concat!` can add the `WHERE` terms of each query.
macro_rules! summary_select {
    () => {
        "SELECT g.id, g.name, t.total_seconds,
                (SELECT max(s.ended_at) FROM game_session AS s
                 WHERE s.game_id = g.id AND s.local_user_id = ?1) AS last_played_at,
                g.created_at
         FROM game AS g
         JOIN game_totals AS t ON t.game_id = g.id
         WHERE g.is_deleted = 0"
    };
}

/// The name of the launch config that `games_create_from_path` makes.
const DEFAULT_CONFIG_NAME: &str = "Default";

/// A game in the library list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type, sqlx::FromRow)]
pub struct GameSummary {
    pub id: GameId,
    pub name: String,
    /// Every ended session plus the imported playtime ([ADR 0009]). A running session does not count:
    /// the UI adds the running time from its own clock.
    ///
    /// [ADR 0009]: ../../../docs/decisions/0009-legacy-import-v2-only-with-last-session.md
    pub total_seconds: i64,
    /// When the latest ended session ended, or `None` if the game was never played.
    pub last_played_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

/// One game with everything that belongs to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct GameDetail {
    pub id: GameId,
    pub name: String,
    /// As in [`GameSummary::total_seconds`].
    pub total_seconds: i64,
    /// As in [`GameSummary::last_played_at`].
    pub last_played_at: Option<Timestamp>,
    pub created_at: Timestamp,
    /// The default config first, then the others, oldest first.
    pub launch_configs: Vec<LaunchConfig>,
    /// Oldest first.
    pub matchers: Vec<Matcher>,
}

impl GameDetail {
    fn new(
        summary: GameSummary,
        launch_configs: Vec<LaunchConfig>,
        matchers: Vec<Matcher>,
    ) -> Self {
        Self {
            id: summary.id,
            name: summary.name,
            total_seconds: summary.total_seconds,
            last_played_at: summary.last_played_at,
            created_at: summary.created_at,
            launch_configs,
            matchers,
        }
    }
}

/// What the UI may change on a game. `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct GamePatch {
    /// The new name: 1 to 200 characters after trimming.
    #[serde(default)]
    pub name: Option<String>,
}

/// Reads a game with its launch configs and matchers, or fails with `game.not_found`. The three reads
/// see one state when `conn` is in a transaction.
async fn load_detail(
    conn: &mut SqliteConnection,
    local_user_id: LocalUserId,
    id: GameId,
) -> CoreResult<GameDetail> {
    let summary: GameSummary = sqlx::query_as(concat!(summary_select!(), " AND g.id = ?2"))
        .bind(local_user_id)
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| CoreError::not_found(Entity::Game, id))?;
    let launch_configs = launch_configs::list_in(conn, id).await?;
    let matchers = matchers::list_in(conn, id).await?;
    Ok(GameDetail::new(summary, launch_configs, matchers))
}

/// Runs `body` in a transaction: it commits if `body` succeeds, and rolls back if it fails.
///
/// A transaction that is dropped rolls back later, on another task. The caller would then get its
/// error while the transaction still holds its locks, and the next call could fail with "database
/// is locked". Here the rollback is finished before the error returns.
async fn in_transaction<T>(
    pool: &SqlitePool,
    begin: &'static str,
    body: impl AsyncFnOnce(&mut SqliteConnection) -> CoreResult<T>,
) -> CoreResult<T> {
    let mut tx = pool.begin_with(begin).await?;
    match body(&mut tx).await {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            if let Err(rollback_error) = tx.rollback().await {
                tracing::warn!(error = %rollback_error, "rollback failed");
            }
            Err(error)
        }
    }
}

/// [`in_transaction`] for a change. It starts with `BEGIN IMMEDIATE`, which takes the write lock
/// before the first read. A plain `BEGIN` reads first and locks later, and then fails at once with
/// "database is locked" if another connection wrote in between, without waiting for the busy
/// timeout. The checks in `body` see the state that its writes change, and no other writer can come
/// in between.
async fn write_tx<T>(
    pool: &SqlitePool,
    body: impl AsyncFnOnce(&mut SqliteConnection) -> CoreResult<T>,
) -> CoreResult<T> {
    in_transaction(pool, "BEGIN IMMEDIATE", body).await
}

/// [`in_transaction`] for reads that must see one state: the reads of `body` all come from one
/// moment, and no write blocks them.
async fn read_tx<T>(
    pool: &SqlitePool,
    body: impl AsyncFnOnce(&mut SqliteConnection) -> CoreResult<T>,
) -> CoreResult<T> {
    in_transaction(pool, "BEGIN", body).await
}

/// Fails with `game.not_found` unless the game exists and is not deleted.
async fn require_game(conn: &mut SqliteConnection, id: GameId) -> CoreResult<()> {
    let found: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM game WHERE id = ?1 AND is_deleted = 0")
            .bind(id)
            .fetch_optional(conn)
            .await?;
    found
        .map(|_| ())
        .ok_or_else(|| CoreError::not_found(Entity::Game, id))
}

/// Emits `games-changed` for one game. Call it after the commit.
fn emit_changed(events: &EventBus, game_id: GameId) {
    events.emit(GamesChanged {
        game_ids: vec![game_id],
    });
}

/// The games service. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Games {
    pool: SqlitePool,
    local_user_id: LocalUserId,
    events: EventBus,
    launch_configs: LaunchConfigs,
    matchers: Matchers,
}

impl Games {
    pub(crate) fn new(pool: SqlitePool, local_user_id: LocalUserId, events: EventBus) -> Self {
        Self {
            launch_configs: LaunchConfigs::new(pool.clone(), events.clone()),
            matchers: Matchers::new(pool.clone(), events.clone()),
            pool,
            local_user_id,
            events,
        }
    }

    /// The launch configs of the games (`launch_configs_*`).
    #[must_use]
    pub const fn launch_configs(&self) -> &LaunchConfigs {
        &self.launch_configs
    }

    /// The process matchers of the games (`processes_*`).
    #[must_use]
    pub const fn matchers(&self) -> &Matchers {
        &self.matchers
    }

    /// The games that are not deleted, by name without regard to case (`games_list`). Games with the
    /// same name are in creation order.
    ///
    /// The order is by Unicode lower-case, not by the locale's collation, so "Émile" sorts after
    /// "Zelda".
    pub async fn list(&self) -> CoreResult<Vec<GameSummary>> {
        let mut games: Vec<GameSummary> = sqlx::query_as(summary_select!())
            .bind(self.local_user_id)
            .fetch_all(&self.pool)
            .await?;
        games.sort_by_cached_key(|game| (game.name.to_lowercase(), game.id));
        Ok(games)
    }

    /// One game with its launch configs and matchers (`games_get`).
    ///
    /// # Errors
    ///
    /// `game.not_found` if the game does not exist or is deleted.
    pub async fn get(&self, id: GameId) -> CoreResult<GameDetail> {
        // One transaction, so that the game, its configs and its matchers are from one moment.
        read_tx(&self.pool, async |conn| {
            load_detail(conn, self.local_user_id, id).await
        })
        .await
    }

    /// Adds the game that a file starts (`games_create_from_path`). In one transaction it creates:
    ///
    /// - the game, named after the file without its extension (trimmed, and cut to 200 characters)
    /// - a default launch config named "Default": an `executable` with the path as target and the
    ///   file's folder as working directory
    /// - an `exe_name` matcher with the file name, extension included
    ///
    /// The path must be absolute and name an existing regular file that is launchable. On Windows
    /// that means a name that ends in `.exe`. On Linux it means an execute bit or a name that ends in
    /// `.exe` (a Wine or Proton game in a prefix). `.lnk` and `.url` files come in M2. The path is
    /// stored as it was given: it is not resolved, so a symbolic link keeps its own name.
    ///
    /// # Errors
    ///
    /// - `validation.invalid` (field `path`) if the path breaks one of those rules
    /// - `game.conflict` if a game that is not deleted already has an executable launch config with
    ///   this target (details name that game; the comparison ignores case on Windows)
    pub async fn create_from_path(&self, path: &str) -> CoreResult<GameDetail> {
        let checked = path.to_owned();
        tokio::task::spawn_blocking(move || validate::game_file(&checked))
            .await
            .map_err(|e| CoreError::Internal {
                detail: e.to_string(),
            })??;

        let file = Path::new(path);
        let file_name = file
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| CoreError::invalid_field("path", "The path has no file name"))?;
        // A name that the matcher check would change (surrounding spaces) or refuse (a `\`, which
        // Linux allows in a file name) would never match the process, so the file is refused.
        validate::no_control("path", file_name)?;
        if validate::matcher(MatcherKind::ExeName, file_name)
            .ok()
            .as_deref()
            != Some(file_name)
        {
            return Err(CoreError::invalid_field(
                "path",
                "The file name cannot be used to recognise the game's process",
            ));
        }
        let stem = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let name: String = stem
            .trim()
            .chars()
            .take(validate::MAX_GAME_NAME_CHARS)
            .collect();
        let name = name.trim();
        if name.is_empty() {
            return Err(CoreError::invalid_field("path", "The file name is empty"));
        }
        let config = NewLaunchConfig {
            name: DEFAULT_CONFIG_NAME.to_owned(),
            kind: LaunchKind::Executable,
            target: path.to_owned(),
            launch_arguments: None,
            working_directory: file.parent().and_then(|p| p.to_str()).map(str::to_owned),
        };

        let id = GameId::generate();
        let now = db::now();
        let detail = write_tx(&self.pool, async |conn| {
            reject_duplicate_target(conn, path).await?;
            sqlx::query(
                "INSERT INTO game (id, name, added_by_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
            )
            .bind(id)
            .bind(name)
            .bind(self.local_user_id)
            .bind(now)
            .execute(&mut *conn)
            .await?;
            launch_configs::insert(conn, id, &config, true).await?;
            matchers::insert(conn, id, MatcherKind::ExeName, file_name).await?;
            load_detail(conn, self.local_user_id, id).await
        })
        .await?;

        tracing::info!(game_id = %id, "game created");
        emit_changed(&self.events, id);
        Ok(detail)
    }

    /// Changes a game (`games_update`) and returns it. A patch with no field changes nothing and
    /// emits no event.
    ///
    /// # Errors
    ///
    /// - `validation.invalid` (field `name`) if the name is empty after trimming, has more than 200
    ///   characters or has a control character
    /// - `game.not_found` if the game does not exist or is deleted
    pub async fn update(&self, id: GameId, patch: GamePatch) -> CoreResult<GameDetail> {
        let name = patch
            .name
            .as_deref()
            .map(|name| validate::name("name", name, validate::MAX_GAME_NAME_CHARS))
            .transpose()?;
        let detail = write_tx(&self.pool, async |conn| {
            if let Some(name) = &name {
                let updated = sqlx::query(
                    "UPDATE game SET name = ?2, updated_at = ?3 WHERE id = ?1 AND is_deleted = 0",
                )
                .bind(id)
                .bind(name)
                .bind(db::now())
                .execute(&mut *conn)
                .await?
                .rows_affected();
                if updated == 0 {
                    return Err(CoreError::not_found(Entity::Game, id));
                }
            }
            load_detail(conn, self.local_user_id, id).await
        })
        .await?;
        if name.is_some() {
            tracing::debug!(game_id = %id, "game updated");
            emit_changed(&self.events, id);
        }
        Ok(detail)
    }

    /// Soft-deletes a game (`games_delete`): it is hidden and no longer tracked, and its sessions
    /// stay. The tracker stops tracking it when it reads [`active_matchers`](Self::active_matchers)
    /// after the `games-changed` event, and then ends the game's running session.
    ///
    /// # Errors
    ///
    /// `game.not_found` if the game does not exist or is already deleted.
    pub async fn delete(&self, id: GameId) -> CoreResult<()> {
        let deleted = sqlx::query(
            "UPDATE game SET is_deleted = 1, updated_at = ?2 WHERE id = ?1 AND is_deleted = 0",
        )
        .bind(id)
        .bind(db::now())
        .execute(&self.pool)
        .await?
        .rows_affected();
        if deleted == 0 {
            return Err(CoreError::not_found(Entity::Game, id));
        }
        tracing::info!(game_id = %id, "game deleted");
        emit_changed(&self.events, id);
        Ok(())
    }

    /// Every matcher of every game that is not deleted, as `(game_id, kind, value)`, for the
    /// tracker. The tracker reads it at start and again after each `games-changed` event. A game
    /// with no matcher has no entry: it is never tracked.
    pub async fn active_matchers(&self) -> CoreResult<Vec<(GameId, MatcherKind, String)>> {
        let matchers = sqlx::query_as(
            "SELECT p.game_id, p.match_kind, p.value
             FROM game_processes AS p
             JOIN game AS g ON g.id = p.game_id
             WHERE g.is_deleted = 0
             ORDER BY p.game_id, p.id",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(matchers)
    }
}

/// Fails with `game.conflict` if a game that is not deleted already starts this executable.
///
/// The paths are compared in Rust, because SQLite's `lower()` knows only ASCII. A library has a few
/// hundred games at most.
async fn reject_duplicate_target(conn: &mut SqliteConnection, target: &str) -> CoreResult<()> {
    let rows: Vec<(GameId, String, String)> = sqlx::query_as(
        "SELECT g.id, g.name, c.target
         FROM game_launch_config AS c
         JOIN game AS g ON g.id = c.game_id
         WHERE g.is_deleted = 0 AND c.kind = ?1
         ORDER BY g.created_at, g.id",
    )
    .bind(LaunchKind::Executable)
    .fetch_all(conn)
    .await?;
    match rows
        .into_iter()
        .find(|(_, _, existing)| validate::same(existing, target))
    {
        Some((id, name, _)) => Err(CoreError::conflict(
            Entity::Game,
            id,
            format!("\"{name}\" already starts this file"),
        )),
        None => Ok(()),
    }
}
