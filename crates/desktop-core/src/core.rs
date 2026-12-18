//! The [`Core`] handle: one service per module, over one database pool and one event bus
//! (docs/architecture/desktop.md § Process model).

use std::path::PathBuf;
use std::sync::Arc;

use sqlx::SqlitePool;
use tokio::sync::Mutex;

use crate::assets::{Assets, ImageStore};
use crate::backups::Backups;
use crate::cloud::Cloud;
use crate::db;
use crate::db_backup::DbBackups;
use crate::error::{CoreError, CoreResult};
use crate::events::EventBus;
use crate::games::Games;
use crate::ids::LocalUserId;
use crate::launcher::Launcher;
use crate::legacy::Legacy;
use crate::secrets::Secrets;
use crate::sessions::Sessions;
use crate::settings::Settings;
use crate::stats::Stats;
use crate::themes::Themes;
use crate::tracker::{Clocks, ProcessSource, SysinfoSource, SystemClocks};
use crate::tracking::Tracking;
use crate::transfer::Transfer;

/// How to open the core. Build it with [`CoreConfig::new`]; later milestones add fields (the images
/// and backups roots) with defaults.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CoreConfig {
    /// The database file, for example `~/.local/share/GameplayTimeTracker/gtt.db`
    /// (desktop.md § Data locations). It and its parent directories are created if missing.
    pub db_path: PathBuf,
    /// The fallback file for secrets on Linux systems without a Secret Service provider, next to
    /// the database (desktop.md § Settings). `None`: no fallback, so secrets need the OS
    /// credential store. Ignored on Windows, which never keeps a secret in a file.
    pub secrets_file: Option<PathBuf>,
    /// The folder of the game images (desktop.md § Assets). `None`: `images` next to the
    /// database. The shell sets it from its paths module; tests use a temporary folder.
    pub images_root: Option<PathBuf>,
    /// The folder of the database backups ([ADR 0026]). `None`: `backups/db` next to the
    /// database. Tests use a temporary folder.
    ///
    /// [ADR 0026]: ../../docs/decisions/0026-database-backup.md
    pub db_backups_root: Option<PathBuf>,
}

impl CoreConfig {
    #[must_use]
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        Self {
            db_path: db_path.into(),
            secrets_file: None,
            images_root: None,
            db_backups_root: None,
        }
    }

    /// Sets [`images_root`](Self::images_root).
    #[must_use]
    pub fn with_images_root(mut self, path: impl Into<PathBuf>) -> Self {
        self.images_root = Some(path.into());
        self
    }

    /// The images root: [`images_root`](Self::images_root), or `images` next to the database.
    #[must_use]
    pub fn effective_images_root(&self) -> PathBuf {
        self.images_root
            .clone()
            .unwrap_or_else(|| self.db_path.with_file_name("images"))
    }

    /// Sets [`db_backups_root`](Self::db_backups_root).
    #[must_use]
    pub fn with_db_backups_root(mut self, path: impl Into<PathBuf>) -> Self {
        self.db_backups_root = Some(path.into());
        self
    }

    /// The database backups folder: [`db_backups_root`](Self::db_backups_root), or `backups/db`
    /// next to the database.
    #[must_use]
    pub fn effective_db_backups_root(&self) -> PathBuf {
        self.db_backups_root
            .clone()
            .unwrap_or_else(|| default_db_backups_root(&self.db_path))
    }

    /// Sets [`secrets_file`](Self::secrets_file).
    #[must_use]
    pub fn with_secrets_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.secrets_file = Some(path.into());
        self
    }
}

/// GTT's data folder: the folder of the database `db_path` ([ADR 0030]).
///
/// [ADR 0030]: ../../docs/decisions/0030-the-backups-root-and-moving-it.md
fn data_folder(db_path: &std::path::Path) -> PathBuf {
    db_path
        .parent()
        .map_or_else(PathBuf::new, std::path::Path::to_path_buf)
}

/// `backups/db` next to the database `db_path`.
fn default_db_backups_root(db_path: &std::path::Path) -> PathBuf {
    db_path.with_file_name("backups").join("db")
}

/// How [`Core::shutdown_with`] stops the core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownMode {
    /// Stop the tracker, run the database backup on exit if it is due, close the pool.
    Full,
    /// As [`Full`](Self::Full), without the backup: for the short exit after Windows'
    /// `WM_ENDSESSION`, which the OS cuts short ([ADR 0026]).
    ///
    /// [ADR 0026]: ../../docs/decisions/0026-database-backup.md
    SkipBackup,
}

/// The handle to the desktop core. Cheap to clone: every clone shares the same services. The Tauri
/// shell keeps one in managed state.
#[derive(Debug, Clone)]
pub struct Core {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    pool: SqlitePool,
    local_user_id: LocalUserId,
    events: EventBus,
    settings: Settings,
    sessions: Sessions,
    games: Games,
    secrets: Secrets,
    launcher: Launcher,
    themes: Themes,
    assets: Assets,
    db_backups: DbBackups,
    stats: Stats,
    transfer: Transfer,
    legacy: Legacy,
    backups: Backups,
    cloud: Cloud,
    /// The tracker, from [`Core::start_tracking`] until [`Core::shutdown`].
    lifecycle: Mutex<Lifecycle>,
    /// The folder of a test database ([`Core::open_temporary`]), removed with the last handle.
    /// Last, so that it drops after the pool.
    _temporary: Option<db::TemporaryDatabase>,
}

#[derive(Debug, Default)]
struct Lifecycle {
    tracking: Option<Tracking>,
    shut_down: bool,
}

impl Core {
    /// Opens the database file, runs the migrations, makes sure the local user exists, recovers
    /// the sessions that a crash left running, and starts the cloud sync worker ([ADR 0047]).
    ///
    /// [ADR 0047]: ../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
    pub async fn open(config: CoreConfig) -> CoreResult<Self> {
        let pool = db::open(&config.db_path).await?;
        let images = ImageStore::new(config.effective_images_root());
        let backups = config.effective_db_backups_root();
        let data_folder = data_folder(&config.db_path);
        let core = Self::start(
            pool,
            Secrets::new(config.secrets_file),
            Some(images),
            backups,
            data_folder,
            None,
        )
        .await?;
        core.inner.cloud.start_sync();
        Ok(core)
    }

    /// [`open`](Self::open) on a new, empty database in a temporary folder
    /// ([`db::open_temporary`]), with secrets in an in-memory credential store. For tests: they
    /// never touch the OS credential store. The folder is removed when the last handle drops.
    /// It has no images root: asset writes fail with `internal.unexpected`. The sync worker does
    /// not start; a test that wants it calls `cloud().start_sync()`.
    pub async fn open_temporary() -> CoreResult<Self> {
        let (pool, folder) = db::open_temporary().await?;
        let backups = default_db_backups_root(&folder.db_path());
        let data_folder = data_folder(&folder.db_path());
        Self::start(
            pool,
            Secrets::in_memory(),
            None,
            backups,
            data_folder,
            Some(folder),
        )
        .await
    }

    /// [`open_temporary`](Self::open_temporary) with images in `images_root`, for tests of the
    /// asset pipeline.
    pub async fn open_temporary_with_images(images_root: impl Into<PathBuf>) -> CoreResult<Self> {
        let (pool, folder) = db::open_temporary().await?;
        let images = ImageStore::new(images_root);
        let backups = default_db_backups_root(&folder.db_path());
        let data_folder = data_folder(&folder.db_path());
        Self::start(
            pool,
            Secrets::in_memory(),
            Some(images),
            backups,
            data_folder,
            Some(folder),
        )
        .await
    }

    async fn start(
        pool: SqlitePool,
        secrets: Secrets,
        images: Option<ImageStore>,
        db_backups_root: PathBuf,
        data_folder: PathBuf,
        temporary: Option<db::TemporaryDatabase>,
    ) -> CoreResult<Self> {
        match Self::init(
            pool.clone(),
            secrets,
            images,
            db_backups_root,
            data_folder,
            temporary,
        )
        .await
        {
            Ok(core) => Ok(core),
            Err(error) => {
                pool.close().await;
                Err(error)
            }
        }
    }

    async fn init(
        pool: SqlitePool,
        secrets: Secrets,
        images: Option<ImageStore>,
        db_backups_root: PathBuf,
        data_folder: PathBuf,
        temporary: Option<db::TemporaryDatabase>,
    ) -> CoreResult<Self> {
        db::migrate(&pool).await?;
        crate::games::fill_target_keys(&pool).await?;
        let local_user_id = db::ensure_local_user(&pool, db::now()).await?;
        // After the user exists (desktop-schema.md § Notes: the circular reference).
        crate::themes::seed_builtins(&pool, local_user_id).await?;
        let events = EventBus::default();
        let sessions = Sessions::new(pool.clone(), local_user_id, events.clone());
        // Before anything else can start a session.
        sessions.recover_crashed().await?;
        let settings = Settings::new(pool.clone(), local_user_id, events.clone());
        let cloud = Cloud::new(
            pool.clone(),
            local_user_id,
            events.clone(),
            secrets.clone(),
            crate::cloud::service::Timing::default(),
        );
        let assets = Assets::new(
            pool.clone(),
            events.clone(),
            settings.clone(),
            secrets.clone(),
            images,
            cloud.clone(),
        );
        // The games whose saves a restore writes: the launcher refuses to start them.
        let restoring = crate::backups::RestoringGames::default();
        let launcher = Launcher::new(pool.clone(), restoring.clone());
        let backups = Backups::new(
            pool.clone(),
            events.clone(),
            data_folder.clone(),
            crate::backups::RestoreShared::new(sessions.unwritten().clone(), restoring),
        );
        let games = Games::new(
            pool.clone(),
            local_user_id,
            events.clone(),
            assets.clone(),
            backups.clone(),
        );
        let themes = Themes::new(pool.clone(), local_user_id, events.clone());
        let db_backups = DbBackups::new(pool.clone(), db_backups_root);
        let stats = Stats::new(pool.clone(), local_user_id);
        let transfer = Transfer::new(
            pool.clone(),
            local_user_id,
            events.clone(),
            sessions.clone(),
            themes.clone(),
            assets.clone(),
            db_backups.clone(),
            data_folder.clone(),
        );
        let legacy = Legacy::new(
            pool.clone(),
            local_user_id,
            events.clone(),
            sessions.clone(),
            themes.clone(),
            secrets.clone(),
            db_backups.clone(),
            assets.clone(),
            data_folder.clone(),
        );
        // Auto snapshots follow `session-ended` from now on (ADR 0028 § Triggers).
        backups.start_auto();
        // Retention and GC for every game, daily (ADR 0029 § When the policies run).
        backups.start_daily(crate::backups::DAILY_FIRST_RUN, crate::backups::DAILY_EVERY);
        tracing::info!(%local_user_id, "desktop core started");
        Ok(Self {
            inner: Arc::new(Inner {
                pool,
                local_user_id,
                events,
                settings,
                sessions,
                games,
                secrets,
                launcher,
                themes,
                assets,
                db_backups,
                stats,
                transfer,
                legacy,
                backups,
                cloud,
                lifecycle: Mutex::default(),
                _temporary: temporary,
            }),
        })
    }

    /// The local user of this install ([ADR 0008]). Every `local_user_id` column takes this value.
    ///
    /// [ADR 0008]: ../../docs/decisions/0008-single-local-user.md
    #[must_use]
    pub fn local_user_id(&self) -> LocalUserId {
        self.inner.local_user_id
    }

    #[must_use]
    pub fn events(&self) -> &EventBus {
        &self.inner.events
    }

    #[must_use]
    pub fn settings(&self) -> &Settings {
        &self.inner.settings
    }

    #[must_use]
    pub fn sessions(&self) -> &Sessions {
        &self.inner.sessions
    }

    #[must_use]
    pub fn games(&self) -> &Games {
        &self.inner.games
    }

    /// The SGDB API key and later other secrets: the OS credential store, or the fallback file.
    #[must_use]
    pub fn secrets(&self) -> &Secrets {
        &self.inner.secrets
    }

    /// The launcher (`launcher_launch`, desktop.md § Launcher).
    #[must_use]
    pub fn launcher(&self) -> &Launcher {
        &self.inner.launcher
    }

    /// Theme profiles, the active theme and System mode (desktop.md § Themes).
    #[must_use]
    pub fn themes(&self) -> &Themes {
        &self.inner.themes
    }

    /// Icons and hero images: SteamGridDB, executables, custom files (desktop.md § Assets).
    #[must_use]
    pub fn assets(&self) -> &Assets {
        &self.inner.assets
    }

    /// Database backups: on exit, and before an import ([ADR 0026]).
    ///
    /// [ADR 0026]: ../../docs/decisions/0026-database-backup.md
    #[must_use]
    pub fn db_backups(&self) -> &DbBackups {
        &self.inner.db_backups
    }

    /// The daily chart and the all-time totals (desktop.md § Stats).
    #[must_use]
    pub fn stats(&self) -> &Stats {
        &self.inner.stats
    }

    /// The JSON export and import (desktop.md § Export, import and database backup).
    #[must_use]
    pub fn transfer(&self) -> &Transfer {
        &self.inner.transfer
    }

    /// The importer of Gameplay Time Tracker v2.0.0 data (docs/legacy-import.md).
    #[must_use]
    pub fn legacy(&self) -> &Legacy {
        &self.inner.legacy
    }

    /// Local save backups: configs, the backups root, snapshots and restores ([ADR 0028]).
    ///
    /// [ADR 0028]: ../../docs/decisions/0028-save-snapshots-and-restore.md
    #[must_use]
    pub fn backups(&self) -> &Backups {
        &self.inner.backups
    }

    /// The cloud account: connecting, Disconnect, Forget server, the tokens ([ADR 0044]).
    ///
    /// [ADR 0044]: ../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
    #[must_use]
    pub fn cloud(&self) -> &Cloud {
        &self.inner.cloud
    }

    /// The database pool, for tests that check rows directly. Services get their own pool clone in
    /// [`Core::init`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn pool(&self) -> &SqlitePool {
        &self.inner.pool
    }

    /// Starts the playtime tracker with the real process list and clocks of this machine
    /// (desktop.md § Tracking). Call it once, after [`open`](Self::open): crash recovery has then
    /// already closed the sessions of the previous run.
    ///
    /// # Errors
    ///
    /// - `internal.unexpected` if tracking already runs, the core was shut down, or the process
    ///   list cannot be read
    /// - `internal.database` if the settings or matchers cannot be read
    pub async fn start_tracking(&self) -> CoreResult<()> {
        let source = tokio::task::spawn_blocking(SysinfoSource::new)
            .await
            .map_err(|e| CoreError::Internal {
                detail: e.to_string(),
            })?
            .map_err(|e| CoreError::Internal {
                detail: format!("cannot read the process list: {e}"),
            })?;
        self.start_tracking_with(source, SystemClocks).await
    }

    /// [`start_tracking`](Self::start_tracking) with any process source and clocks, for tests
    /// (a scripted [`FakeSource`](crate::tracker::FakeSource) and
    /// [`FakeClocks`](crate::tracker::FakeClocks)).
    ///
    /// The tracker reads the `tracking.*` settings and the matchers of the games that are not
    /// deleted, and follows their changes from the event bus. It runs on the current tokio
    /// runtime until [`shutdown`](Self::shutdown).
    ///
    /// # Errors
    ///
    /// As [`start_tracking`](Self::start_tracking).
    pub async fn start_tracking_with<P, C>(&self, source: P, clocks: C) -> CoreResult<()>
    where
        P: ProcessSource,
        C: Clocks,
    {
        let mut lifecycle = self.inner.lifecycle.lock().await;
        if lifecycle.shut_down {
            return Err(CoreError::Internal {
                detail: "tracking cannot start after shutdown".to_owned(),
            });
        }
        if lifecycle.tracking.is_some() {
            return Err(CoreError::Internal {
                detail: "tracking already runs".to_owned(),
            });
        }
        let inner = &self.inner;
        let tracking = Tracking::start(
            source,
            clocks,
            inner.sessions.clone(),
            inner.settings.clone(),
            inner.games.clone(),
            inner.events.clone(),
        )
        .await?;
        lifecycle.tracking = Some(tracking);
        Ok(())
    }

    /// The tracker's progress counters, or `None` while tracking does not run.
    #[cfg(test)]
    pub(crate) async fn tracking_probe(&self) -> Option<crate::tracking::Probe> {
        let lifecycle = self.inner.lifecycle.lock().await;
        lifecycle.tracking.as_ref().map(Tracking::probe)
    }

    /// Stops the tracker, runs the database backup on exit, then closes the database pool and
    /// waits for the connections to finish. [`shutdown_with`](Self::shutdown_with)
    /// [`ShutdownMode::Full`].
    pub async fn shutdown(&self) {
        self.shutdown_with(ShutdownMode::Full).await;
    }

    /// Stops the tracker, then (in [`ShutdownMode::Full`]) runs the database backup on exit, then
    /// closes the database pool and waits for the connections to finish.
    ///
    /// The tracker ends its running sessions first and writes their ends (`session-ended` is
    /// emitted for each), so the backup holds them and the pool closes only after the last write.
    /// The backup runs only when `data.backup_db_on_exit` is on and the last one is a day old; it
    /// gets no time of its own (the caller's timeout covers it), and a failure is logged and never
    /// stops the shutdown ([ADR 0026]). Every clone of this handle is affected: later calls fail
    /// with `internal.database`.
    ///
    /// Safe to call more than once and from several tasks: a second call waits until the first is
    /// done, and then does nothing.
    ///
    /// [ADR 0026]: ../../docs/decisions/0026-database-backup.md
    pub async fn shutdown_with(&self, mode: ShutdownMode) {
        let mut lifecycle = self.inner.lifecycle.lock().await;
        if lifecycle.shut_down {
            return;
        }
        // First, so that the sessions that the tracker ends now get no auto snapshot: the game
        // may still run. A snapshot that runs stops before its next file.
        self.inner.backups.stop();
        self.inner.cloud.stop_sync();
        if let Some(tracking) = lifecycle.tracking.take() {
            tracking.stop().await;
        }
        if mode == ShutdownMode::Full {
            self.inner.db_backups.on_exit(&self.inner.settings).await;
        }
        self.inner.pool.close().await;
        lifecycle.shut_down = true;
        tracing::info!("desktop core stopped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn clones_share_the_same_core() {
        let core = Core::open_temporary().await.expect("open");
        let clone = core.clone();
        assert_eq!(core.local_user_id(), clone.local_user_id());
        clone
            .settings()
            .set("ui.layout", serde_json::json!("compact"))
            .await
            .expect("set");
        assert_eq!(
            core.settings().get(crate::settings::UI_LAYOUT).await.ok(),
            Some(crate::settings::Layout::Compact)
        );
    }

    #[tokio::test]
    async fn after_shutdown_calls_fail_with_an_internal_error() {
        let core = Core::open_temporary().await.expect("open");
        core.shutdown().await;
        let error = core.sessions().active().await.expect_err("closed");
        assert_eq!(error.code(), "internal.database");
    }

    #[tokio::test]
    async fn a_file_that_is_no_database_is_reported_as_corrupt() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gtt.db");
        std::fs::write(&path, vec![0x42_u8; 8192]).expect("write");
        let error = Core::open(CoreConfig::new(&path))
            .await
            .expect_err("not a database");
        assert!(error.is_corrupt_database(), "{error:?}");
        assert_eq!(error.code(), "internal.database");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_read_only_database_is_not_reported_as_corrupt() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gtt.db");
        Core::open(CoreConfig::new(&path))
            .await
            .expect("create")
            .shutdown()
            .await;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).expect("chmod");
        // Root ignores the permission bits; the test then shows nothing.
        if let Err(error) = Core::open(CoreConfig::new(&path)).await {
            assert!(!error.is_corrupt_database(), "{error:?}");
        }
    }

    #[tokio::test]
    async fn open_creates_missing_parent_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a").join("b").join("gtt.db");
        let core = Core::open(CoreConfig::new(&path)).await.expect("open");
        core.shutdown().await;
        assert!(path.is_file());
    }
}
