//! Local save backups ([ADR 0006], [ADR 0028], [ADR 0029], [ADR 0030]; desktop.md § Local save
//! backups).
//!
//! This part holds the foundation that snapshots and restores build on:
//!
//! - **The config** of each game (`backups_config_*`): the save folder, the globs, the triggers
//!   and the retention policies, with every check. Each change emits `backups-changed`.
//! - **The save path** comes from a native folder picker only ([`Backups::set_save_path_picked`]).
//!   The page sends no path. The picked folder gets the typed-path checks of [ADR 0014], may not
//!   be a link, and must pass the save path check ([`save_path`]).
//! - **The backups root** ([`root`]): internal state, default `<data>/backups`.
//! - **The root lock** ([`lock`]): one operation at a time.
//!
//! On top of it, snapshots ([`snapshot`]): the walk of the save folder ([`walk`], through
//! handles opened by [`folder`]), the path rules ([`paths`]), the blob store ([`blobs`]), the
//! worker pool ([`workers`]), `backup-progress` events ([`progress`]), the native confirmations'
//! text ([`confirm`]) and the `auto` trigger ([`auto`]).
//!
//! Restores ([`restore`]) write a snapshot back through the same handles, and tell the launcher
//! which games they restore ([`RestoringGames`]).
//!
//! A config of a soft-deleted game cannot be read or changed here (`game.not_found`).
//!
//! [ADR 0006]: ../../../../docs/decisions/0006-content-addressed-backups.md
//! [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
//! [ADR 0029]: ../../../../docs/decisions/0029-retention-and-blob-garbage-collection.md
//! [ADR 0030]: ../../../../docs/decisions/0030-the-backups-root-and-moving-it.md

mod auto;
pub(crate) mod blobs;
mod config;
pub mod confirm;
pub(crate) mod folder;
mod gc;
pub(crate) mod known;
// Not every part of the lock is used outside tests.
#[allow(dead_code)]
pub(crate) mod lock;
pub mod paths;
pub(crate) mod progress;
mod restore;
mod retention;
pub mod root;
mod root_move;
pub mod save_path;
mod snapshot;
pub mod walk;
pub(crate) mod workers;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex as StdMutex};

use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};

pub use self::config::{
    BackupConfig, BackupConfigPatch, KeepRule, MAX_GLOB_BYTES, MAX_GLOBS, MAX_KEEP_DAYS,
    MAX_KEEP_LAST, MAX_MIN_SESSION_MINUTES,
};
pub use self::confirm::{
    BackupConfirmRequest, BackupConfirmer, MAX_SHOWN_DELETES, RestoreConfirmInfo,
    RetentionChangeInfo, SnapshotDeleteInfo, delete_confirm_request, restore_confirm_request,
    retention_confirm_request,
};
pub(crate) use self::gc::{EVERY as DAILY_EVERY, FIRST_RUN as DAILY_FIRST_RUN};
use self::lock::{Acquired, Admission, OperationGuard, OperationKey, OperationKind, OperationLock};
pub(crate) use self::restore::RestoreShared;
pub use self::restore::{
    MAX_PREVIEW_DELETES, RESTORE_TMP_SUFFIX, RestoreOutcome, RestorePreview, RestoreSummary,
    RestoringGames,
};
pub use self::root::{BackupsRoot, BackupsRootInfo, ROOT_DIR_KEY};
pub use self::root_move::{RootChangeOutcome, RootRejectReason};
use self::save_path::{KnownFolders, SavePathContext, SavePathError, SavePathReason};
pub use self::snapshot::{
    FILES_PAGE, MAX_NOTE_CHARS, Snapshot, SnapshotCreated, SnapshotDeleteOutcome, SnapshotFile,
    SnapshotTrigger,
};
pub use self::walk::{MAX_FILES, SnapshotSkipReason, SnapshotSkippedFile};
use crate::db;
use crate::error::{CoreError, CoreResult, Entity};
use crate::events::{BackupsChanged, EventBus};
use crate::games::validate::{self, Platform};
use crate::ids::GameId;
use crate::launcher::Confirmation;

/// What `backups_config_update` returns. In JSON: `{ "outcome": "updated", "config": { … } }`
/// or `{ "outcome": "declined" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "outcome", content = "config", rename_all = "snake_case")]
pub enum ConfigUpdateOutcome {
    Updated(BackupConfig),
    /// A stricter retention that the user did not approve (or the dialog could not open, or
    /// the policies changed while it was open). Nothing changed.
    Declined,
}

/// Why a save backup failed: the second part of a `backups.*` code ([ADR 0028] § IPC and
/// events). Some are used only by snapshots and restores.
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupFailure {
    /// The game has no backup config.
    NoConfig,
    /// The save folder does not exist, or is no folder.
    SavePathMissing,
    /// The save path check refused the folder; the details name the reason.
    SavePathRejected,
    /// A link, a junction or another reparse point where none may be, or a stored relative path
    /// that breaks the path rules.
    UnsafePath,
    /// The save folder has more files than a snapshot takes.
    TooManyFiles,
    /// No file of the save folder is in the scope of the globs.
    NothingToBackUp,
    /// A file changed twice while it was copied.
    FileChanged,
    /// A blob's content does not match its hash.
    BlobCorrupt,
    /// The game runs, so its saves cannot be restored.
    GameRunning,
    /// An operation of the same kind for the same game waits or runs.
    Busy,
    /// The backups root that the user chose is missing.
    RootUnavailable,
    /// Writing a file failed.
    WriteFailed,
    /// The snapshot does not exist.
    SnapshotNotFound,
    /// The folder picked as the new backups root failed a check; the details name the reason.
    RootRejected,
    /// Moving the blobs to a new root failed; the old root stays in use.
    MoveFailed,
}

impl BackupFailure {
    /// The last part of the error code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoConfig => "no_config",
            Self::SavePathMissing => "save_path_missing",
            Self::SavePathRejected => "save_path_rejected",
            Self::UnsafePath => "unsafe_path",
            Self::TooManyFiles => "too_many_files",
            Self::NothingToBackUp => "nothing_to_back_up",
            Self::FileChanged => "file_changed",
            Self::BlobCorrupt => "blob_corrupt",
            Self::GameRunning => "game_running",
            Self::Busy => "busy",
            Self::RootUnavailable => "root_unavailable",
            Self::WriteFailed => "write_failed",
            Self::SnapshotNotFound => "snapshot_not_found",
            Self::RootRejected => "root_rejected",
            Self::MoveFailed => "move_failed",
        }
    }

    /// The default text for the user. Fixed: never a path.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::NoConfig => "Choose the game's save folder first",
            Self::SavePathMissing => "The save folder does not exist",
            Self::SavePathRejected => "This folder cannot be a save folder",
            Self::UnsafePath => {
                "A link or an unsafe path was found where none is allowed, so nothing was done"
            }
            Self::TooManyFiles => "The save folder has more than 100 000 files",
            Self::NothingToBackUp => "The save folder has no file to back up",
            Self::FileChanged => "A file kept changing while it was copied. Try again later",
            Self::BlobCorrupt => "A backed-up file is damaged",
            Self::GameRunning => "The game is running. Close it, then try again",
            Self::Busy => "This is already in progress for this game",
            Self::RootUnavailable => {
                "The backups folder is not available. Connect its drive, then try again"
            }
            Self::WriteFailed => "A file could not be written",
            Self::SnapshotNotFound => "Snapshot not found",
            Self::RootRejected => "This folder cannot hold the save backups",
            Self::MoveFailed => "The save backups could not be moved. They stay in the old folder",
        }
    }
}

impl From<BackupFailure> for CoreError {
    fn from(failure: BackupFailure) -> Self {
        Self::Backup {
            failure,
            message: failure.message().to_owned(),
            details: None,
        }
    }
}

/// `backups.save_path_rejected` with its reason in the details.
fn rejected(reason: SavePathReason) -> CoreError {
    CoreError::Backup {
        failure: BackupFailure::SavePathRejected,
        message: reason.message().to_owned(),
        details: Some(serde_json::json!({ "reason": reason.as_str() })),
    }
}

/// The error of a save path that fails the save path check. An invalid path is
/// `validation.invalid` (field `save_path`).
pub(crate) fn save_path_error(error: SavePathError) -> CoreError {
    match error {
        SavePathError::Invalid => CoreError::invalid_field(
            "save_path",
            "The save path must be absolute, on a drive, without a .. segment",
        ),
        SavePathError::Rejected(reason) => rejected(reason),
    }
}

/// The columns of [`BackupConfig`], as [`ConfigRow`] reads them. A macro, so that `concat!` can
/// build the query as a `&'static str`.
macro_rules! config_columns {
    () => {
        "game_id, save_path, include_globs, exclude_globs, auto_enabled, min_session_minutes,
         auto_keep_last, auto_keep_days, auto_keep_rule, manual_keep_last, manual_keep_days,
         manual_keep_rule, created_at, updated_at"
    };
}

#[derive(sqlx::FromRow)]
struct ConfigRow {
    game_id: GameId,
    save_path: String,
    include_globs: Option<String>,
    exclude_globs: Option<String>,
    auto_enabled: bool,
    min_session_minutes: i64,
    auto_keep_last: Option<i64>,
    auto_keep_days: Option<i64>,
    auto_keep_rule: String,
    manual_keep_last: Option<i64>,
    manual_keep_days: Option<i64>,
    manual_keep_rule: String,
    created_at: i64,
    updated_at: Option<i64>,
}

impl From<ConfigRow> for BackupConfig {
    fn from(row: ConfigRow) -> Self {
        Self {
            game_id: row.game_id,
            save_path: row.save_path,
            include_globs: config::globs_from_db(row.include_globs.as_deref()),
            exclude_globs: config::globs_from_db(row.exclude_globs.as_deref()),
            auto_enabled: row.auto_enabled,
            min_session_minutes: row.min_session_minutes,
            auto_keep_last: row.auto_keep_last,
            auto_keep_days: row.auto_keep_days,
            // The CHECK constraint allows only these two.
            auto_keep_rule: KeepRule::parse(&row.auto_keep_rule).unwrap_or_default(),
            manual_keep_last: row.manual_keep_last,
            manual_keep_days: row.manual_keep_days,
            manual_keep_rule: KeepRule::parse(&row.manual_keep_rule).unwrap_or_default(),
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// The config of a game, or `None`. The caller checks the game.
pub(crate) async fn load_config(
    conn: &mut SqliteConnection,
    game_id: GameId,
) -> CoreResult<Option<BackupConfig>> {
    let row: Option<ConfigRow> = sqlx::query_as(concat!(
        "SELECT ",
        config_columns!(),
        " FROM game_backup_config WHERE game_id = ?1"
    ))
    .bind(game_id)
    .fetch_optional(conn)
    .await?;
    Ok(row.map(BackupConfig::from))
}

/// Writes a config: inserts it, or replaces every field of the existing row but `created_at`.
pub(crate) async fn store_config(
    conn: &mut SqliteConnection,
    config: &BackupConfig,
) -> CoreResult<()> {
    sqlx::query(
        "INSERT INTO game_backup_config (game_id, save_path, include_globs, exclude_globs,
             auto_enabled, min_session_minutes, auto_keep_last, auto_keep_days, auto_keep_rule,
             manual_keep_last, manual_keep_days, manual_keep_rule, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT (game_id) DO UPDATE SET
             save_path = excluded.save_path,
             include_globs = excluded.include_globs,
             exclude_globs = excluded.exclude_globs,
             auto_enabled = excluded.auto_enabled,
             min_session_minutes = excluded.min_session_minutes,
             auto_keep_last = excluded.auto_keep_last,
             auto_keep_days = excluded.auto_keep_days,
             auto_keep_rule = excluded.auto_keep_rule,
             manual_keep_last = excluded.manual_keep_last,
             manual_keep_days = excluded.manual_keep_days,
             manual_keep_rule = excluded.manual_keep_rule,
             updated_at = excluded.updated_at",
    )
    .bind(config.game_id)
    .bind(&config.save_path)
    .bind(config::globs_to_db(config.include_globs.as_ref())?)
    .bind(config::globs_to_db(config.exclude_globs.as_ref())?)
    .bind(config.auto_enabled)
    .bind(config.min_session_minutes)
    .bind(config.auto_keep_last)
    .bind(config.auto_keep_days)
    .bind(config.auto_keep_rule.as_str())
    .bind(config.manual_keep_last)
    .bind(config.manual_keep_days)
    .bind(config.manual_keep_rule.as_str())
    .bind(config.created_at)
    .bind(config.updated_at)
    .execute(conn)
    .await?;
    Ok(())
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

/// Runs blocking file-system work on a blocking thread.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> CoreResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| CoreError::Internal {
            detail: e.to_string(),
        })?
}

/// The root lock, held by [`Backups::wait_for_idle`]. No backups operation runs until it drops.
#[derive(Debug)]
#[must_use = "the lock is released when the guard drops"]
pub struct BackupsIdle {
    _guard: OperationGuard,
}

/// The save backups service (`backups_*`).
#[derive(Debug, Clone)]
pub struct Backups {
    pool: SqlitePool,
    events: EventBus,
    /// GTT's data folder: the folder of the database.
    data_folder: PathBuf,
    /// The root lock, for snapshots, restores, GC and root moves.
    lock: OperationLock,
    /// The most files of a snapshot: [`MAX_FILES`], smaller in tests.
    max_files: Arc<AtomicUsize>,
    /// Set at shutdown: a running snapshot stops before its next file.
    stop: Arc<AtomicBool>,
    /// The listener of the `auto` trigger ([`auto`]).
    auto: Arc<StdMutex<Option<tokio::task::JoinHandle<()>>>>,
    /// What restores share with the tracker and the launcher ([`restore`]).
    restore: RestoreShared,
    /// The daily retention and GC job, and test hooks ([`gc`]).
    maintenance: Arc<gc::Maintenance>,
}

impl Backups {
    pub(crate) fn new(
        pool: SqlitePool,
        events: EventBus,
        data_folder: PathBuf,
        restore: RestoreShared,
    ) -> Self {
        Self {
            pool,
            events,
            data_folder,
            lock: OperationLock::new(),
            max_files: Arc::new(AtomicUsize::new(MAX_FILES)),
            stop: Arc::new(AtomicBool::new(false)),
            auto: Arc::default(),
            restore,
            maintenance: Arc::default(),
        }
    }

    /// Sets the most files of a snapshot, for tests.
    #[cfg(test)]
    pub(crate) fn set_max_files(&self, max_files: usize) {
        self.max_files
            .store(max_files, std::sync::atomic::Ordering::Relaxed);
    }

    /// GTT's data folder.
    #[must_use]
    pub fn data_folder(&self) -> &Path {
        &self.data_folder
    }

    /// The root lock of the backups root.
    #[allow(dead_code)] // GC and root moves (later M4 tasks) take it here.
    pub(crate) const fn lock(&self) -> &OperationLock {
        &self.lock
    }

    /// Waits until no snapshot, restore, GC or root move runs or waits before this call, then
    /// holds the root lock until the returned guard drops ([ADR 0034]). The updater holds it
    /// while the app shuts down and installs, so a running restore or root move ends first and no
    /// new one starts.
    ///
    /// # Errors
    ///
    /// `backups.busy` when another caller already waits for, or holds, this lock.
    ///
    /// [ADR 0034]: ../../../../docs/decisions/0034-installers-updater-and-release-workflow.md
    pub async fn wait_for_idle(&self) -> CoreResult<BackupsIdle> {
        match self
            .lock
            .acquire(
                OperationKey::global(OperationKind::Update),
                Admission::Refuse,
            )
            .await?
        {
            Acquired::Run(guard) => Ok(BackupsIdle { _guard: guard }),
            // `Refuse` never joins.
            Acquired::Joined => Err(CoreError::from(BackupFailure::Busy)),
        }
    }

    /// `backups_config_get`: the game's config, or `None`.
    ///
    /// # Errors
    ///
    /// `game.not_found` for an unknown or soft-deleted game; `internal.database`.
    pub async fn config_get(&self, game_id: GameId) -> CoreResult<Option<BackupConfig>> {
        let mut conn = self.pool.acquire().await?;
        require_game(&mut conn, game_id).await?;
        load_config(&mut conn, game_id).await
    }

    /// `backups_config_update`: changes the fields the patch sets, after checking each of them.
    /// A change that makes a retention policy stricter ([`retention::is_stricter`]) needs the
    /// native confirmation first: it names the policies that change and how many of the game's
    /// snapshots the new policies delete. Any answer but **Change** changes nothing
    /// (`declined`). Other changes need no dialog. Emits `backups-changed`.
    ///
    /// # Errors
    ///
    /// - `game.not_found` for an unknown or soft-deleted game
    /// - `backups.no_config` when the game has no config yet (the first pick creates it)
    /// - `validation.invalid` with the field for a value out of range or a bad glob
    pub async fn config_update<C: BackupConfirmer>(
        &self,
        game_id: GameId,
        patch: BackupConfigPatch,
        confirmer: &C,
    ) -> CoreResult<ConfigUpdateOutcome> {
        let (name, before) = {
            let mut conn = self.pool.acquire().await?;
            require_game(&mut conn, game_id).await?;
            let config = load_config(&mut conn, game_id)
                .await?
                .ok_or_else(|| CoreError::from(BackupFailure::NoConfig))?;
            let name: String = sqlx::query_scalar("SELECT name FROM game WHERE id = ?1")
                .bind(game_id)
                .fetch_one(&mut *conn)
                .await?;
            (name, config)
        };
        // Checked first: a bad value fails before any dialog.
        let mut after = before.clone();
        after.apply(patch.clone(), Platform::NATIVE)?;
        let policies = |config: &BackupConfig| {
            (
                retention::Policy::auto_of(config),
                retention::Policy::manual_of(config),
            )
        };
        let (old_auto, old_manual) = policies(&before);
        let (new_auto, new_manual) = policies(&after);
        let stricter = retention::is_stricter(old_auto, new_auto)
            || retention::is_stricter(old_manual, new_manual);
        if stricter {
            let snapshots = {
                let mut conn = self.pool.acquire().await?;
                retention::snapshots_of(&mut conn, game_id).await?
            };
            let now = db::now();
            let kept_now: std::collections::HashSet<_> =
                retention::to_delete(&snapshots, old_auto, old_manual, now)
                    .into_iter()
                    .collect();
            let deleted_now = retention::to_delete(&snapshots, new_auto, new_manual, now)
                .into_iter()
                .filter(|id| !kept_now.contains(id))
                .count();
            let change = |old: retention::Policy, new: retention::Policy| {
                (old != new).then(|| (retention::describe(old), retention::describe(new)))
            };
            let request = confirm::retention_confirm_request(&confirm::RetentionChangeInfo {
                game_name: name,
                auto: change(old_auto, new_auto),
                manual: change(old_manual, new_manual),
                deleted_now,
            });
            if confirmer.confirm(&request).await != Confirmation::Approved {
                return Ok(ConfigUpdateOutcome::Declined);
            }
        }
        let written = crate::games::write_tx(&self.pool, async |conn: &mut SqliteConnection| {
            require_game(conn, game_id).await?;
            let mut config = load_config(conn, game_id)
                .await?
                .ok_or_else(|| CoreError::from(BackupFailure::NoConfig))?;
            // The policies changed while the dialog was open (another window, an import): the
            // answer was about other policies, so this change makes none.
            if stricter && policies(&config) != (old_auto, old_manual) {
                return Ok(None);
            }
            config.apply(patch, Platform::NATIVE)?;
            config.updated_at = Some(db::now());
            store_config(conn, &config).await?;
            Ok(Some(config))
        })
        .await?;
        let Some(config) = written else {
            tracing::info!(%game_id, "the retention changed during the dialog; nothing changed");
            return Ok(ConfigUpdateOutcome::Declined);
        };
        self.emit_changed(game_id);
        Ok(ConfigUpdateOutcome::Updated(config))
    }

    /// [`config_update`](Self::config_update) without any dialog, for tests.
    #[cfg(test)]
    pub(crate) async fn config_update_unconfirmed(
        &self,
        game_id: GameId,
        patch: BackupConfigPatch,
    ) -> CoreResult<BackupConfig> {
        let config = crate::games::write_tx(&self.pool, async |conn: &mut SqliteConnection| {
            require_game(conn, game_id).await?;
            let mut config = load_config(conn, game_id)
                .await?
                .ok_or_else(|| CoreError::from(BackupFailure::NoConfig))?;
            config.apply(patch, Platform::NATIVE)?;
            config.updated_at = Some(db::now());
            store_config(conn, &config).await?;
            Ok(config)
        })
        .await?;
        self.emit_changed(game_id);
        Ok(config)
    }

    /// `backups_config_clear`: deletes the game's config. Its snapshots stay. Emits
    /// `backups-changed` when there was a config; without one it does nothing.
    ///
    /// # Errors
    ///
    /// `game.not_found` for an unknown or soft-deleted game; `internal.database`.
    pub async fn config_clear(&self, game_id: GameId) -> CoreResult<()> {
        let deleted = crate::games::write_tx(&self.pool, async |conn: &mut SqliteConnection| {
            require_game(conn, game_id).await?;
            let result = sqlx::query("DELETE FROM game_backup_config WHERE game_id = ?1")
                .bind(game_id)
                .execute(&mut *conn)
                .await?;
            Ok(result.rows_affected() > 0)
        })
        .await?;
        if deleted {
            self.emit_changed(game_id);
        }
        Ok(())
    }

    /// `backups_config_set_save_path_via_picker`, after the pick: sets the save folder of the
    /// game to `picked`, the folder that the native picker returned. The first pick creates the
    /// config with the defaults. Emits `backups-changed`.
    ///
    /// # Errors
    ///
    /// - `validation.invalid` (field `save_path`) for a path that fails the typed-path checks of
    ///   [ADR 0014] or is not Unicode, and for a folder that is a symbolic link, a junction or
    ///   another reparse point
    /// - `backups.save_path_rejected` with a `reason` in the details
    /// - `game.not_found` for an unknown or soft-deleted game
    ///
    /// [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
    pub async fn set_save_path_picked(
        &self,
        game_id: GameId,
        picked: &Path,
    ) -> CoreResult<BackupConfig> {
        let known = blocking(|| Ok(known::from_os())).await?;
        self.set_save_path_picked_with(game_id, picked, known).await
    }

    /// [`set_save_path_picked`](Self::set_save_path_picked) with the known folders given, for
    /// tests.
    pub(crate) async fn set_save_path_picked_with(
        &self,
        game_id: GameId,
        picked: &Path,
        known: KnownFolders,
    ) -> CoreResult<BackupConfig> {
        let platform = known.platform;
        let text = picked
            .to_str()
            .ok_or_else(|| CoreError::invalid_field("save_path", "The path is not valid Unicode"))?
            .to_owned();
        validate::absolute_path_on("save_path", &text, validate::MAX_TEXT_CHARS, platform)?;
        let folder = picked.to_owned();
        let linked = blocking(move || {
            Ok(std::fs::symlink_metadata(&folder)
                .is_ok_and(|metadata| crate::legacy::files::is_link(&metadata)))
        })
        .await?;
        if linked {
            return Err(CoreError::invalid_field(
                "save_path",
                "The folder is a link: pick the folder it points to",
            ));
        }
        let root = {
            let mut conn = self.pool.acquire().await?;
            root::read(&mut conn, &self.data_folder).await?
        };
        let context = SavePathContext::new(
            known,
            self.data_folder.to_string_lossy().into_owned(),
            root.path.to_string_lossy().into_owned(),
        );
        // The text, and the folder's resolved form: a link in a parent cannot hide the home
        // folder or a known folder.
        let checked = text.clone();
        blocking(move || {
            Ok(save_path::check_save_path_on_disk(
                &checked,
                &context.with_resolved(),
            ))
        })
        .await?
        .map_err(save_path_error)?;

        let config = crate::games::write_tx(&self.pool, async |conn: &mut SqliteConnection| {
            require_game(conn, game_id).await?;
            let now = db::now();
            let config = match load_config(conn, game_id).await? {
                Some(mut config) => {
                    config.save_path = text;
                    config.updated_at = Some(now);
                    config
                }
                None => BackupConfig::new(game_id, text, now),
            };
            store_config(conn, &config).await?;
            Ok(config)
        })
        .await?;
        self.emit_changed(game_id);
        Ok(config)
    }

    /// The backups root in use, or `backups.root_unavailable` when a root the user chose is
    /// missing. Nothing is created: the default root and its `blobs/` folder are created when the
    /// first snapshot needs them ([ADR 0030]).
    ///
    /// # Errors
    ///
    /// `backups.root_unavailable`; `internal.database`.
    ///
    /// [ADR 0030]: ../../../../docs/decisions/0030-the-backups-root-and-moving-it.md
    pub async fn root(&self) -> CoreResult<BackupsRoot> {
        let root = {
            let mut conn = self.pool.acquire().await?;
            root::read(&mut conn, &self.data_folder).await?
        };
        blocking(move || root::require_available(root)).await
    }

    /// `backups_root_get`: the root, whether it is the default, and whether it is there.
    ///
    /// # Errors
    ///
    /// `internal.database`.
    pub async fn root_get(&self) -> CoreResult<BackupsRootInfo> {
        let root = {
            let mut conn = self.pool.acquire().await?;
            root::read(&mut conn, &self.data_folder).await?
        };
        blocking(move || {
            Ok(BackupsRootInfo {
                available: root::is_available(&root),
                path: root.path.to_string_lossy().into_owned(),
                is_default: root.is_default,
            })
        })
        .await
    }

    fn emit_changed(&self, game_id: GameId) {
        self.events.emit(BackupsChanged { game_id });
    }

    /// Takes the root lock for a purge of the game ([ADR 0050]): no snapshot, restore, GC or root
    /// move runs while the purge deletes the game's snapshot rows. After the purge, call
    /// [`after_purge`](Self::after_purge).
    ///
    /// # Errors
    ///
    /// `backups.busy` while a purge of the same game waits or runs.
    ///
    /// [ADR 0050]: ../../../../docs/decisions/0050-the-deleted-games-view-on-the-desktop.md
    pub(crate) async fn lock_for_purge(&self, game_id: GameId) -> CoreResult<PurgeLock> {
        match self
            .lock
            .acquire(
                OperationKey::game(game_id, OperationKind::Purge),
                Admission::Refuse,
            )
            .await?
        {
            Acquired::Run(guard) => Ok(PurgeLock { _guard: guard }),
            // `Refuse` never joins.
            Acquired::Joined => Err(CoreError::from(BackupFailure::Busy)),
        }
    }

    /// The tracker's unwritten session of the game, if it holds one.
    pub(crate) fn unwritten_session_of(&self, game_id: GameId) -> Option<crate::ids::SessionId> {
        self.restore
            .unwritten
            .lock()
            .iter()
            .find(|session| session.game_id == game_id)
            .map(|session| session.session_id)
    }

    /// After a purge committed: emits `backups-changed` for the game, and starts GC step 1 in the
    /// background ([ADR 0029]), which reclaims the blobs that no snapshot references any more.
    ///
    /// [ADR 0029]: ../../../../docs/decisions/0029-retention-and-blob-garbage-collection.md
    pub(crate) fn after_purge(&self, game_id: GameId) {
        self.emit_changed(game_id);
        let backups = self.clone();
        tokio::spawn(async move { backups.gc_db().await });
    }
}

/// The root lock, held by a purge ([`Backups::lock_for_purge`]).
#[derive(Debug)]
pub(crate) struct PurgeLock {
    _guard: OperationGuard,
}
