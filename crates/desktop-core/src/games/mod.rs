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
//!   desktop.md § Webview hardening and [ADR 0014] ask. Typed paths are checked as text only.
//!   Errors are `validation.invalid` with the field name.
//! - **Caps.** A game has at most [`MAX_LAUNCH_CONFIGS_PER_GAME`] launch configs and
//!   [`MAX_MATCHERS_PER_GAME`] matchers, and all games together have at most
//!   [`MAX_CMDLINE_MATCHERS`] `cmdline_contains` matchers. A page that runs a script could
//!   otherwise fill the database and make every poll of the tracker slow. Beyond a cap the call
//!   fails with `validation.invalid`. There is no cap on games: each one needs the user to pick a
//!   file in the native picker, so a script cannot add them.
//! - **Totals** come from the `game_totals` view only ([ADR 0009]).
//! - **One local user** ([ADR 0008]): `game.added_by_id` is the core's local user, and `last_played_at`
//!   looks only at that user's sessions.
//!
//! [ADR 0008]: ../../../docs/decisions/0008-single-local-user.md
//! [ADR 0009]: ../../../docs/decisions/0009-legacy-import-v2-only-with-last-session.md
//! [ADR 0014]: ../../../docs/decisions/0014-file-paths-from-native-pickers.md
//! [ADR 0018]: ../../../docs/decisions/0018-launch-confirmations.md

mod launch_configs;
mod matchers;
pub(crate) mod validate;

#[cfg(test)]
mod tests;

use std::path::Path;

use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};

use self::launch_configs::Confirmed;
pub(crate) use self::launch_configs::{
    CheckedFields, StoredLaunchConfig, load_for_launch, store_confirmation,
};
pub use self::launch_configs::{
    LaunchConfig, LaunchConfigPatch, LaunchConfigs, MAX_LAUNCH_CONFIGS_PER_GAME, NewLaunchConfig,
};
pub use self::matchers::{
    MAX_CMDLINE_MATCHERS, MAX_MATCHERS_PER_GAME, Matcher, MatcherPatch, Matchers, NewMatcher,
};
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

/// The name of the launch config that [`Games::create_from_path`] makes.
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

/// Why a game that starts an executable has no `exe_folder` matcher (desktop.md § Matchers, ADR
/// 0015, ADR 0016). The game page shows it, so the user knows why the game matches on less.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum NoFolderReason {
    /// The folder is a file-system root, a drive root or a Wine prefix's `drive_c`.
    Root,
    /// The folder is the user's home folder.
    Home,
    /// The folder is inside a system folder (`/usr`, `/bin`, `C:\Windows`, a prefix's
    /// `drive_c/windows`, …).
    System,
    /// The folder is a `Program Files` or `Program Files (x86)` folder itself.
    ProgramFiles,
    /// Another game has this folder as its `exe_folder` matcher. This game matches on its program
    /// path instead, which wins over the other game's folder.
    SharedFolder,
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
    /// Set when the game has no `exe_folder` matcher and its default launch config's folder
    /// could not have one. `None` when it has one, when the user removed it from a folder that
    /// could have one, or when the default config is a URI.
    pub no_folder_reason: Option<NoFolderReason>,
}

impl GameDetail {
    fn new(
        summary: GameSummary,
        launch_configs: Vec<LaunchConfig>,
        matchers: Vec<Matcher>,
        no_folder_reason: Option<NoFolderReason>,
    ) -> Self {
        Self {
            id: summary.id,
            name: summary.name,
            total_seconds: summary.total_seconds,
            last_played_at: summary.last_played_at,
            created_at: summary.created_at,
            launch_configs,
            matchers,
            no_folder_reason,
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
    let no_folder_reason = no_folder_reason_in(conn, id, &launch_configs, &matchers).await?;
    Ok(GameDetail::new(
        summary,
        launch_configs,
        matchers,
        no_folder_reason,
    ))
}

/// [`GameDetail::no_folder_reason`]: why the folder of the default launch config cannot be the
/// game's `exe_folder` matcher, if the game has none.
async fn no_folder_reason_in(
    conn: &mut SqliteConnection,
    id: GameId,
    launch_configs: &[LaunchConfig],
    matchers: &[Matcher],
) -> CoreResult<Option<NoFolderReason>> {
    if matchers.iter().any(|m| m.kind == MatcherKind::ExeFolder) {
        return Ok(None);
    }
    let Some(folder) = launch_configs
        .iter()
        .find(|c| c.is_default && c.kind == LaunchKind::Executable)
        .and_then(|c| Path::new(&c.target).parent())
        .and_then(Path::to_str)
    else {
        return Ok(None);
    };
    if let Some(reason) = validate::folder_too_broad(folder, home_folder().as_deref()) {
        return Ok(Some(reason));
    }
    Ok(folder_of_another_game(conn, Some(id), folder)
        .await?
        .then_some(NoFolderReason::SharedFolder))
}

/// Whether a game that is not deleted, other than `except`, has `folder` as an `exe_folder`
/// matcher. Compared in Rust with [`validate::same_folder`]: a few short values, one per game.
async fn folder_of_another_game(
    conn: &mut SqliteConnection,
    except: Option<GameId>,
    folder: &str,
) -> CoreResult<bool> {
    let folders: Vec<(GameId, String)> = sqlx::query_as(
        "SELECT p.game_id, p.value
         FROM game_processes AS p
         JOIN game AS g ON g.id = p.game_id
         WHERE g.is_deleted = 0 AND p.match_kind = ?1",
    )
    .bind(MatcherKind::ExeFolder)
    .fetch_all(conn)
    .await?;
    Ok(folders
        .iter()
        .any(|(game, value)| Some(*game) != except && validate::same_folder(value, folder)))
}

/// The user's home folder, for [`validate::folder_too_broad`].
fn home_folder() -> Option<String> {
    std::env::home_dir().and_then(|home| home.into_os_string().into_string().ok())
}

/// The path with every symbolic link resolved, on Linux, as `/proc/<pid>/exe` and the tracker's
/// Wine paths are. `None` elsewhere, or if it cannot be resolved: the path is then used as given.
fn resolved_path(path: &str) -> Option<String> {
    if cfg!(target_os = "linux") {
        std::fs::canonicalize(path)
            .ok()
            .and_then(|p| p.into_os_string().into_string().ok())
    } else {
        None
    }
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

    /// Adds the game that a file starts (`games_add_via_picker`, with the file the user picked in
    /// the native picker). In one transaction it creates:
    ///
    /// - the game, named after the file without its extension (trimmed, and cut to 200 characters)
    /// - a default launch config named "Default": an `executable` with the path as target and the
    ///   file's folder as working directory
    /// - an `exe_name` matcher with the file name, extension included
    /// - an `exe_folder` matcher with the file's folder (ADR 0015), unless the folder is too broad
    ///   ([`NoFolderReason`]). If another game already has that folder, an `exe_path` matcher with
    ///   the file's path instead (ADR 0016). On Linux, both use the path with symbolic links
    ///   resolved, as the tracker sees processes; the launch config keeps the path as given.
    ///
    /// The launch config starts confirmed ([ADR 0018]): the user chose the file in a native dialog,
    /// so the first Play starts it without asking.
    ///
    /// The path is first checked as text, before anything touches the file system: it must be
    /// absolute, and on Windows no UNC or device path (see the `validate` module). Then it must
    /// name an existing regular file that is launchable and is not this app's own executable. On
    /// Windows that means a name that ends in `.exe`. On Linux it means an execute bit or a name
    /// that ends in `.exe` (a Wine or Proton game in a prefix). `.lnk` and `.url` files come in
    /// M2. The path is stored as it was given: it is not resolved, so a symbolic link keeps its
    /// own name.
    ///
    /// # Errors
    ///
    /// - `validation.invalid` (field `path`) if the path breaks one of those rules, or the file
    ///   cannot be read because of the path (it is missing, too long, or loops)
    /// - `game.conflict` if a game that is not deleted already has an executable launch config with
    ///   this target (details name that game). The paths are compared after a lexical
    ///   normalisation: `/usr/bin/./true` and `/usr/bin//true` are `/usr/bin/true`, and on Windows
    ///   `/` is `\` and case is ignored.
    /// - `internal.io` if reading the file fails for another reason
    pub async fn create_from_path(&self, path: &str) -> CoreResult<GameDetail> {
        // As text first: a UNC path must never reach the file system (ADR 0014).
        validate::game_path(path)?;
        let checked = path.to_owned();
        let resolved = tokio::task::spawn_blocking(move || {
            validate::game_file(&checked)?;
            Ok::<_, CoreError>(resolved_path(&checked))
        })
        .await
        .map_err(|e| CoreError::Internal {
            detail: e.to_string(),
        })??;
        let real_path = resolved.unwrap_or_else(|| path.to_owned());
        // The folder matcher, if the folder may have one; checked as text like a typed value.
        let folder = Path::new(&real_path)
            .parent()
            .and_then(Path::to_str)
            .filter(|folder| validate::folder_too_broad(folder, home_folder().as_deref()).is_none())
            .and_then(|folder| validate::matcher(MatcherKind::ExeFolder, folder).ok());

        let file = Path::new(path);
        let file_name = file
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| CoreError::invalid_field("path", "The path has no file name"))?;
        // A name that the matcher check would change (surrounding spaces) or refuse (a `\`, which
        // Linux allows in a file name) would never match the process, so the file is refused.
        validate::plain_text("path", file_name)?;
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
        let key = validate::target_key(path);
        let detail = write_tx(&self.pool, async |conn| {
            reject_duplicate_target(conn, &key).await?;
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
            // The user picked the file in the native picker: the config starts confirmed, and
            // the first Play does not ask (ADR 0018).
            launch_configs::insert(conn, id, &config, true, Confirmed::ByNativePick).await?;
            matchers::insert(conn, id, MatcherKind::ExeName, file_name).await?;
            if let Some(folder) = &folder {
                if !folder_of_another_game(conn, None, folder).await? {
                    matchers::insert(conn, id, MatcherKind::ExeFolder, folder).await?;
                } else if let Ok(exe_path) = validate::matcher(MatcherKind::ExePath, &real_path) {
                    matchers::insert(conn, id, MatcherKind::ExePath, &exe_path).await?;
                }
            }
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

/// Fails with `game.conflict` if a game that is not deleted already starts this executable:
/// one of its executable launch configs has the same [`validate::target_key`]. An indexed lookup.
async fn reject_duplicate_target(conn: &mut SqliteConnection, key: &str) -> CoreResult<()> {
    let found: Option<(GameId, String)> = sqlx::query_as(
        "SELECT g.id, g.name
         FROM game_launch_config AS c
         JOIN game AS g ON g.id = c.game_id
         WHERE c.target_key = ?1 AND c.kind = ?2 AND g.is_deleted = 0
         ORDER BY g.created_at, g.id
         LIMIT 1",
    )
    .bind(key)
    .bind(LaunchKind::Executable)
    .fetch_optional(conn)
    .await?;
    match found {
        Some((id, name)) => Err(CoreError::conflict(
            Entity::Game,
            id,
            format!("\"{name}\" already starts this file"),
        )),
        None => Ok(()),
    }
}

/// Sets `game_launch_config.target_key` on the executable configs that have none: the rows written
/// before migration 0002. The core calls it once when it opens; it finds nothing after the first
/// time.
pub(crate) async fn fill_target_keys(pool: &SqlitePool) -> CoreResult<()> {
    let rows: Vec<(crate::ids::LaunchConfigId, String)> = sqlx::query_as(
        "SELECT id, target FROM game_launch_config WHERE kind = ?1 AND target_key IS NULL",
    )
    .bind(LaunchKind::Executable)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    write_tx(pool, async |conn| {
        for (id, target) in &rows {
            sqlx::query("UPDATE game_launch_config SET target_key = ?2 WHERE id = ?1")
                .bind(id)
                .bind(validate::target_key(target))
                .execute(&mut *conn)
                .await?;
        }
        Ok(())
    })
    .await?;
    tracing::info!(
        configs = rows.len(),
        "filled in the target keys of launch configs"
    );
    Ok(())
}
