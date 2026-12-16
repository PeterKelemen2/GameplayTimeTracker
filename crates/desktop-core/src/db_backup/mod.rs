//! Database backups ([ADR 0026], desktop.md § Export, import and database backup).
//!
//! A backup is a consistent copy of the database made with `VACUUM INTO`, in the backup folder
//! (default `<data>/backups/db/`, next to the database, [`CoreConfig`](crate::CoreConfig)). There
//! are two kinds, each with its own name prefix and its own rotation:
//!
//! - **On exit** (`gtt-<UTC time>.db`, the newest 7 kept): [`Core::shutdown`](crate::Core::shutdown)
//!   runs it when `data.backup_db_on_exit` is on, at most once every 24 hours by the time in the
//!   newest name. A name time in the future (the clock was set back) counts as old.
//! - **Before an import** (`pre-import-<UTC time>.db`, the newest 5 kept): [`DbBackups::pre_import`]
//!   always runs. Its failure is `transfer.backup_failed`, and the import must stop.
//!
//! Each run, one at a time:
//!
//! 1. Create the folder (`0700` on Unix) and check it; delete stale `.tmp-*.db` files.
//! 2. Create the temporary file empty with mode `0600` in one `open` (`O_EXCL | O_NOFOLLOW`).
//! 3. `VACUUM INTO ?1` with the path bound as a parameter.
//! 4. Check the file on an opened descriptor and `fsync` it.
//! 5. Give it its final name without replacing a file, and `fsync` the folder.
//! 6. Delete the oldest backups of the same kind beyond the limit.
//!
//! A backup is complete under its final name or absent. Paths go to `debug` logs only.
//!
//! [ADR 0026]: ../../docs/decisions/0026-database-backup.md

mod file;
mod name;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sqlx::SqlitePool;
use tokio::sync::Mutex;

use self::name::Kind;
use crate::error::{CoreError, CoreResult};
use crate::settings::{DATA_BACKUP_DB_ON_EXIT, Settings};

/// The least time between two exit backups, by the times in their names.
const EXIT_INTERVAL_S: i64 = 24 * 60 * 60;

/// The database backup service. Cheap to clone.
#[derive(Debug, Clone)]
pub struct DbBackups {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    pool: SqlitePool,
    folder: PathBuf,
    /// One backup at a time. A temporary file found while it is held is always from a run that
    /// died.
    lock: Mutex<()>,
}

/// Which step of a run failed. The log names it; the error itself can hold a path.
#[derive(Debug, Clone, Copy)]
enum Step {
    Folder,
    Temp,
    Vacuum,
    Verify,
    Publish,
    Rotate,
    Task,
}

impl Step {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Temp => "temporary file",
            Self::Vacuum => "vacuum into",
            Self::Verify => "verify",
            Self::Publish => "rename",
            Self::Rotate => "rotate",
            Self::Task => "task",
        }
    }
}

/// A failed run: the step, and the error (which may hold a path, so it goes to `debug` only).
#[derive(Debug)]
struct Failure {
    step: Step,
    error: String,
}

impl Failure {
    fn at(step: Step) -> impl FnOnce(std::io::Error) -> Self {
        move |error| Self {
            step,
            error: error.to_string(),
        }
    }

    fn log(&self, kind: Kind, folder: &Path) {
        tracing::warn!(
            kind = kind.as_str(),
            step = self.step.as_str(),
            "the database backup failed"
        );
        tracing::debug!(
            kind = kind.as_str(),
            folder = %folder.display(),
            error = %self.error,
            "the database backup failed"
        );
    }
}

impl DbBackups {
    pub(crate) fn new(pool: SqlitePool, folder: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                pool,
                folder,
                lock: Mutex::new(()),
            }),
        }
    }

    /// The folder of the backups.
    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.inner.folder
    }

    /// Makes a `pre-import-<UTC time>.db` backup, for an import that is about to write. Returns
    /// the new file's path.
    ///
    /// # Errors
    ///
    /// `transfer.backup_failed` if no complete backup was made. The import must then stop before
    /// it writes anything.
    pub async fn pre_import(&self) -> CoreResult<PathBuf> {
        self.pre_import_at(crate::db::now() / 1000).await
    }

    /// [`pre_import`](Self::pre_import) at `now_s` (UTC seconds).
    pub(crate) async fn pre_import_at(&self, now_s: i64) -> CoreResult<PathBuf> {
        match self.run(Kind::PreImport, now_s).await {
            Ok(Some(path)) => Ok(path),
            Ok(None) => Err(CoreError::BackupFailed {
                detail: "a pre-import backup was skipped".to_owned(),
            }),
            Err(failure) => {
                failure.log(Kind::PreImport, &self.inner.folder);
                Err(CoreError::BackupFailed {
                    detail: format!("{}: {}", failure.step.as_str(), failure.error),
                })
            }
        }
    }

    /// The exit backup, for [`Core::shutdown`](crate::Core::shutdown): runs only when
    /// `data.backup_db_on_exit` is on and the newest exit backup is 24 hours old or more. Never
    /// fails: a failure is logged.
    pub(crate) async fn on_exit(&self, settings: &Settings) {
        match settings.get(DATA_BACKUP_DB_ON_EXIT).await {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!("the database backup on exit is off");
                return;
            }
            Err(error) => {
                tracing::warn!(code = %error.code(), "cannot read the backup setting; no backup");
                return;
            }
        }
        if let Err(failure) = self.exit_at(crate::db::now() / 1000).await {
            failure.log(Kind::Exit, &self.inner.folder);
        }
    }

    /// The exit backup at `now_s` (UTC seconds), without the setting. `None` when the newest
    /// exit backup is less than 24 hours old.
    async fn exit_at(&self, now_s: i64) -> Result<Option<PathBuf>, Failure> {
        let made = self.run(Kind::Exit, now_s).await?;
        match &made {
            Some(path) => {
                tracing::info!("database backed up on exit");
                tracing::debug!(path = %path.display(), "database backup written");
            }
            None => tracing::debug!("the last database backup is less than a day old"),
        }
        Ok(made)
    }

    /// One run. `None` when an exit backup is not due.
    async fn run(&self, kind: Kind, now_s: i64) -> Result<Option<PathBuf>, Failure> {
        let _guard = self.inner.lock.lock().await;
        let folder = self.inner.folder.clone();

        let temp = blocking(Step::Folder, move || {
            file::prepare_folder(&folder).map_err(Failure::at(Step::Folder))?;
            match file::remove_stale_temps(&folder) {
                Ok(0) => {}
                Ok(removed) => tracing::info!(removed, "removed stale temporary backup files"),
                Err(error) => tracing::debug!(%error, "cannot remove stale temporary backups"),
            }
            if kind == Kind::Exit {
                let newest = file::newest(&folder, kind).map_err(Failure::at(Step::Folder))?;
                if !is_due(newest, now_s) {
                    return Ok(None);
                }
            }
            file::create_temp(&folder)
                .map(Some)
                .map_err(Failure::at(Step::Temp))
        })
        .await?;
        let Some(temp) = temp else {
            return Ok(None);
        };

        if let Err(error) = vacuum_into(&self.inner.pool, &temp).await {
            file::discard(&temp);
            return Err(Failure {
                step: Step::Vacuum,
                error: error.to_string(),
            });
        }

        let folder = self.inner.folder.clone();
        let made = blocking(Step::Publish, move || {
            let finished = file::verify_and_sync(&temp)
                .map_err(Failure::at(Step::Verify))
                .and_then(|()| {
                    file::publish(&temp, &folder, kind, now_s).map_err(Failure::at(Step::Publish))
                });
            let path = match finished {
                Ok(path) => path,
                Err(failure) => {
                    file::discard(&temp);
                    return Err(failure);
                }
            };
            // The backup is complete; a failed rotation only leaves an extra file.
            match file::rotate(&folder, kind, &path) {
                Ok(0) => {}
                Ok(removed) => tracing::debug!(removed, "removed old database backups"),
                Err(error) => {
                    let failure = Failure::at(Step::Rotate)(error);
                    failure.log(kind, &folder);
                }
            }
            Ok(path)
        })
        .await?;
        Ok(Some(made))
    }
}

/// Whether an exit backup is due at `now_s`, given the time in the newest exit backup's name.
fn is_due(newest: Option<i64>, now_s: i64) -> bool {
    match newest {
        None => true,
        // The clock was set back: the name counts as old.
        Some(time) if time > now_s => true,
        Some(time) => now_s - time >= EXIT_INTERVAL_S,
    }
}

/// Writes a consistent copy of the database into `target`, which must be missing or empty. The
/// path is bound as a parameter, never formatted into the SQL.
pub(crate) async fn vacuum_into(pool: &SqlitePool, target: &Path) -> Result<(), sqlx::Error> {
    let target = target
        .to_str()
        .ok_or_else(|| sqlx::Error::Protocol("the backup path is not valid UTF-8".to_owned()))?;
    sqlx::query("VACUUM INTO ?1")
        .bind(target)
        .execute(pool)
        .await?;
    Ok(())
}

/// Runs `work` on the blocking thread pool.
async fn blocking<T, F>(step: Step, work: F) -> Result<T, Failure>
where
    F: FnOnce() -> Result<T, Failure> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| Failure {
            step: Step::Task,
            error: format!("{} task failed: {error}", step.as_str()),
        })?
}

#[cfg(test)]
mod tests;
