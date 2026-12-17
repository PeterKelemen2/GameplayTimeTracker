//! Moving the backups root ([ADR 0030] § Moving the root).
//!
//! The shell opens the native folder picker and passes the picked folder to
//! [`Backups::root_change`], with a [`BackupConfirmer`] for the native confirmation. The core:
//!
//! 1. checks the picked folder ([`RootRejectReason`]); a failed check is `backups.root_rejected`
//!    and nothing changes;
//! 2. asks the user, with the old and the new folder and the number and size of the blobs;
//! 3. takes the root lock and checks again;
//! 4. copies every blob to `<new>/blobs/<aa>/`, through a `.tmp` file that is hashed while it is
//!    written, `fsync`ed and renamed; then `fsync`s the folders;
//! 5. writes the new root in the database (picking the default root removes the row);
//! 6. deletes the old blob files and their empty folders, best effort.
//!
//! Any failure before step 5, Quit included, deletes what was copied and keeps the old root:
//! `backups.move_failed`. A blob of the old store whose content does not match its name stops
//! the move too: the old store is damaged, and the error says so.
//!
//! [ADR 0030]: ../../../../docs/decisions/0030-the-backups-root-and-moving-it.md

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde::Serialize;
use sqlx::SqliteConnection;

use super::blobs::{self, BlobStore, CopyError, Written, is_sha256};
use super::confirm::{BackupConfirmer, root_move_confirm_request};
use super::folder::{Folder, OpenError};
use super::lock::{Acquired, Admission, OperationGuard, OperationKey, OperationKind};
use super::progress::Progress;
use super::root::{self, BackupsRoot, BackupsRootInfo, ROOT_DIR_KEY};
use super::save_path::{self, KnownFolders, Relation};
use super::{BackupFailure, Backups, blocking, known};
use crate::db;
use crate::error::{CoreError, CoreResult};
use crate::events::BackupOperation;
use crate::games::validate;
use crate::launcher::Confirmation;

/// Why a folder cannot be the new backups root: the `reason` in the details of
/// `backups.root_rejected`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum RootRejectReason {
    /// The path fails the typed-path checks of ADR 0014, or is not Unicode.
    InvalidPath,
    /// The folder does not exist, or is no folder.
    NotFolder,
    /// The folder is a symbolic link, a junction or another reparse point.
    Link,
    /// A file-system root or a drive root.
    Root,
    /// A system folder or a folder inside it.
    SystemFolder,
    /// `<folder>/blobs` exists and is not an empty folder.
    BlobsNotEmpty,
    /// The current root, a folder inside it, or a folder that contains it.
    CurrentRoot,
    /// Inside GTT's data folder (only the default root itself is allowed there).
    GttData,
    /// A game's save folder, a folder inside one, or a folder that contains one.
    SavePath,
}

impl RootRejectReason {
    /// The reason code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidPath => "invalid_path",
            Self::NotFolder => "not_folder",
            Self::Link => "link",
            Self::Root => "root",
            Self::SystemFolder => "system_folder",
            Self::BlobsNotEmpty => "blobs_not_empty",
            Self::CurrentRoot => "current_root",
            Self::GttData => "gtt_data",
            Self::SavePath => "save_path",
        }
    }

    /// The text for the user. Fixed: never the path.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidPath => "This folder cannot be used: its path is not supported",
            Self::NotFolder => "This folder does not exist",
            Self::Link => "The folder is a link: pick the folder it points to",
            Self::Root => "A drive or file-system root cannot hold the save backups",
            Self::SystemFolder => "A system folder cannot hold the save backups",
            Self::BlobsNotEmpty => {
                "This folder already holds a blobs folder with files. Pick another folder"
            }
            Self::CurrentRoot => {
                "This is the current backups folder, or a folder inside or around it"
            }
            Self::GttData => {
                "A folder inside Gameplay Time Tracker's data folder cannot hold the save backups"
            }
            Self::SavePath => {
                "A game's save folder, or a folder inside or around one, cannot hold the save backups"
            }
        }
    }
}

/// `backups.root_rejected` with its reason in the details.
fn reject(reason: RootRejectReason) -> CoreError {
    CoreError::Backup {
        failure: BackupFailure::RootRejected,
        message: reason.message().to_owned(),
        details: Some(serde_json::json!({ "reason": reason.as_str() })),
    }
}

/// `backups.move_failed` with a reason code in the details.
fn move_failed(reason: &str, message: &str) -> CoreError {
    CoreError::Backup {
        failure: BackupFailure::MoveFailed,
        message: message.to_owned(),
        details: Some(serde_json::json!({ "reason": reason })),
    }
}

fn damaged() -> CoreError {
    move_failed(
        "blob_corrupt",
        "A backed-up file in the current backups folder is damaged or missing, so nothing was \
         moved. The current folder stays in use",
    )
}

/// What `backups_root_change_via_picker` did. `null` (cancelled) is the shell's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RootChangeOutcome {
    /// The blobs are in the new root, and it is in use.
    Moved {
        root: BackupsRootInfo,
        /// Blob files of the old root that could not be deleted.
        left_behind: u64,
    },
    /// The user declined, or the dialog could not open. Nothing changed.
    Declined,
}

/// A picked folder that passed the checks.
#[derive(Debug, Clone)]
struct Target {
    root: BackupsRoot,
}

/// What the copy wrote, for the clean-up after a failure: the new store's open folders, and the
/// blobs and `<aa>/` folders made in it, by name.
#[derive(Debug, Default)]
struct Copied {
    store: Option<BlobStore>,
    files: Vec<String>,
    shards: BTreeSet<String>,
}

impl Copied {
    /// Deletes the copies, then the empty folders, all through the handles of the new store:
    /// never through a link. Best effort. Blocking.
    fn undo(&mut self) {
        let Some(store) = self.store.take().and_then(BlobStore::into_open) else {
            return;
        };
        let mut shards = ShardFolders::new(&store.blobs);
        for sha256 in &self.files {
            if let Err(error) = shards.remove_blob(sha256) {
                tracing::warn!(%error, "cannot delete a copy of a blob");
            }
        }
        drop(shards);
        for shard in &self.shards {
            let _ = store.blobs.remove_empty_folder(OsStr::new(shard));
        }
        remove_blobs_folder(store);
    }
}

/// Removes `blobs/` from the root when it is empty. Its own handle is closed first: Windows
/// cannot remove a folder that the core holds open without `FILE_SHARE_DELETE`.
fn remove_blobs_folder(store: Arc<blobs::OpenStore>) {
    match Arc::try_unwrap(store) {
        Ok(blobs::OpenStore { root, blobs }) => {
            drop(blobs);
            let _ = root.remove_empty_folder(OsStr::new(root::BLOBS_DIR));
        }
        // Another holder still writes into it; it stays.
        Err(_) => tracing::debug!("the blobs folder is still open; it stays"),
    }
}

/// The `<aa>/` folders of a store, opened from the handle of `blobs/` as they are needed.
struct ShardFolders<'a> {
    blobs: &'a Folder,
    open: Option<(String, Folder)>,
}

impl<'a> ShardFolders<'a> {
    const fn new(blobs: &'a Folder) -> Self {
        Self { blobs, open: None }
    }

    /// The folder of the blob `sha256`; `None` when it is missing.
    fn folder_of(&mut self, sha256: &str) -> io::Result<Option<&Folder>> {
        let shard = &sha256[..2];
        if self.open.as_ref().is_none_or(|(name, _)| name != shard) {
            self.open = None;
            match self.blobs.open_folder(OsStr::new(shard)) {
                Ok(folder) => self.open = Some((shard.to_owned(), folder)),
                Err(OpenError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(None);
                }
                Err(OpenError::Link | OpenError::WrongKind) => {
                    return Err(io::Error::other("a blob folder is a link or no folder"));
                }
                Err(OpenError::Io(error)) => return Err(error),
            }
        }
        Ok(self.open.as_ref().map(|(_, folder)| folder))
    }

    /// Deletes the blob file `sha256` through the handle of its folder. A missing file is no
    /// error; a link or anything that is no regular file is refused and stays.
    fn remove_blob(&mut self, sha256: &str) -> io::Result<()> {
        if !is_sha256(sha256) {
            return Ok(());
        }
        let Some(folder) = self.folder_of(sha256)? else {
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
}

impl Backups {
    /// `backups_root_change_via_picker`, after the pick: checks `picked`, asks `confirmer`, and
    /// moves the blob store into `<picked>/blobs/` ([ADR 0030] § Moving the root). Emits
    /// `backup-progress` (operation `move`).
    ///
    /// # Errors
    ///
    /// - `backups.root_rejected` with a `reason` in the details
    /// - `backups.root_unavailable` when the current root is missing
    /// - `backups.busy` while another move waits or runs
    /// - `backups.move_failed` (with a `reason`) when the copy or the database write fails; the
    ///   old root stays in use
    ///
    /// [ADR 0030]: ../../../../docs/decisions/0030-the-backups-root-and-moving-it.md
    pub async fn root_change<C: BackupConfirmer>(
        &self,
        picked: &Path,
        confirmer: &C,
    ) -> CoreResult<RootChangeOutcome> {
        let known = blocking(|| Ok(known::from_os())).await?;
        self.root_change_with(picked, confirmer, &known).await
    }

    /// [`root_change`](Self::root_change) with the known folders given, for tests.
    pub(crate) async fn root_change_with<C: BackupConfirmer>(
        &self,
        picked: &Path,
        confirmer: &C,
        known: &KnownFolders,
    ) -> CoreResult<RootChangeOutcome> {
        let (old, target) = self.check_target(picked, known).await?;
        let (count, bytes) = self.blob_totals().await?;
        let request = root_move_confirm_request(
            &old.path.to_string_lossy(),
            &target.root.path.to_string_lossy(),
            count,
            bytes,
        );
        if confirmer.confirm(&request).await != Confirmation::Approved {
            return Ok(RootChangeOutcome::Declined);
        }
        let Acquired::Run(guard) = self
            .lock
            .acquire(OperationKey::global(OperationKind::Move), Admission::Refuse)
            .await?
        else {
            return Err(BackupFailure::Busy.into());
        };
        // Again under the lock: the root or the folder may have changed while the dialog was
        // open.
        let (old, target) = self.check_target(picked, known).await?;
        let progress = Progress::new(self.events.clone(), None, BackupOperation::Move);
        let result = self.move_locked(&guard, old, target, &progress).await;
        progress.finish();
        result
    }

    async fn blob_totals(&self) -> CoreResult<(u64, u64)> {
        let mut conn = self.pool.acquire().await?;
        let (count, bytes): (i64, i64) =
            sqlx::query_as("SELECT count(*), coalesce(sum(size), 0) FROM backup_blob")
                .fetch_one(&mut *conn)
                .await?;
        Ok((
            u64::try_from(count).unwrap_or(0),
            u64::try_from(bytes).unwrap_or(0),
        ))
    }

    /// The current root (which must be there) and the checked target ([ADR 0030] § Checks of
    /// the picked folder).
    ///
    /// [ADR 0030]: ../../../../docs/decisions/0030-the-backups-root-and-moving-it.md
    async fn check_target(
        &self,
        picked: &Path,
        known: &KnownFolders,
    ) -> CoreResult<(BackupsRoot, Target)> {
        let platform = known.platform;
        let text = picked
            .to_str()
            .ok_or_else(|| reject(RootRejectReason::InvalidPath))?
            .to_owned();
        validate::absolute_path_on("root", &text, validate::MAX_TEXT_CHARS, platform)
            .map_err(|_| reject(RootRejectReason::InvalidPath))?;
        match save_path::root_or_system_folder(&text, known) {
            Err(_) => return Err(reject(RootRejectReason::InvalidPath)),
            Ok(Some(save_path::SavePathReason::Root)) => {
                return Err(reject(RootRejectReason::Root));
            }
            Ok(Some(_)) => return Err(reject(RootRejectReason::SystemFolder)),
            Ok(None) => {}
        }
        let (current, save_paths) = {
            let mut conn = self.pool.acquire().await?;
            let current = root::read(&mut conn, &self.data_folder).await?;
            let save_paths: Vec<String> =
                sqlx::query_scalar("SELECT save_path FROM game_backup_config")
                    .fetch_all(&mut *conn)
                    .await?;
            (current, save_paths)
        };
        let default = root::default_root(&self.data_folder);
        let data = self.data_folder.to_string_lossy().into_owned();
        let relation = |other: &str| {
            // A path that cannot be compared counts as overlapping.
            save_path::relation(&text, other, platform).unwrap_or(Relation::Same)
        };
        if relation(&current.path.to_string_lossy()) != Relation::Apart {
            return Err(reject(RootRejectReason::CurrentRoot));
        }
        let is_default = relation(&default.to_string_lossy()) == Relation::Same;
        if !is_default && matches!(relation(&data), Relation::Same | Relation::Inside) {
            return Err(reject(RootRejectReason::GttData));
        }
        if save_paths
            .iter()
            .any(|save| relation(save) != Relation::Apart)
        {
            return Err(reject(RootRejectReason::SavePath));
        }

        // The file system: the folder itself, `blobs/` in it, and the resolved forms.
        let folder = picked.to_owned();
        let data_folder = self.data_folder.clone();
        let current_path = current.path.clone();
        let target_root = BackupsRoot {
            path: folder.clone(),
            is_default,
        };
        let checked = blocking(move || {
            check_folder(&folder)?;
            let resolved =
                std::fs::canonicalize(&folder).map_err(|_| reject(RootRejectReason::NotFolder))?;
            let overlaps = |other: &Path| {
                std::fs::canonicalize(other)
                    .is_ok_and(|other| resolved.starts_with(&other) || other.starts_with(&resolved))
            };
            if overlaps(&current_path) {
                return Err(reject(RootRejectReason::CurrentRoot));
            }
            if !is_default
                && std::fs::canonicalize(&data_folder).is_ok_and(|data| resolved.starts_with(data))
            {
                return Err(reject(RootRejectReason::GttData));
            }
            if save_paths.iter().any(|save| overlaps(Path::new(save))) {
                return Err(reject(RootRejectReason::SavePath));
            }
            let current = root::require_available(current)?;
            Ok(current)
        })
        .await?;
        Ok((checked, Target { root: target_root }))
    }

    /// Steps 4 to 6 under the root lock.
    async fn move_locked(
        &self,
        _guard: &OperationGuard,
        old: BackupsRoot,
        target: Target,
        progress: &Progress,
    ) -> CoreResult<RootChangeOutcome> {
        let blobs: Vec<(String, i64)> = {
            let mut conn = self.pool.acquire().await?;
            sqlx::query_as("SELECT sha256, size FROM backup_blob ORDER BY sha256")
                .fetch_all(&mut *conn)
                .await?
        };
        let total_bytes = blobs
            .iter()
            .map(|(_, size)| u64::try_from(*size).unwrap_or(0))
            .sum();
        progress.set_totals(blobs.len() as u64, total_bytes);

        let copied = {
            let old = old.clone();
            let new = target.root.clone();
            let blobs = blobs.clone();
            let stop = Arc::clone(&self.stop);
            let progress = progress.clone();
            blocking(move || copy_all(&old, &new, &blobs, &stop, &progress)).await?
        };

        let new = target.root.clone();
        let written = crate::games::write_tx(&self.pool, async |conn: &mut SqliteConnection| {
            store_root(conn, &new).await
        })
        .await;
        if let Err(error) = written {
            tracing::warn!(code = error.code(), "cannot write the new backups root");
            blocking(move || {
                let mut copied = copied;
                copied.undo();
                Ok(())
            })
            .await?;
            return Err(move_failed(
                "database",
                "The new backups folder could not be saved. The current folder stays in use",
            ));
        }
        tracing::info!(blobs = blobs.len(), "the backups root moved");

        let left_behind = blocking(move || Ok(delete_old(&old, &blobs))).await?;
        if left_behind > 0 {
            tracing::warn!(
                files = left_behind,
                "some blobs of the old backups root could not be deleted"
            );
        }
        let root = target.root;
        let info = blocking(move || {
            Ok(BackupsRootInfo {
                available: root::is_available(&root),
                path: root.path.to_string_lossy().into_owned(),
                is_default: root.is_default,
            })
        })
        .await?;
        Ok(RootChangeOutcome::Moved {
            root: info,
            left_behind,
        })
    }
}

/// The picked folder exists, is a folder and no link, and its `blobs/` is absent or an empty
/// folder. Blocking.
fn check_folder(folder: &Path) -> CoreResult<()> {
    let metadata =
        std::fs::symlink_metadata(folder).map_err(|_| reject(RootRejectReason::NotFolder))?;
    if crate::legacy::files::is_link(&metadata) {
        return Err(reject(RootRejectReason::Link));
    }
    if !metadata.is_dir() {
        return Err(reject(RootRejectReason::NotFolder));
    }
    match std::fs::symlink_metadata(folder.join(root::BLOBS_DIR)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(metadata) if metadata.is_dir() && !crate::legacy::files::is_link(&metadata) => {
            let empty = std::fs::read_dir(folder.join(root::BLOBS_DIR))
                .is_ok_and(|mut entries| entries.next().is_none());
            if empty {
                Ok(())
            } else {
                Err(reject(RootRejectReason::BlobsNotEmpty))
            }
        }
        _ => Err(reject(RootRejectReason::BlobsNotEmpty)),
    }
}

/// Writes the new root: the default root removes the row. In a transaction.
async fn store_root(conn: &mut SqliteConnection, root: &BackupsRoot) -> CoreResult<()> {
    if root.is_default {
        sqlx::query("DELETE FROM application_settings WHERE key = ?1")
            .bind(ROOT_DIR_KEY)
            .execute(&mut *conn)
            .await?;
    } else {
        let value = serde_json::Value::String(root.path.to_string_lossy().into_owned());
        sqlx::query(
            "INSERT INTO application_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value,
                 updated_at = excluded.updated_at",
        )
        .bind(ROOT_DIR_KEY)
        .bind(value.to_string())
        .bind(db::now())
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Copies every blob into the new root (step 4). On a failure it deletes what it copied and
/// returns `backups.move_failed`. Blocking.
fn copy_all(
    old: &BackupsRoot,
    new: &BackupsRoot,
    blobs: &[(String, i64)],
    stop: &AtomicBool,
    progress: &Progress,
) -> CoreResult<Copied> {
    let mut copied = Copied::default();
    match copy_into(old, new, blobs, stop, progress, &mut copied) {
        Ok(()) => Ok(copied),
        Err(error) => {
            copied.undo();
            Err(error)
        }
    }
}

fn copy_into(
    old: &BackupsRoot,
    new: &BackupsRoot,
    blobs: &[(String, i64)],
    stop: &AtomicBool,
    progress: &Progress,
    copied: &mut Copied,
) -> CoreResult<()> {
    let write_failed = |error: &dyn std::fmt::Display| {
        tracing::warn!(%error, "cannot write a blob into the new backups folder");
        move_failed(
            "write_failed",
            "A file could not be written to the new folder. The current folder stays in use",
        )
    };
    let from = BlobStore::of(old);
    let to = BlobStore::prepare(new).map_err(|error| write_failed(&error))?;
    copied.store = Some(to.clone());
    for (sha256, size) in blobs {
        let source = from.open(sha256).map_err(|error| {
            tracing::warn!(%error, "cannot read a blob of the current backups folder");
            damaged()
        })?;
        copied
            .shards
            .insert(blobs::shard_of(sha256).to_string_lossy().into_owned());
        match to.write(sha256, source, stop) {
            Ok(Written::Stored { .. }) => copied.files.push(sha256.clone()),
            Ok(Written::Mismatch { .. }) => return Err(damaged()),
            Err(CopyError::Read(error)) => {
                tracing::warn!(%error, "cannot read a blob of the current backups folder");
                return Err(damaged());
            }
            Err(CopyError::Write(error)) => return Err(write_failed(&error)),
            Err(CopyError::Stopped) => {
                return Err(move_failed(
                    "stopped",
                    "The app closed during the move. The current folder stays in use",
                ));
            }
        }
        progress.add(1, u64::try_from(*size).unwrap_or(0));
        progress.tick();
    }
    // The renames are durable before the database names the new root.
    if let Some(open) = copied.store.as_ref().and_then(BlobStore::open_folders) {
        for shard in &copied.shards {
            if let Ok(folder) = open.blobs.open_folder(OsStr::new(shard)) {
                folder.sync();
            }
        }
        open.blobs.sync();
        open.root.sync();
    }
    Ok(())
}

/// Deletes the old blob files, then their empty `<aa>/` folders and `blobs/` itself (step 6),
/// all through the handles of the old store: never through a link. Never the old root folder,
/// and never a file that is not a blob. Returns the number of blob files that could not be
/// deleted. Blocking.
pub(super) fn delete_old(old: &BackupsRoot, blobs: &[(String, i64)]) -> u64 {
    let open = match blobs::open_existing(old) {
        Ok(Some(open)) => open,
        Ok(None) => return 0,
        Err(_) => {
            tracing::warn!("the old blob store cannot be opened; its files stay");
            return blobs.len() as u64;
        }
    };
    let mut left = 0;
    let mut shards = BTreeSet::new();
    let mut folders = ShardFolders::new(&open.blobs);
    for (sha256, _) in blobs {
        if !is_sha256(sha256) {
            continue;
        }
        shards.insert(sha256[..2].to_owned());
        if let Err(error) = folders.remove_blob(sha256) {
            left += 1;
            tracing::debug!(%error, "cannot delete a blob of the old backups folder");
        }
    }
    drop(folders);
    for shard in shards {
        let _ = open.blobs.remove_empty_folder(OsStr::new(&shard));
    }
    remove_blobs_folder(Arc::new(open));
    left
}
