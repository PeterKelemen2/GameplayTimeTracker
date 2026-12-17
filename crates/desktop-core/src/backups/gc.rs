//! Garbage collection of the blob store, and the daily job ([ADR 0029] § Garbage collection,
//! § When the policies run).
//!
//! GC runs under the root lock, so it never runs while a snapshot, a restore or a root move
//! runs. A snapshot decides to reuse a blob while it holds the lock, and inserts its rows before
//! it lets go; GC deletes a blob row only with `NOT EXISTS` over `backup_snapshot_file` in the
//! same statement, and the foreign key is `ON DELETE RESTRICT`. A committed snapshot therefore
//! never loses a blob.
//!
//! 1. **The database step** ([`Backups::gc_db_locked`]), after every retention run and every
//!    deleted snapshot: deletes each `backup_blob` row that no file references, in a
//!    transaction, then its file.
//! 2. **The full scan** ([`Backups::gc_full_locked`]), after the daily retention run: step 1,
//!    then the `blobs/<aa>/` folders: `*.tmp` files older than one hour, and files named as a
//!    blob that has no row. Every other name stays and is logged once, as a count. GC never
//!    follows a link, and removes no folder other than an empty `blobs/<aa>/`.
//!
//! Both steps work through folder handles ([`super::folder::Folder`]): `blobs/` is opened from
//! the root's handle, each `<aa>/` from the handle of `blobs/`, and each file is deleted through
//! the handle of its folder after its type is read again there. A folder swapped for a link
//! during GC is refused, never followed.
//!
//! The daily job runs retention for every game and then the full scan: first about 10 minutes
//! after the core starts, then every 24 hours. [`Backups::stop`] stops it.
//!
//! [ADR 0029]: ../../../../docs/decisions/0029-retention-and-blob-garbage-collection.md

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::sync::{Mutex as StdMutex, PoisonError};
use std::time::{Duration, SystemTime};

use sqlx::SqliteConnection;

use super::blobs::{self, is_sha256};
use super::folder::{self, Folder, Kind, OpenError};
use super::lock::{Acquired, Admission, OperationGuard, OperationKey, OperationKind};
use super::progress::Progress;
use super::root::BackupsRoot;
use super::{Backups, blocking};
use crate::db;
use crate::error::CoreResult;
use crate::events::BackupOperation;

/// The delay before the first daily run.
pub(crate) const FIRST_RUN: Duration = Duration::from_secs(10 * 60);

/// The time between two daily runs.
pub(crate) const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// The age after which the full scan deletes a `.tmp` file.
const TMP_AGE: Duration = Duration::from_secs(60 * 60);

/// The background work of the backups: the daily job's task, and the test hooks.
#[derive(Debug, Default)]
pub(crate) struct Maintenance {
    daily: StdMutex<Option<tokio::task::JoinHandle<()>>>,
    /// Pauses a snapshot after it decided which blobs to reuse, before its rows: for the test
    /// of GC and a snapshot that reuses a blob.
    #[cfg(test)]
    pub(crate) before_insert: StdMutex<Option<PauseHook>>,
}

/// A pause in a test: the code under test notifies `reached`, then waits for `resume`.
#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct PauseHook {
    pub(crate) reached: std::sync::Arc<tokio::sync::Notify>,
    pub(crate) resume: std::sync::Arc<tokio::sync::Notify>,
}

impl Maintenance {
    /// Stops the daily job.
    pub(crate) fn stop(&self) {
        if let Some(task) = self
            .daily
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }
}

impl Backups {
    /// Sets or clears the test hook between a snapshot's blob decisions and its rows.
    #[cfg(test)]
    pub(crate) fn set_pause_before_insert(&self, hook: Option<PauseHook>) {
        *self
            .maintenance
            .before_insert
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = hook;
    }

    /// The test hook between a snapshot's blob decisions and its rows.
    #[cfg(test)]
    pub(crate) async fn pause_before_insert(&self) {
        let hook = self
            .maintenance
            .before_insert
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(hook) = hook {
            hook.reached.notify_one();
            hook.resume.notified().await;
        }
    }
}

/// What the full scan found in one `blobs/<aa>/` folder.
#[derive(Debug, Default)]
struct Scan {
    deleted: u64,
    unknown: u64,
    failed: u64,
}

impl Backups {
    /// Starts the daily job on the current tokio runtime: the first run after `first`, then one
    /// every `every`. A missed run is not caught up. Call it once; [`Backups::stop`] ends it.
    pub(crate) fn start_daily(&self, first: Duration, every: Duration) {
        let backups = self.clone();
        let task = tokio::spawn(async move {
            tokio::time::sleep(first).await;
            loop {
                backups.daily_run().await;
                tokio::time::sleep(every).await;
            }
        });
        let previous = self
            .maintenance
            .daily
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(task);
        if let Some(previous) = previous {
            previous.abort();
        }
    }

    /// One run of the daily job: retention for every game, then the full GC, under the root lock
    /// ([`Admission::Join`]: a GC that already waits does the work). Failures are logged.
    pub(crate) async fn daily_run(&self) {
        let guard = match self
            .lock
            .acquire(OperationKey::global(OperationKind::Gc), Admission::Join)
            .await
        {
            Ok(Acquired::Run(guard)) => guard,
            Ok(Acquired::Joined) => return,
            Err(error) => {
                tracing::warn!(code = error.code(), "the daily backups job could not start");
                return;
            }
        };
        if let Err(error) = self.retention_all_locked(&guard, db::now()).await {
            tracing::warn!(code = error.code(), "the daily retention run failed");
        }
        if let Err(error) = self.gc_full_locked(&guard).await {
            tracing::warn!(code = error.code(), "the daily garbage collection failed");
        }
    }

    /// GC step 1 under its own hold of the root lock, after a snapshot was deleted by hand. It
    /// joins a GC that already waits. Failures are logged.
    pub(crate) async fn gc_db(&self) {
        let guard = match self
            .lock
            .acquire(OperationKey::global(OperationKind::Gc), Admission::Join)
            .await
        {
            Ok(Acquired::Run(guard)) => guard,
            Ok(Acquired::Joined) => return,
            Err(error) => {
                tracing::warn!(code = error.code(), "garbage collection could not start");
                return;
            }
        };
        if let Err(error) = self.gc_db_locked(&guard).await {
            tracing::warn!(code = error.code(), "garbage collection failed");
        }
    }

    /// GC step 1 under the root lock (`_guard`): deletes every `backup_blob` row that no
    /// `backup_snapshot_file` row references, in one transaction, then their files. A file that
    /// cannot be deleted is logged; the full scan deletes it later. Returns the number of blobs.
    ///
    /// # Errors
    ///
    /// `backups.root_unavailable` (nothing is deleted); `internal.database`.
    pub(crate) async fn gc_db_locked(&self, _guard: &OperationGuard) -> CoreResult<u64> {
        let root = self.root().await?;
        self.gc_db_with(root).await
    }

    /// Step 1. Sends `backup-progress` only when there is something to delete.
    async fn gc_db_with(&self, root: BackupsRoot) -> CoreResult<u64> {
        let unreferenced: Vec<(String, i64)> =
            crate::games::write_tx(&self.pool, async |conn: &mut SqliteConnection| {
                // `NOT EXISTS` in the same statement: a blob that a committed snapshot
                // references never loses its row (ADR 0029).
                Ok(sqlx::query_as(
                    "DELETE FROM backup_blob
                     WHERE NOT EXISTS (
                         SELECT 1 FROM backup_snapshot_file f WHERE f.sha256 = backup_blob.sha256
                     )
                     RETURNING sha256, size",
                )
                .fetch_all(&mut *conn)
                .await?)
            })
            .await?;
        if unreferenced.is_empty() {
            return Ok(0);
        }
        let total_bytes = unreferenced
            .iter()
            .map(|(_, size)| u64::try_from(*size).unwrap_or(0))
            .sum();
        let progress = Progress::new(self.events.clone(), None, BackupOperation::Gc);
        progress.set_totals(unreferenced.len() as u64, total_bytes);
        let count = unreferenced.len() as u64;
        let worker = progress.clone();
        let deleted = blocking(move || {
            let progress = worker;
            let store = match blobs::open_existing(&root) {
                Ok(store) => store,
                Err(_) => {
                    tracing::warn!(
                        "the blob store cannot be opened; the full scan cleans up later"
                    );
                    None
                }
            };
            let mut failed = 0_u64;
            let mut shard: Option<(String, Folder)> = None;
            for (sha256, size) in &unreferenced {
                if let Some(store) = &store
                    && is_sha256(sha256)
                    && let Err(error) = delete_blob(&store.blobs, &mut shard, sha256)
                {
                    failed += 1;
                    tracing::debug!(%error, "cannot delete a blob");
                }
                progress.add(1, u64::try_from(*size).unwrap_or(0));
                progress.tick();
            }
            if failed > 0 {
                tracing::warn!(failed, "some unreferenced blobs could not be deleted");
            }
            Ok(())
        })
        .await;
        progress.finish();
        deleted?;
        tracing::info!(
            blobs = count,
            "garbage collection deleted unreferenced blobs"
        );
        Ok(count)
    }

    /// The full GC under the root lock: step 1, then the scan of the blob store (steps 2 to 4).
    ///
    /// # Errors
    ///
    /// `backups.root_unavailable`; `internal.database`.
    pub(crate) async fn gc_full_locked(&self, guard: &OperationGuard) -> CoreResult<()> {
        self.gc_db_locked(guard).await?;
        let root = self.root().await?;
        let rows: HashSet<String> = {
            let mut conn = self.pool.acquire().await?;
            sqlx::query_scalar("SELECT sha256 FROM backup_blob")
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .collect()
        };
        let progress = Progress::new(self.events.clone(), None, BackupOperation::Gc);
        let scanned = {
            let progress = progress.clone();
            blocking(move || Ok(scan_store(&root, &rows, &progress))).await
        };
        progress.finish();
        let scan = scanned?;
        if scan.unknown > 0 {
            tracing::warn!(
                names = scan.unknown,
                "the blob store holds names that are not blobs; they were left alone"
            );
        }
        if scan.failed > 0 {
            tracing::warn!(
                files = scan.failed,
                "some files of the blob store could not be deleted"
            );
        }
        if scan.deleted > 0 {
            tracing::info!(
                files = scan.deleted,
                "garbage collection deleted leftover files"
            );
        }
        Ok(())
    }
}

/// Whether `name` is a folder of the store: two lower-case hex digits.
fn is_shard(name: &str) -> bool {
    name.len() == 2
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Deletes the blob file `sha256` through the handle of its `<aa>/` folder, which `shard` keeps
/// open for the next blob of the same folder. A missing file or folder is no error; a link or
/// anything that is no regular file is refused and stays.
fn delete_blob(
    blobs: &Folder,
    shard: &mut Option<(String, Folder)>,
    sha256: &str,
) -> io::Result<()> {
    let name = &sha256[..2];
    if shard.as_ref().is_none_or(|(open, _)| open != name) {
        *shard = None;
        match blobs.open_folder(OsStr::new(name)) {
            Ok(folder) => *shard = Some((name.to_owned(), folder)),
            Err(OpenError::Io(error)) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(OpenError::Link | OpenError::WrongKind) => {
                return Err(io::Error::other("a blob folder is a link or no folder"));
            }
            Err(OpenError::Io(error)) => return Err(error),
        }
    }
    let Some((_, folder)) = shard.as_ref() else {
        return Ok(());
    };
    match folder.remove_file(OsStr::new(sha256)) {
        Ok(()) => Ok(()),
        Err(OpenError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(OpenError::Io(error)) => Err(error),
        Err(OpenError::Link | OpenError::WrongKind) => {
            Err(io::Error::other("a blob is a link or no regular file"))
        }
    }
}

/// Steps 2 to 4 over the blob store of `root` ([ADR 0029] § Garbage collection). Blocking.
/// Works through folder handles, so it never follows a link: `blobs/` from the root's handle,
/// each `<aa>/` from the handle of `blobs/`, and each delete through its folder's handle.
///
/// [ADR 0029]: ../../../../docs/decisions/0029-retention-and-blob-garbage-collection.md
fn scan_store(root: &BackupsRoot, rows: &HashSet<String>, progress: &Progress) -> Scan {
    let mut scan = Scan::default();
    let blobs = match blobs::open_existing(root) {
        Ok(Some(store)) => store.blobs,
        // No store yet: nothing to scan.
        Ok(None) => return scan,
        // `blobs/` is a link or no folder: left alone.
        Err(_) => {
            scan.unknown += 1;
            return scan;
        }
    };
    let Ok(entries) = blobs.entries() else {
        return scan;
    };
    let mut shards = Vec::new();
    for entry in entries {
        match entry.name.to_str() {
            Some(name) if entry.kind == Kind::Folder && is_shard(name) => {
                shards.push(name.to_owned());
            }
            _ => scan.unknown += 1,
        }
    }
    progress.set_totals(shards.len() as u64, 0);
    let now = folder::mtime_ms_of(SystemTime::now());
    for shard in shards {
        let empty = match blobs.open_folder(OsStr::new(&shard)) {
            Ok(folder) => scan_shard(&folder, &shard, rows, now, &mut scan),
            // Swapped for a link since the listing: never entered.
            Err(OpenError::Link | OpenError::WrongKind) => {
                scan.unknown += 1;
                false
            }
            Err(OpenError::Io(_)) => false,
        };
        // Only an empty folder goes, and its handle is closed first (Windows cannot remove a
        // folder that is open without `FILE_SHARE_DELETE`). A link is never removed.
        if empty {
            let _ = blobs.remove_empty_folder(OsStr::new(&shard));
        }
        progress.add(1, 0);
        progress.tick();
    }
    scan
}

/// Scans one `<aa>/` folder; true when it is empty afterwards. `now` is in epoch milliseconds.
fn scan_shard(
    folder: &Folder,
    shard: &str,
    rows: &HashSet<String>,
    now: i64,
    scan: &mut Scan,
) -> bool {
    let Ok(entries) = folder.entries() else {
        return false;
    };
    let tmp_age = i64::try_from(TMP_AGE.as_millis()).unwrap_or(i64::MAX);
    let mut left = 0_usize;
    for entry in entries {
        let plain = entry.kind == Kind::File;
        let delete = match entry.name.to_str() {
            Some(name) if plain && name.ends_with(".tmp") => {
                now.saturating_sub(entry.mtime) > tmp_age
            }
            Some(name) if plain && is_sha256(name) && name.starts_with(shard) => {
                !rows.contains(name)
            }
            _ => {
                scan.unknown += 1;
                false
            }
        };
        if !delete {
            left += 1;
            continue;
        }
        // The type is read again on the folder's handle: a link put in its place is refused.
        match folder.remove_file(&entry.name) {
            Ok(()) => scan.deleted += 1,
            Err(OpenError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                left += 1;
                scan.failed += 1;
                tracing::debug!(?error, "cannot delete a file of the blob store");
            }
        }
    }
    left == 0
}
