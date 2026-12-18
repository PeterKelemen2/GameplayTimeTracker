//! The JSON export and import (`transfer_*`, desktop.md § Export, import and database backup,
//! [ADR 0024], [ADR 0031]).
//!
//! **Export** ([`Transfer::export`]) reads the database in one read transaction and writes a
//! version 2 file ([`format`]): games (soft-deleted ones too), launch configs, matchers, ended
//! sessions, save backup configs, custom themes and the registry settings. Never exported:
//! `confirmed_hash`, `target_key`, image paths, `icon_source`, `added_by_id`, `local_user_id`,
//! built-in themes, the active theme, `startup.launch_on_login`, internal state (the backups
//! root too), snapshots, blobs and secrets. Running sessions are left out and counted.
//!
//! **Import** ([`Transfer::import_file`]), for a file from a native picker:
//!
//! 1. [`check`]: read at most 32 MiB from a regular file; refuse a newer version, unknown fields
//!    and any value that the IPC command creating it would refuse. A backup config whose save
//!    path fails the save path check is dropped and listed.
//! 2. [`plan`](mod@plan) in a read transaction: what merge or replace does, in counts, and the
//!    programs, addresses and save paths that it adds or changes ([`review`]).
//! 3. The native import review ([`ImportConfirmer`], text from [`confirm_request`]).
//! 4. A pre-import database backup ([ADR 0026]). If it fails, nothing is written.
//! 5. In one `BEGIN IMMEDIATE` transaction: plan again on the current state, skipping anything
//!    to run or write to that the review did not show, and [`apply`](mod@apply).
//! 6. After the commit: the image folders of games a replace deleted are removed (best effort),
//!    `games-changed`, `settings-changed` and `theme-changed` are emitted as needed, and the
//!    asset pipeline picks images for the new games in the background, one at a time.
//!
//! One import runs at a time; a second one meanwhile is `declined`.
//!
//! [ADR 0024]: ../../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
//! [ADR 0026]: ../../../docs/decisions/0026-database-backup.md
//! [ADR 0031]: ../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md

mod apply;
mod check;
pub mod format;
mod plan;
pub mod review;
mod text;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

pub use self::check::{MAX_FILE_BYTES, MAX_GAMES, MAX_SESSIONS, MAX_THEMES, read_limited};
use self::format::{
    BackupConfigV2, FORMAT, FileV2, GameV1, Globs, Id, LaunchConfigV1, ProcessV1, SessionV1,
    ThemeV1,
};
pub use self::review::{ConfigDropReason, Review};
pub use self::text::{ImportConfirmRequest, confirm_request};
use crate::assets::Assets;
use crate::backups::save_path::KnownFolders;
use crate::db_backup::DbBackups;
use crate::error::{CoreError, CoreResult};
use crate::events::{BackupsChanged, EventBus, GamesChanged, SettingsChanged, ThemeChanged};
use crate::ids::{GameId, LaunchConfigId, LocalUserId, MatcherId, SessionId, ThemeProfileId};
use crate::launcher::Confirmation;
use crate::model::{LaunchKind, MatcherKind, SessionSource, Timestamp, Visibility};
use crate::sessions::Sessions;
use crate::settings::{REGISTRY, STARTUP_LAUNCH_ON_LOGIN, SettingScope};
use crate::themes::{ActiveTheme, ThemeIssueCode, Themes};

/// How many skipped entries the summary lists; the rest are only counted.
pub const MAX_LISTED: usize = 100;
/// How many theme repairs and skipped setting keys the summary lists.
pub const MAX_REPAIRS: usize = 20;

/// What an import does with the data that is already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ImportMode {
    /// Rows are matched by ID, and the file wins for the fields it carries.
    Merge,
    /// Every game, session, launch config, matcher, custom theme and exported setting is
    /// deleted first.
    Replace,
}

/// The kinds of entries an import counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ImportKind {
    Game,
    LaunchConfig,
    Matcher,
    Session,
    Theme,
    /// A save backup config ([ADR 0031]); its `id` in a skipped entry is the game's ID.
    ///
    /// [ADR 0031]: ../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md
    BackupConfig,
}

/// Why an entry of the file was not imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// Another game has the game's `legacy_key` (ADR 0010).
    LegacyKeyTaken,
    /// Another game has the game's SteamGridDB ID (ADR 0005).
    SgdbIdTaken,
    /// Its game was skipped.
    GameSkipped,
    /// The ID belongs to a launch config or matcher of another game.
    OtherGame,
    /// The game already has a matcher of this kind and value.
    DuplicateMatcher,
    /// A session with this ID is already here.
    AlreadyPresent,
    /// The session overlaps a session of the same game (ADR 0025).
    Overlap,
    /// The session starts before 2000-01-01.
    #[serde(rename = "starts_before_2000")]
    StartsBefore2000,
    /// The session ends before it starts.
    EndsBeforeStart,
    /// The session is longer than 7 days.
    #[serde(rename = "longer_than_7_days")]
    LongerThan7Days,
    /// The session ends after now.
    EndsInFuture,
    /// The theme has the ID of a built-in theme.
    BuiltinTheme,
    /// The program, address or save path was not in the import review: the data changed while
    /// the review was open ([ADR 0031]).
    ///
    /// [ADR 0031]: ../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md
    NotReviewed,
}

/// A save backup config of the file that was dropped, because its save path fails the checks.
/// The game imports without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DroppedConfig {
    pub game_id: GameId,
    pub reason: ConfigDropReason,
}

/// A game that a replace import kept, soft-deleted, for its save snapshots, and lost its
/// `legacy_key` or SteamGridDB ID to a game of the file ([ADR 0028]).
///
/// [ADR 0028]: ../../../docs/decisions/0028-save-snapshots-and-restore.md
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct KeptForBackups {
    pub game_id: GameId,
    pub legacy_key_cleared: bool,
    pub sgdb_id_cleared: bool,
}

/// One entry that was not imported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SkippedEntry {
    pub kind: ImportKind,
    pub id: Uuid,
    pub reason: SkipReason,
}

/// What an import did with the entries of one kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ImportCounts {
    pub new: u32,
    pub changed: u32,
    pub unchanged: u32,
    pub skipped: u32,
}

/// A value of an imported theme that the theme validator replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ThemeRepair {
    pub theme_id: ThemeProfileId,
    /// The dotted path of the value, made safe by the validator.
    pub path: String,
    pub code: ThemeIssueCode,
}

/// What a replace deleted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DeletedCounts {
    pub games: u32,
    pub launch_configs: u32,
    pub matchers: u32,
    pub sessions: u32,
    pub themes: u32,
    /// Games that have save snapshots and are not in the file: kept as soft-deleted games with
    /// their backup config and snapshots ([ADR 0028]). Not counted in `games`.
    ///
    /// [ADR 0028]: ../../../docs/decisions/0028-save-snapshots-and-restore.md
    pub games_kept_for_backups: u32,
}

/// The result of an import, and the counts the confirmation shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ImportSummary {
    pub mode: ImportMode,
    pub games: ImportCounts,
    pub launch_configs: ImportCounts,
    pub matchers: ImportCounts,
    /// Sessions are new or skipped: an ID that is already here is skipped.
    pub sessions: ImportCounts,
    pub themes: ImportCounts,
    /// Save backup configs, matched by game.
    pub backup_configs: ImportCounts,
    /// Backup configs dropped because their save path fails the checks, at most [`MAX_LISTED`].
    pub backup_configs_dropped: Vec<DroppedConfig>,
    pub backup_configs_dropped_total: u32,
    /// Replace only: the games kept for their snapshots that lost their `legacy_key` or
    /// SteamGridDB ID to a game of the file, at most [`MAX_LISTED`]. Their number is in
    /// `deleted.games_kept_for_backups`.
    pub kept_for_backups: Vec<KeptForBackups>,
    /// Launch configs that are new or changed, so the launcher asks before it first starts them.
    pub unconfirmed_launch_configs: u32,
    /// The registry settings whose value changes.
    pub settings_changed: Vec<String>,
    /// Setting keys of the file that were skipped (unknown, internal, or
    /// `startup.launch_on_login`), made safe and cut, at most [`MAX_REPAIRS`].
    pub settings_skipped: Vec<String>,
    pub settings_skipped_total: u32,
    /// At most [`MAX_LISTED`] entries.
    pub skipped: Vec<SkippedEntry>,
    pub skipped_total: u32,
    /// At most [`MAX_REPAIRS`] entries.
    pub theme_repairs: Vec<ThemeRepair>,
    pub theme_repairs_total: u32,
    /// Replace only: what was deleted.
    pub deleted: Option<DeletedCounts>,
}

impl ImportSummary {
    pub(crate) const fn empty(mode: ImportMode) -> Self {
        Self {
            mode,
            games: zero(),
            launch_configs: zero(),
            matchers: zero(),
            sessions: zero(),
            themes: zero(),
            backup_configs: zero(),
            backup_configs_dropped: Vec::new(),
            backup_configs_dropped_total: 0,
            kept_for_backups: Vec::new(),
            unconfirmed_launch_configs: 0,
            settings_changed: Vec::new(),
            settings_skipped: Vec::new(),
            settings_skipped_total: 0,
            skipped: Vec::new(),
            skipped_total: 0,
            theme_repairs: Vec::new(),
            theme_repairs_total: 0,
            deleted: None,
        }
    }
}

const fn zero() -> ImportCounts {
    ImportCounts {
        new: 0,
        changed: 0,
        unchanged: 0,
        skipped: 0,
    }
}

/// What `transfer_import_via_picker` returns when the user did not cancel the picker. In JSON:
/// `{ "outcome": "imported", "summary": { … } }` or `{ "outcome": "declined" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "outcome", content = "summary", rename_all = "snake_case")]
pub enum ImportOutcome {
    Imported(Box<ImportSummary>),
    /// The user declined the confirmation, or another import was running. Nothing was written.
    Declined,
}

/// Asks the user to approve an import. The shell implements it with a native dialog opened
/// from Rust ([ADR 0014]); the webview never sees or answers it.
///
/// [ADR 0014]: ../../../docs/decisions/0014-file-paths-from-native-pickers.md
pub trait ImportConfirmer: Sync {
    /// Shows the request and waits for the answer without blocking the async runtime. A dialog
    /// that closes without an answer is [`Confirmation::Declined`].
    fn confirm(&self, request: &ImportConfirmRequest) -> impl Future<Output = Confirmation> + Send;
}

/// An export, ready to be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    /// The file's text: compact UTF-8 JSON, without a byte-order mark.
    pub text: String,
    /// The file name the save dialog offers: `gtt-export-<UTC date>.json`.
    pub file_name: String,
    /// Running sessions, which the file leaves out.
    pub running_sessions_left_out: u32,
}

/// `gtt-export-<UTC date>.json` for a time in epoch milliseconds.
#[must_use]
pub fn export_file_name(now: Timestamp) -> String {
    let date = jiff::Timestamp::from_millisecond(now)
        .map(|t| jiff::tz::TimeZone::UTC.to_datetime(t).date().to_string())
        .unwrap_or_else(|_| "unknown-date".to_owned());
    format!("gtt-export-{date}.json")
}

/// The transfer service. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Transfer {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    pool: SqlitePool,
    local_user_id: LocalUserId,
    events: EventBus,
    sessions: Sessions,
    themes: Themes,
    assets: Assets,
    db_backups: DbBackups,
    /// GTT's data folder, for the save path check.
    data_folder: PathBuf,
    /// One import at a time.
    busy: tokio::sync::Mutex<()>,
}

/// What the commit changed, for the events and the work after it.
struct Effects {
    summary: ImportSummary,
    touched: BTreeSet<GameId>,
    deleted_games: Vec<GameId>,
    new_games: Vec<GameId>,
    /// Games whose backup config the import wrote.
    backup_configs: BTreeSet<GameId>,
}

/// Runs `body` in a transaction started with `begin`, and finishes the rollback before an error
/// returns (see `games::in_transaction` for why).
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

/// Runs blocking work on the blocking thread pool.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> CoreResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| CoreError::Internal {
            detail: e.to_string(),
        })?
}

fn same_theme(a: Option<&ActiveTheme>, b: Option<&ActiveTheme>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            a.mode == b.mode && a.resolved_id == b.resolved_id && a.document == b.document
        }
        _ => a.is_none() && b.is_none(),
    }
}

impl Transfer {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        pool: SqlitePool,
        local_user_id: LocalUserId,
        events: EventBus,
        sessions: Sessions,
        themes: Themes,
        assets: Assets,
        db_backups: DbBackups,
        data_folder: PathBuf,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                pool,
                local_user_id,
                events,
                sessions,
                themes,
                assets,
                db_backups,
                data_folder,
                busy: tokio::sync::Mutex::new(()),
            }),
        }
    }

    /// Builds the export file from the database as it is now (`transfer_export_via_picker`).
    ///
    /// # Errors
    ///
    /// `internal.database`.
    pub async fn export(&self) -> CoreResult<Export> {
        let user = self.inner.local_user_id;
        let now = crate::db::now();
        let file = in_transaction(&self.inner.pool, "BEGIN", async |conn| {
            export_in(conn, user, now).await
        })
        .await?;
        let running_sessions_left_out = file.1;
        let text = serde_json::to_string(&file.0).map_err(|e| CoreError::Internal {
            detail: e.to_string(),
        })?;
        tracing::info!(
            games = file.0.games.len(),
            sessions = file.0.sessions.len(),
            running_sessions_left_out,
            "export built"
        );
        if text.len() as u64 > MAX_FILE_BYTES {
            tracing::warn!("the export is larger than an import reads");
        }
        Ok(Export {
            text,
            file_name: export_file_name(now),
            running_sessions_left_out,
        })
    }

    /// Imports an export file that the user picked in a native picker
    /// (`transfer_import_via_picker`). See the module docs for the steps.
    ///
    /// # Errors
    ///
    /// - `transfer.invalid_file`, `transfer.too_large`, `transfer.unsupported_version` for a
    ///   file that cannot be imported
    /// - `transfer.session_running` for a replace while a game runs
    /// - `transfer.backup_failed` if the pre-import backup failed
    /// - `internal.*`
    ///
    /// In each case nothing was written.
    pub async fn import_file<C: ImportConfirmer>(
        &self,
        path: &Path,
        mode: ImportMode,
        confirmer: &C,
    ) -> CoreResult<ImportOutcome> {
        let Ok(_busy) = self.inner.busy.try_lock() else {
            tracing::debug!("an import is already running");
            return Ok(ImportOutcome::Declined);
        };
        tracing::debug!(path = %path.display(), ?mode, "importing an export file");
        let path = path.to_owned();
        let bytes = blocking(move || check::read_file(&path)).await?;
        let known = review::known_folders_from_os().await?;
        self.import_checked(bytes, mode, confirmer, known).await
    }

    /// [`import_file`](Self::import_file) with the file's bytes, for tests. The save path check
    /// uses the known folders of [`review::test_known_folders`] with the Unix rules, on every
    /// platform.
    #[cfg(test)]
    pub(crate) async fn import_bytes<C: ImportConfirmer>(
        &self,
        bytes: Vec<u8>,
        mode: ImportMode,
        confirmer: &C,
    ) -> CoreResult<ImportOutcome> {
        let Ok(_busy) = self.inner.busy.try_lock() else {
            return Ok(ImportOutcome::Declined);
        };
        let known = review::test_known_folders(crate::games::validate::Platform::Unix);
        self.import_checked(bytes, mode, confirmer, known).await
    }

    async fn import_checked<C: ImportConfirmer>(
        &self,
        bytes: Vec<u8>,
        mode: ImportMode,
        confirmer: &C,
        known: KnownFolders,
    ) -> CoreResult<ImportOutcome> {
        let context = {
            let mut conn = self.inner.pool.acquire().await?;
            review::save_path_context(&mut conn, &self.inner.data_folder, known).await?
        };
        let checked = Arc::new(blocking(move || check::check(&bytes, &context)).await?);
        let user = self.inner.local_user_id;
        let sessions = &self.inner.sessions;

        let (preview, reviewed) = in_transaction(&self.inner.pool, "BEGIN", async |conn| {
            let (now, unwritten) = sessions.now_and_unwritten();
            let plan = plan::plan(conn, user, &checked, mode, now, &unwritten, None).await?;
            Ok((plan.summary, plan.review))
        })
        .await?;
        if confirmer
            .confirm(&confirm_request(&preview, &reviewed))
            .await
            != Confirmation::Approved
        {
            tracing::info!("the import was declined");
            return Ok(ImportOutcome::Declined);
        }

        let active_before = self.inner.themes.active().await.ok();
        self.inner.db_backups.pre_import().await?;

        let effects = in_transaction(&self.inner.pool, "BEGIN IMMEDIATE", async |conn| {
            // Read under the write lock: no row can change between the plan and the writes.
            let (now, unwritten) = sessions.now_and_unwritten();
            let plan =
                plan::plan(conn, user, &checked, mode, now, &unwritten, Some(&reviewed)).await?;
            apply::apply(conn, user, &plan, crate::db::now()).await?;
            Ok(Effects {
                touched: plan.touched.clone(),
                backup_configs: plan
                    .backup_configs
                    .iter()
                    .map(|c| c.config.game_id)
                    .chain(plan.kept_games.iter().map(|k| k.game_id))
                    .collect(),
                deleted_games: plan.deleted_games.clone(),
                new_games: plan
                    .game_inserts
                    .iter()
                    .filter(|g| !g.is_deleted)
                    .map(|g| g.id)
                    .collect(),
                summary: plan.summary,
            })
        })
        .await?;
        tracing::info!(
            ?mode,
            games = effects.summary.games.new + effects.summary.games.changed,
            sessions = effects.summary.sessions.new,
            skipped = effects.summary.skipped_total,
            "import written"
        );
        self.after_commit(&effects, active_before.as_ref()).await;
        Ok(ImportOutcome::Imported(Box::new(effects.summary)))
    }

    /// The work after the commit: image folders, events, images of the new games.
    async fn after_commit(&self, effects: &Effects, active_before: Option<&ActiveTheme>) {
        if !effects.deleted_games.is_empty()
            && let Some(store) = self.inner.assets.store().cloned()
        {
            let games = effects.deleted_games.clone();
            let removed = blocking(move || {
                for game in games {
                    if let Err(error) = store.remove_game(game) {
                        tracing::warn!(kind = ?error.kind(), "cannot remove a deleted game's images");
                    }
                }
                Ok(())
            })
            .await;
            if let Err(error) = removed {
                tracing::warn!(code = %error.code(), "cannot remove the images of deleted games");
            }
        }

        let game_ids: Vec<GameId> = effects
            .touched
            .iter()
            .chain(&effects.deleted_games)
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        self.inner.events.outbox_written();
        if !game_ids.is_empty() {
            self.inner.events.emit(GamesChanged { game_ids });
        }
        for game_id in &effects.backup_configs {
            self.inner.events.emit(BackupsChanged { game_id: *game_id });
        }
        if !effects.summary.settings_changed.is_empty() {
            self.inner.events.emit(SettingsChanged {
                keys: effects.summary.settings_changed.clone(),
            });
        }
        match self.inner.themes.active().await {
            Ok(active) if !same_theme(active_before, Some(&active)) => {
                self.inner.events.emit(ThemeChanged {
                    mode: active.mode,
                    resolved_id: active.resolved_id,
                    color_scheme: active.color_scheme,
                });
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(code = %error.code(), "cannot read the active theme"),
        }

        if !effects.new_games.is_empty() {
            let assets = self.inner.assets.clone();
            let games = effects.new_games.clone();
            // One game at a time, as after **Add game** (ADR 0020).
            tokio::spawn(async move {
                for game_id in games {
                    match assets.populate_new_game(game_id, None).await {
                        Ok(outcome) => {
                            tracing::debug!(%game_id, ?outcome, "imported game populated");
                        }
                        Err(error) => {
                            tracing::info!(code = %error.code(), "no images for an imported game");
                        }
                    }
                }
            });
        }
    }
}

/// A row of `game` for the export.
#[derive(sqlx::FromRow)]
struct GameRow {
    id: GameId,
    name: String,
    sgdb_id: Option<i64>,
    imported_seconds: i64,
    legacy_key: Option<Uuid>,
    is_deleted: bool,
    created_at: Timestamp,
    updated_at: Option<Timestamp>,
}

/// A row of `game_launch_config` for the export.
#[derive(sqlx::FromRow)]
struct ConfigRow {
    id: LaunchConfigId,
    game_id: GameId,
    name: String,
    kind: LaunchKind,
    target: String,
    launch_arguments: Option<String>,
    working_directory: Option<String>,
    is_default: bool,
    created_at: Timestamp,
    updated_at: Option<Timestamp>,
}

/// A row of `game_session` for the export.
#[derive(sqlx::FromRow)]
struct SessionRow {
    id: SessionId,
    game_id: GameId,
    started_at: Timestamp,
    ended_at: Timestamp,
    source: SessionSource,
    visibility: Visibility,
    created_at: Timestamp,
    updated_at: Option<Timestamp>,
}

/// Reads everything the file holds, in one transaction. Returns the file and the number of
/// running sessions it leaves out.
async fn export_in(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    now: Timestamp,
) -> CoreResult<(FileV2, u32)> {
    let games: Vec<GameRow> = sqlx::query_as(
        "SELECT id, name, sgdb_id, imported_seconds, legacy_key, is_deleted, created_at,
                updated_at
         FROM game ORDER BY created_at, id",
    )
    .fetch_all(&mut *conn)
    .await?;
    let configs: Vec<ConfigRow> = sqlx::query_as(
        "SELECT id, game_id, name, kind, target, launch_arguments, working_directory, is_default,
                created_at, updated_at
         FROM game_launch_config ORDER BY game_id, created_at, id",
    )
    .fetch_all(&mut *conn)
    .await?;
    let processes: Vec<(MatcherId, GameId, MatcherKind, String)> = sqlx::query_as(
        "SELECT id, game_id, match_kind, value FROM game_processes ORDER BY game_id, id",
    )
    .fetch_all(&mut *conn)
    .await?;
    let sessions: Vec<SessionRow> = sqlx::query_as(
        "SELECT id, game_id, started_at, ended_at, source, visibility, created_at, updated_at
         FROM game_session
         WHERE local_user_id = ?1 AND ended_at IS NOT NULL
         ORDER BY started_at, id",
    )
    .bind(user)
    .fetch_all(&mut *conn)
    .await?;
    let running: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM game_session WHERE local_user_id = ?1 AND ended_at IS NULL",
    )
    .bind(user)
    .fetch_one(&mut *conn)
    .await?;
    let backup_game_ids: Vec<GameId> =
        sqlx::query_scalar("SELECT game_id FROM game_backup_config ORDER BY game_id")
            .fetch_all(&mut *conn)
            .await?;
    let mut backup_configs = Vec::with_capacity(backup_game_ids.len());
    for game_id in backup_game_ids {
        if let Some(c) = crate::backups::load_config(&mut *conn, game_id).await? {
            backup_configs.push(BackupConfigV2 {
                game_id: Id(c.game_id.as_uuid()),
                save_path: c.save_path,
                include_globs: c.include_globs.map(Globs),
                exclude_globs: c.exclude_globs.map(Globs),
                auto_enabled: c.auto_enabled,
                min_session_minutes: c.min_session_minutes,
                auto_keep_last: c.auto_keep_last,
                auto_keep_days: c.auto_keep_days,
                auto_keep_rule: c.auto_keep_rule,
                manual_keep_last: c.manual_keep_last,
                manual_keep_days: c.manual_keep_days,
                manual_keep_rule: c.manual_keep_rule,
                created_at: c.created_at,
                updated_at: c.updated_at,
            });
        }
    }
    let themes: Vec<(ThemeProfileId, String, String, Timestamp, Option<Timestamp>)> =
        sqlx::query_as(
            "SELECT id, name, settings, created_at, updated_at FROM theme_profile
             WHERE local_user_id = ?1 AND is_builtin = 0
             ORDER BY created_at, id",
        )
        .bind(user)
        .fetch_all(&mut *conn)
        .await?;
    let app: BTreeMap<String, String> =
        sqlx::query_as("SELECT key, value FROM application_settings")
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();
    let user_rows: BTreeMap<String, String> =
        sqlx::query_as("SELECT key, value FROM user_settings WHERE local_user_id = ?1")
            .bind(user)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();

    let settings: BTreeMap<String, Value> = REGISTRY
        .iter()
        .filter(|def| def.key != STARTUP_LAUNCH_ON_LOGIN.key())
        .map(|def| {
            let rows = match def.scope {
                SettingScope::Application => &app,
                SettingScope::User => &user_rows,
            };
            let value = crate::settings::effective(def, rows.get(def.key).map(String::as_str));
            (def.key.to_owned(), value)
        })
        .collect();
    let themes = themes
        .into_iter()
        .map(|(id, name, settings, created_at, updated_at)| {
            let document = crate::themes::stored_document(id, &settings).document;
            let document =
                serde_json::value::to_raw_value(&document).map_err(|e| CoreError::Internal {
                    detail: e.to_string(),
                })?;
            Ok(ThemeV1 {
                id: Id(id.as_uuid()),
                name,
                document,
                created_at,
                updated_at,
            })
        })
        .collect::<CoreResult<Vec<_>>>()?;
    let file = FileV2 {
        format: FORMAT,
        version: format::VERSION,
        exported_at: now,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        games: games
            .into_iter()
            .map(|g| GameV1 {
                id: Id(g.id.as_uuid()),
                name: g.name,
                sgdb_id: g.sgdb_id,
                imported_seconds: g.imported_seconds,
                legacy_key: g.legacy_key.map(Id),
                is_deleted: g.is_deleted,
                created_at: g.created_at,
                updated_at: g.updated_at,
            })
            .collect(),
        launch_configs: configs
            .into_iter()
            .map(|c| LaunchConfigV1 {
                id: Id(c.id.as_uuid()),
                game_id: Id(c.game_id.as_uuid()),
                name: c.name,
                kind: c.kind,
                target: c.target,
                launch_arguments: c.launch_arguments,
                working_directory: c.working_directory,
                is_default: c.is_default,
                created_at: c.created_at,
                updated_at: c.updated_at,
            })
            .collect(),
        processes: processes
            .into_iter()
            .map(|(id, game_id, match_kind, value)| ProcessV1 {
                id: Id(id.as_uuid()),
                game_id: Id(game_id.as_uuid()),
                match_kind,
                value,
            })
            .collect(),
        sessions: sessions
            .into_iter()
            .map(|s| SessionV1 {
                id: Id(s.id.as_uuid()),
                game_id: Id(s.game_id.as_uuid()),
                started_at: s.started_at,
                ended_at: s.ended_at,
                source: s.source,
                visibility: s.visibility,
                created_at: s.created_at,
                updated_at: s.updated_at,
            })
            .collect(),
        backup_configs,
        themes,
        settings,
    };
    Ok((file, u32::try_from(running).unwrap_or(u32::MAX)))
}
