//! The SQLite pool, its connection settings and the embedded migrations.
//!
//! Every pooled connection runs with `journal_mode = WAL`, `foreign_keys = ON`,
//! `busy_timeout = 5000` and `synchronous = NORMAL` (docs/data/desktop-schema.md). sqlx applies
//! these pragmas each time the pool opens a connection, not once per database.
//!
//! Queries use `sqlx::query` and `sqlx::query_as` with bind parameters. The compile-time checked
//! `query!` macros are not used, because there is no database at build time. Values are never
//! formatted into SQL text.

mod local_user;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

pub(crate) use self::local_user::ensure_local_user;
use crate::error::CoreResult;
use crate::model::Timestamp;

/// The migrations in `crates/desktop-core/migrations/`, embedded at compile time.
pub static MIGRATOR: Migrator = sqlx::migrate!();

/// How long a connection waits for another connection's write lock before it fails.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// SQLite allows one writer at a time; WAL lets readers run next to it. A few connections are
/// enough for the UI's reads plus the tracker's writes.
const MAX_CONNECTIONS: u32 = 4;

/// The options of every connection.
fn base_options() -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .foreign_keys(true)
        .busy_timeout(BUSY_TIMEOUT)
        .synchronous(SqliteSynchronous::Normal)
}

/// Opens the database file at `path`, and creates it and its parent directories if they are
/// missing. Does not run migrations: see [`migrate`].
pub async fn open(path: &Path) -> CoreResult<SqlitePool> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let parent = parent.to_owned();
        tokio::task::spawn_blocking(move || std::fs::create_dir_all(parent))
            .await
            .map_err(|e| crate::error::CoreError::Internal {
                detail: e.to_string(),
            })??;
    }
    tracing::debug!(path = %path.display(), "opening the database");
    let options = base_options()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal);
    let pool = SqlitePoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .connect_with(options)
        .await?;
    Ok(pool)
}

/// The system's temporary folder by its long name. On Windows `TEMP` may name it with 8.3 short
/// names (`C:\Users\RUNNER~1\…` on CI runners), which the save path check refuses as
/// ambiguous; the folder's resolved form has none.
pub(crate) fn temp_folder() -> PathBuf {
    let temp = std::env::temp_dir();
    if cfg!(windows) {
        std::fs::canonicalize(&temp).map_or(temp, crate::backups::save_path::plain)
    } else {
        temp
    }
}

/// Opens a new, empty database file in its own temporary folder. For tests. Does not run
/// migrations: see [`migrate`].
///
/// It is opened by [`open`], so a test runs with the same settings as the app: WAL, the busy
/// timeout and several real connections. An in-memory database with a shared cache would not:
/// SQLite reports a lock on it at once (`SQLITE_LOCKED`) instead of waiting, so a write next to a
/// background task failed in tests where the app would wait.
///
/// The folder lives as long as the returned [`TemporaryDatabase`].
pub async fn open_temporary() -> CoreResult<(SqlitePool, TemporaryDatabase)> {
    let folder = TemporaryDatabase {
        folder: temp_folder().join(format!("gtt-test-db-{}", uuid::Uuid::new_v4())),
    };
    let pool = open(&folder.db_path()).await?;
    Ok((pool, folder))
}

/// The folder of a database from [`open_temporary`]. Dropping it removes the folder.
#[derive(Debug)]
pub struct TemporaryDatabase {
    folder: PathBuf,
}

impl TemporaryDatabase {
    /// The database file in the folder.
    #[must_use]
    pub(crate) fn db_path(&self) -> PathBuf {
        self.folder.join("gtt.db")
    }
}

impl Drop for TemporaryDatabase {
    /// Removes the database, its WAL and its shared-memory file. Best effort: on Windows a file
    /// that a connection still holds open cannot be removed, and the folder is left behind.
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.folder) {
            tracing::debug!(%error, "cannot remove a temporary database");
        }
    }
}

/// Applies the migrations that have not run yet. Safe to call on every start.
pub async fn migrate(pool: &SqlitePool) -> CoreResult<()> {
    MIGRATOR.run(pool).await?;
    Ok(())
}

/// The current wall-clock time as stored in the database: UTC epoch milliseconds.
#[must_use]
pub fn now() -> Timestamp {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| {
        Timestamp::try_from(d.as_millis()).unwrap_or(Timestamp::MAX)
    })
}

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
