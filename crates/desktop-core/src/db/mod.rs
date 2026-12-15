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

use std::path::Path;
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

/// Options shared by the file and the in-memory database.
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

/// Opens a new, empty in-memory database that every connection of the returned pool shares. For
/// tests. Does not run migrations: see [`migrate`].
///
/// Each call gets its own database. The connections share it through SQLite's shared cache, under a
/// unique name. The pool keeps one connection open at all times, because SQLite drops an in-memory
/// database when its last connection closes. In-memory databases have no WAL; their
/// `journal_mode` is `memory`.
pub async fn open_in_memory() -> CoreResult<SqlitePool> {
    let options = base_options()
        .filename(format!("file:gtt-memory-{}", uuid::Uuid::new_v4()))
        .in_memory(true)
        .shared_cache(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .min_connections(1)
        .idle_timeout(None)
        .max_lifetime(None)
        .connect_with(options)
        .await?;
    Ok(pool)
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
