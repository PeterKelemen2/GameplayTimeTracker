//! Launch configs: the ways to start a game (docs/architecture/desktop.md § Launcher).
//!
//! This service stores them and checks them when they are saved. The launcher
//! ([`crate::launcher`]) checks them again when it starts something:
//!
//! - An `executable` target must be an absolute path, but it does not have to exist. A game on a
//!   drive that is not mounted, or a file that moved, is a normal state: the launcher offers
//!   "Locate…" when the file is missing. The path is checked as text only, and nothing here
//!   touches the file system ([ADR 0014]): on Windows it must end in `.exe` and must not be a UNC
//!   or device path. The working directory follows the same path rules, without the extension.
//! - A `uri` target must have a scheme and must not use `javascript:`, `data:`, `vbscript:` or
//!   `file:`. The allowlist of game launchers (`steam`, `heroic`, …) and the confirmation for any
//!   other scheme belong to the launcher. They happen at launch time, because the OS hands the URI to
//!   whichever program registered the scheme.
//! - Arguments are stored as typed. The launcher splits them with the platform's rules, and nothing
//!   runs through a shell.
//!
//! A game that has launch configs has exactly one default. The first config is the default. Deleting
//! the default makes the oldest remaining config the default. [`LaunchConfigs::set_default`] moves it.
//!
//! A game has at most [`MAX_LAUNCH_CONFIGS_PER_GAME`] launch configs. A real game has a handful (a
//! launcher, the game itself, a benchmark), and the cap keeps a script in the webview from filling
//! the database.
//!
//! Each executable config stores its `target_key` ([`validate::target_key`]) next to the target,
//! for the duplicate check of [`Games::create_from_path`](super::Games::create_from_path).
//!
//! **Confirmation** ([ADR 0018]). Each config stores `confirmed_hash`: the
//! [`confirmation_hash`](crate::launcher::confirmation_hash) of the fields the user last approved
//! in the launcher's native dialog. A config that [`Games::create_from_path`](super::Games::create_from_path)
//! makes from a native pick starts confirmed; one created over IPC starts unconfirmed, and
//! [`LaunchConfigs::update`] clears it. No IPC command reads or sets it: the launcher reads it with
//! [`load_for_launch`] and stores it with [`store_confirmation`].
//!
//! [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
//! [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md

use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};

use super::{emit_changed, read_tx, require_game, validate, write_tx};
use crate::db;
use crate::error::{CoreError, CoreResult, Entity, LaunchFailure};
use crate::events::EventBus;
use crate::ids::{GameId, LaunchConfigId};
use crate::launcher::confirmation_hash;
use crate::model::LaunchKind;

/// The most launch configs one game may have.
pub const MAX_LAUNCH_CONFIGS_PER_GAME: i64 = 16;

/// The `target_key` column for a config: the normalised target of an executable, `None` for a URI.
fn target_key(kind: LaunchKind, target: &str) -> Option<String> {
    match kind {
        LaunchKind::Executable => Some(validate::target_key(target)),
        LaunchKind::Uri => None,
    }
}

/// The columns of [`LaunchConfig`], in its field order. A macro, so that `concat!` can build each
/// query as a `&'static str`.
macro_rules! config_columns {
    () => {
        "id, game_id, name, kind, target, launch_arguments, working_directory, is_default"
    };
}

// After `config_columns!`, which the child module uses: a macro is in scope only below its definition.
mod locate;

pub(super) use self::locate::starts_only_the_program;
pub use self::locate::{MatcherSuggestion, Relocated};

/// A row of `game_launch_config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type, sqlx::FromRow)]
pub struct LaunchConfig {
    pub id: LaunchConfigId,
    pub game_id: GameId,
    pub name: String,
    pub kind: LaunchKind,
    /// An absolute path for `executable`, a URI for `uri`.
    pub target: String,
    /// As the user typed them.
    pub launch_arguments: Option<String>,
    /// An absolute path. `None` means the launcher decides (the executable's folder).
    pub working_directory: Option<String>,
    /// Each game that has launch configs has exactly one default.
    pub is_default: bool,
}

/// A launch config to add. It becomes the default if the game has none yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct NewLaunchConfig {
    /// 1 to 100 characters after trimming.
    pub name: String,
    pub kind: LaunchKind,
    /// An absolute path for `executable`, a URI for `uri`.
    pub target: String,
    /// Stored as typed. An empty value means none.
    #[serde(default)]
    pub launch_arguments: Option<String>,
    /// An absolute path. An empty value means none.
    #[serde(default)]
    pub working_directory: Option<String>,
}

/// What the UI may change on a launch config. `None` leaves a field as it is. For the two text
/// fields that may be empty, an empty string clears the field.
///
/// Only the fields that the patch sets are checked again, and the target is checked again when the
/// kind changes. An old config that no longer passes (a legacy import, say) can still be renamed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct LaunchConfigPatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: Option<LaunchKind>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub launch_arguments: Option<String>,
    #[serde(default)]
    pub working_directory: Option<String>,
}

impl LaunchConfigPatch {
    const fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.kind.is_none()
            && self.target.is_none()
            && self.launch_arguments.is_none()
            && self.working_directory.is_none()
    }
}

/// The launch configs of a game, default first, then oldest first. The caller checks the game.
pub(super) async fn list_in(
    conn: &mut SqliteConnection,
    game_id: GameId,
) -> CoreResult<Vec<LaunchConfig>> {
    let configs = sqlx::query_as(concat!(
        "SELECT ",
        config_columns!(),
        " FROM game_launch_config
         WHERE game_id = ?1
         ORDER BY is_default DESC, created_at, id"
    ))
    .bind(game_id)
    .fetch_all(conn)
    .await?;
    Ok(configs)
}

/// Whether a new config starts confirmed ([ADR 0018]).
///
/// [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Confirmed {
    /// The user chose the file in a native picker that Rust opened, and the config starts that
    /// file and nothing else they did not see ([`starts_only_the_program`]).
    ByNativePick,
    /// The fields came over IPC, from a page that may be hostile.
    No,
}

/// Inserts a launch config that is already checked. The caller checks the game and decides
/// `is_default` (the partial unique index refuses a second default) and `confirmed`.
pub(super) async fn insert(
    conn: &mut SqliteConnection,
    game_id: GameId,
    new: &NewLaunchConfig,
    is_default: bool,
    confirmed: Confirmed,
) -> CoreResult<LaunchConfig> {
    let now = db::now();
    let confirmed_hash = (confirmed == Confirmed::ByNativePick).then(|| {
        confirmation_hash(
            new.kind,
            &new.target,
            new.launch_arguments.as_deref(),
            new.working_directory.as_deref(),
        )
        .to_vec()
    });
    let config = sqlx::query_as(concat!(
        "INSERT INTO game_launch_config (id, game_id, name, kind, target, launch_arguments,
                                         working_directory, is_default, created_at, updated_at,
                                         target_key, confirmed_hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10, ?11)
         RETURNING ",
        config_columns!()
    ))
    .bind(LaunchConfigId::generate())
    .bind(game_id)
    .bind(&new.name)
    .bind(new.kind)
    .bind(&new.target)
    .bind(&new.launch_arguments)
    .bind(&new.working_directory)
    .bind(is_default)
    .bind(now)
    .bind(target_key(new.kind, &new.target))
    .bind(confirmed_hash)
    .fetch_one(conn)
    .await?;
    Ok(config)
}

/// One launch config of a game that is not deleted.
async fn get_in(conn: &mut SqliteConnection, id: LaunchConfigId) -> CoreResult<LaunchConfig> {
    sqlx::query_as(concat!(
        "SELECT ",
        config_columns!(),
        " FROM game_launch_config
         WHERE id = ?1 AND game_id IN (SELECT id FROM game WHERE is_deleted = 0)"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| CoreError::not_found(Entity::LaunchConfig, id))
}

/// The launch configs service, from [`Games::launch_configs`](super::Games::launch_configs). Cheap to
/// clone.
#[derive(Debug, Clone)]
pub struct LaunchConfigs {
    pool: SqlitePool,
    events: EventBus,
}

impl LaunchConfigs {
    pub(super) const fn new(pool: SqlitePool, events: EventBus) -> Self {
        Self { pool, events }
    }

    /// The launch configs of a game: the default first, then the others, oldest first
    /// (`launch_configs_list`).
    ///
    /// # Errors
    ///
    /// `game.not_found` if the game does not exist or is deleted.
    pub async fn list(&self, game_id: GameId) -> CoreResult<Vec<LaunchConfig>> {
        // One transaction, so that the game check and the list are from one moment.
        read_tx(&self.pool, async |conn| {
            require_game(conn, game_id).await?;
            list_in(conn, game_id).await
        })
        .await
    }

    /// Adds a launch config to a game (`launch_configs_create`). It becomes the default if the game
    /// has no launch config yet.
    ///
    /// # Errors
    ///
    /// - `game.not_found` if the game does not exist or is deleted
    /// - `validation.invalid` if the name, the target or the working directory breaks a rule (see
    ///   the module docs); the error names the field. Also, without a field, if the game already
    ///   has [`MAX_LAUNCH_CONFIGS_PER_GAME`] configs.
    pub async fn create(&self, game_id: GameId, new: NewLaunchConfig) -> CoreResult<LaunchConfig> {
        let new = NewLaunchConfig {
            name: validate::name("name", &new.name, validate::MAX_CONFIG_NAME_CHARS)?,
            kind: new.kind,
            target: validate::launch_target(new.kind, &new.target)?,
            launch_arguments: validate::arguments(new.launch_arguments.as_deref())?,
            working_directory: validate::optional_path(
                "working_directory",
                new.working_directory.as_deref(),
            )?,
        };
        let config = write_tx(&self.pool, async |conn| {
            require_game(conn, game_id).await?;
            let existing: i64 =
                sqlx::query_scalar("SELECT count(*) FROM game_launch_config WHERE game_id = ?1")
                    .bind(game_id)
                    .fetch_one(&mut *conn)
                    .await?;
            if existing >= MAX_LAUNCH_CONFIGS_PER_GAME {
                return Err(CoreError::invalid(format!(
                    "A game can have at most {MAX_LAUNCH_CONFIGS_PER_GAME} launch configs"
                )));
            }
            // Fields from the page: the launcher asks before it first starts them (ADR 0018).
            insert(conn, game_id, &new, existing == 0, Confirmed::No).await
        })
        .await?;
        tracing::debug!(%game_id, config_id = %config.id, "launch config created");
        emit_changed(&self.events, game_id);
        Ok(config)
    }

    /// Changes a launch config (`launch_configs_update`) and returns it. A patch with no field
    /// changes nothing and emits no event. It never changes which config is the default: see
    /// [`set_default`](Self::set_default).
    ///
    /// Any change clears the config's confirmation ([ADR 0018]): the launcher asks again before it
    /// starts it.
    ///
    /// [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md
    ///
    /// # Errors
    ///
    /// - `launch_config.not_found` if there is no such config, or its game is deleted
    /// - `validation.invalid` if a changed field breaks a rule; the error names the field
    pub async fn update(
        &self,
        id: LaunchConfigId,
        patch: LaunchConfigPatch,
    ) -> CoreResult<LaunchConfig> {
        let (config, changed) = write_tx(&self.pool, async |conn| {
            let current = get_in(conn, id).await?;
            if patch.is_empty() {
                return Ok((current, false));
            }
            let name = match &patch.name {
                Some(name) => validate::name("name", name, validate::MAX_CONFIG_NAME_CHARS)?,
                None => current.name,
            };
            let kind = patch.kind.unwrap_or(current.kind);
            // The target is checked when it changes and when the kind does: a `steam://` URI is no
            // executable path.
            let target = match &patch.target {
                Some(target) => validate::launch_target(kind, target)?,
                None if kind != current.kind => validate::launch_target(kind, &current.target)?,
                None => current.target,
            };
            let launch_arguments = match &patch.launch_arguments {
                Some(arguments) => validate::arguments(Some(arguments))?,
                None => current.launch_arguments,
            };
            let working_directory = match &patch.working_directory {
                Some(directory) => validate::optional_path("working_directory", Some(directory))?,
                None => current.working_directory,
            };
            let updated: LaunchConfig = sqlx::query_as(concat!(
                "UPDATE game_launch_config
                 SET name = ?2, kind = ?3, target = ?4, launch_arguments = ?5,
                     working_directory = ?6, updated_at = ?7, target_key = ?8,
                     confirmed_hash = NULL
                 WHERE id = ?1
                 RETURNING ",
                config_columns!()
            ))
            .bind(id)
            .bind(name)
            .bind(kind)
            .bind(&target)
            .bind(launch_arguments)
            .bind(working_directory)
            .bind(db::now())
            .bind(target_key(kind, &target))
            .fetch_one(&mut *conn)
            .await?;
            Ok((updated, true))
        })
        .await?;
        if changed {
            tracing::debug!(game_id = %config.game_id, config_id = %id, "launch config updated");
            emit_changed(&self.events, config.game_id);
        }
        Ok(config)
    }

    /// Deletes a launch config (`launch_configs_delete`). If it was the default, the oldest
    /// remaining config of the game becomes the default. A game may end up with no config.
    ///
    /// # Errors
    ///
    /// `launch_config.not_found` if there is no such config, or its game is deleted.
    pub async fn delete(&self, id: LaunchConfigId) -> CoreResult<()> {
        let game_id = write_tx(&self.pool, async |conn| {
            let config = get_in(conn, id).await?;
            sqlx::query("DELETE FROM game_launch_config WHERE id = ?1")
                .bind(id)
                .execute(&mut *conn)
                .await?;
            if config.is_default {
                sqlx::query(
                    "UPDATE game_launch_config SET is_default = 1, updated_at = ?2
                     WHERE id = (SELECT id FROM game_launch_config WHERE game_id = ?1
                                 ORDER BY created_at, id LIMIT 1)",
                )
                .bind(config.game_id)
                .bind(db::now())
                .execute(&mut *conn)
                .await?;
            }
            Ok(config.game_id)
        })
        .await?;
        tracing::debug!(%game_id, config_id = %id, "launch config deleted");
        emit_changed(&self.events, game_id);
        Ok(())
    }

    /// Makes a launch config the default of its game (`launch_configs_set_default`) and returns it.
    /// If it already is the default, nothing changes and no event is sent.
    ///
    /// # Errors
    ///
    /// `launch_config.not_found` if there is no such config, or its game is deleted.
    pub async fn set_default(&self, id: LaunchConfigId) -> CoreResult<LaunchConfig> {
        let (config, changed) = write_tx(&self.pool, async |conn| {
            let config = get_in(conn, id).await?;
            if config.is_default {
                return Ok((config, false));
            }
            let now = db::now();
            // The old default goes first: the unique index allows one default at a time.
            sqlx::query(
                "UPDATE game_launch_config SET is_default = 0, updated_at = ?2
                 WHERE game_id = ?1 AND is_default = 1",
            )
            .bind(config.game_id)
            .bind(now)
            .execute(&mut *conn)
            .await?;
            let config: LaunchConfig = sqlx::query_as(concat!(
                "UPDATE game_launch_config SET is_default = 1, updated_at = ?2
                 WHERE id = ?1
                 RETURNING ",
                config_columns!()
            ))
            .bind(id)
            .bind(now)
            .fetch_one(&mut *conn)
            .await?;
            Ok((config, true))
        })
        .await?;
        if changed {
            tracing::debug!(game_id = %config.game_id, config_id = %id, "default config changed");
            emit_changed(&self.events, config.game_id);
        }
        Ok(config)
    }
}

/// A launch config as the launcher reads it: the stored fields, the game's name for the
/// confirmation dialog, and the stored confirmation. Never sent over IPC.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub(crate) struct StoredLaunchConfig {
    pub(crate) id: LaunchConfigId,
    pub(crate) game_id: GameId,
    pub(crate) game_name: String,
    pub(crate) name: String,
    pub(crate) kind: LaunchKind,
    pub(crate) target: String,
    pub(crate) launch_arguments: Option<String>,
    pub(crate) working_directory: Option<String>,
    pub(crate) confirmed_hash: Option<Vec<u8>>,
}

impl StoredLaunchConfig {
    /// The [`confirmation_hash`] of the current fields.
    pub(crate) fn current_hash(&self) -> [u8; 32] {
        confirmation_hash(
            self.kind,
            &self.target,
            self.launch_arguments.as_deref(),
            self.working_directory.as_deref(),
        )
    }

    /// Whether the user confirmed exactly the current fields. A hash stored for other fields never
    /// matches.
    pub(crate) fn is_confirmed(&self) -> bool {
        self.confirmed_hash.as_deref() == Some(self.current_hash().as_slice())
    }

    /// Checks the stored fields again with the rules of a saved config ([ADR 0014]): a stored
    /// config may have been written by a hostile page, by an older version, or by hand. Text checks
    /// only; the launcher checks the file system itself. Returns the fields to use, as a saved
    /// config would store them: a URI trimmed, blank arguments and working directory as `None`.
    ///
    /// # Errors
    ///
    /// `validation.invalid` with the field, as when the config is saved.
    ///
    /// [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
    pub(crate) fn recheck(&self) -> CoreResult<CheckedFields> {
        Ok(CheckedFields {
            target: validate::launch_target(self.kind, &self.target)?,
            arguments: validate::arguments(self.launch_arguments.as_deref())?,
            working_directory: validate::optional_path(
                "working_directory",
                self.working_directory.as_deref(),
            )?,
        })
    }
}

/// The fields of a [`StoredLaunchConfig`] after [`StoredLaunchConfig::recheck`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckedFields {
    pub(crate) target: String,
    pub(crate) arguments: Option<String>,
    pub(crate) working_directory: Option<String>,
}

/// The config that `launcher_launch` starts: `config_id` if given, else the game's default.
///
/// # Errors
///
/// - `game.not_found` if the game does not exist or is deleted
/// - `launch_config.not_found` if `config_id` names no config of this game
/// - `launcher.no_launch_config` (details: `game_id`) if `config_id` is `None` and the game has no
///   config
pub(crate) async fn load_for_launch(
    pool: &SqlitePool,
    game_id: GameId,
    config_id: Option<LaunchConfigId>,
) -> CoreResult<StoredLaunchConfig> {
    read_tx(pool, async |conn| {
        require_game(conn, game_id).await?;
        let config: Option<StoredLaunchConfig> = sqlx::query_as(
            "SELECT c.id, c.game_id, g.name AS game_name, c.name, c.kind, c.target,
                    c.launch_arguments, c.working_directory, c.confirmed_hash
             FROM game_launch_config AS c
             JOIN game AS g ON g.id = c.game_id
             WHERE c.game_id = ?1 AND (c.id = ?2 OR (?2 IS NULL AND c.is_default = 1))",
        )
        .bind(game_id)
        .bind(config_id)
        .fetch_optional(&mut *conn)
        .await?;
        config.ok_or_else(|| match config_id {
            Some(id) => CoreError::not_found(Entity::LaunchConfig, id),
            None => CoreError::Launch {
                failure: LaunchFailure::NoLaunchConfig,
                details: serde_json::json!({ "game_id": game_id.to_string() }),
                message: "This game has no launch config yet: add one on the game page".to_owned(),
            },
        })
    })
    .await
}

/// Stores the confirmation of `config` after the user approved it in the native dialog. The row
/// changes only if its fields are still the ones the user saw: if the page changed the config
/// while the dialog was open, nothing is stored and `false` is returned. Not a change the UI sees,
/// so no event and no new `updated_at`.
pub(crate) async fn store_confirmation(
    pool: &SqlitePool,
    config: &StoredLaunchConfig,
) -> CoreResult<bool> {
    let hash = config.current_hash();
    let updated = write_tx(pool, async |conn| {
        Ok(sqlx::query(
            "UPDATE game_launch_config SET confirmed_hash = ?6
             WHERE id = ?1 AND kind = ?2 AND target = ?3
               AND launch_arguments IS ?4 AND working_directory IS ?5",
        )
        .bind(config.id)
        .bind(config.kind)
        .bind(&config.target)
        .bind(&config.launch_arguments)
        .bind(&config.working_directory)
        .bind(hash.as_slice())
        .execute(&mut *conn)
        .await?
        .rows_affected())
    })
    .await?;
    Ok(updated == 1)
}
