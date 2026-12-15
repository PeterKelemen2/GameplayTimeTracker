//! The [`Core`] handle: one service per module, over one database pool and one event bus
//! (docs/architecture/desktop.md § Process model).

use std::path::PathBuf;
use std::sync::Arc;

use sqlx::SqlitePool;

use crate::db;
use crate::error::CoreResult;
use crate::events::EventBus;
use crate::ids::LocalUserId;
use crate::sessions::Sessions;
use crate::settings::Settings;

/// How to open the core. Build it with [`CoreConfig::new`]; later milestones add fields (the images
/// and backups roots) with defaults.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CoreConfig {
    /// The database file, for example `~/.local/share/GameplayTimeTracker/gtt.db`
    /// (desktop.md § Data locations). It and its parent directories are created if missing.
    pub db_path: PathBuf,
}

impl CoreConfig {
    #[must_use]
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        Self {
            db_path: db_path.into(),
        }
    }
}

/// The handle to the desktop core. Cheap to clone: every clone shares the same services. The Tauri
/// shell keeps one in managed state.
#[derive(Debug, Clone)]
pub struct Core {
    inner: Arc<Inner>,
}

/// Extension points, for the work that comes next in M1:
///
/// - **games** (games, launch configs, process matchers): add a `games: Games` field built like
///   [`Sessions`] from the pool, the local user id and the event bus, and a `Core::games()`
///   accessor. It emits `games-changed` after each write.
/// - **tracker**: start it at the end of [`Core::start`], after crash recovery, from
///   `sessions()`, `settings()` and `events()`. Keep its handle here and stop it in
///   [`Core::shutdown`] before the pool closes, so that it can close its running sessions.
#[derive(Debug)]
struct Inner {
    pool: SqlitePool,
    local_user_id: LocalUserId,
    events: EventBus,
    settings: Settings,
    sessions: Sessions,
}

impl Core {
    /// Opens the database file, runs the migrations, makes sure the local user exists and recovers
    /// the sessions that a crash left running.
    pub async fn open(config: CoreConfig) -> CoreResult<Self> {
        let pool = db::open(&config.db_path).await?;
        Self::start(pool).await
    }

    /// [`open`](Self::open) on a new, empty in-memory database. For tests.
    pub async fn open_in_memory() -> CoreResult<Self> {
        let pool = db::open_in_memory().await?;
        Self::start(pool).await
    }

    async fn start(pool: SqlitePool) -> CoreResult<Self> {
        match Self::init(pool.clone()).await {
            Ok(core) => Ok(core),
            Err(error) => {
                pool.close().await;
                Err(error)
            }
        }
    }

    async fn init(pool: SqlitePool) -> CoreResult<Self> {
        db::migrate(&pool).await?;
        let local_user_id = db::ensure_local_user(&pool, db::now()).await?;
        let events = EventBus::default();
        let sessions = Sessions::new(pool.clone(), local_user_id);
        // Before anything else can start a session.
        sessions.recover_crashed().await?;
        let settings = Settings::new(pool.clone(), local_user_id, events.clone());
        tracing::info!(%local_user_id, "desktop core started");
        Ok(Self {
            inner: Arc::new(Inner {
                pool,
                local_user_id,
                events,
                settings,
                sessions,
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

    /// The database pool, for tests that check rows directly. Services get their own pool clone in
    /// [`Core::init`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn pool(&self) -> &SqlitePool {
        &self.inner.pool
    }

    /// Closes the database pool and waits for the connections to finish. Every clone of this
    /// handle is affected: later calls fail with `internal.database`. Call it once, when the app
    /// quits.
    pub async fn shutdown(&self) {
        self.inner.pool.close().await;
        tracing::info!("desktop core stopped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn clones_share_the_same_core() {
        let core = Core::open_in_memory().await.expect("open");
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
        let core = Core::open_in_memory().await.expect("open");
        core.shutdown().await;
        let error = core.sessions().active().await.expect_err("closed");
        assert_eq!(error.code(), "internal.database");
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
