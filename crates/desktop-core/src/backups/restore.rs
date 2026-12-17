//! Restoring a snapshot into its game's save folder ([ADR 0028] § Restore; desktop.md
//! § Restore).
//!
//! A restore runs in the steps of the ADR:
//!
//! 1. **Before the dialog.** The game has a config, and does not run: no running session and no
//!    session that the tracker holds and has not written yet. The restore takes the root lock
//!    ([`Admission::Refuse`], kind restore) and holds it to its end, also while the dialog is
//!    open. From then on the launcher refuses to start the game ([`RestoringGames`]). It builds
//!    the plan: the files it writes and, for an exact restore, the files it deletes, found by a
//!    walk that follows no link ([`super::walk`]). Every stored relative path and hash is
//!    checked here already, so a bad row never reaches the dialog. The stored save path must be
//!    an absolute path; for an exact restore the save path check runs on the stored path and on
//!    its resolved form (every link resolved), each against the known folders in the same form.
//!    For every restore the resolved form may not be GTT's data folder or the backups root, or
//!    be inside or around them.
//! 2. **The native confirmation**, built by [`restore_confirm_request`].
//! 3. **After an approval** the game must still not run, and the `pre_restore` snapshot is made
//!    (none when the save folder holds no file in the scope).
//! 4. **Paths.** Every relative path is checked again, before any write.
//! 5. **Folders** are opened one component at a time from the handle of their parent, never
//!    through a link ([`Folder::create_folder`]). A missing save folder is created, but only the
//!    last component: its parent must exist, and is opened without following a final link.
//! 6. **Files** are written to `<name>.gtt-restore.tmp` (created new, not through a link) from
//!    the blob, hashed as they are written, `fsync`ed and renamed over `<name>`. A `<name>` that
//!    is a link, a folder or a special file is refused (`backups.unsafe_path`). A stale `.tmp`
//!    file of a crashed restore is removed first, but only when it is a regular file.
//! 7. **Exact restore** deletes the files of the plan, one at a time through the handle of their
//!    folder, after reading their type again. Links and folders are never deleted. A file that the
//!    `pre_restore` snapshot does not hold (it could not be read) is not deleted either, because
//!    nothing could bring it back; the summary lists it.
//!
//! A failure after the `pre_restore` snapshot names it in the details
//! (`pre_restore_snapshot_id`). The shutdown ([`Backups::stop`]) stops a restore between two
//! files.
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use super::blobs::{self, BlobStore};
use super::config::GlobScope;
use super::confirm::{BackupConfirmer, RestoreConfirmInfo, restore_confirm_request};
use super::folder::{Folder, Kind, OpenError};
use super::lock::{Acquired, Admission, OperationKey, OperationKind};
use super::paths::{case_key, check_relative_path};
use super::progress::Progress;
use super::root::BackupsRoot;
use super::save_path::{self, KnownFolders, SavePathContext, SavePathError, SavePathReason};
use super::snapshot::{Snapshot, SnapshotFile};
use super::walk::{self, SnapshotSkipReason};
use super::{BackupConfig, BackupFailure, Backups, blocking, known, load_config, rejected};
use crate::error::{CoreError, CoreResult, Entity};
use crate::events::BackupOperation;
use crate::games::validate::Platform;
use crate::ids::{GameId, SnapshotId};
use crate::launcher::Confirmation;
use crate::tracker::UnwrittenSessions;

/// The most paths that `backups_restore_preview` lists of the files an exact restore deletes.
pub const MAX_PREVIEW_DELETES: usize = 1000;

/// The suffix of the file that a restore writes before it renames it over the real name.
pub const RESTORE_TMP_SUFFIX: &str = ".gtt-restore.tmp";

/// The games whose restore runs, from the moment it takes the root lock to its end. The launcher
/// refuses to start them (`launcher.restore_running`). Cheap to clone; clones share the set.
#[derive(Debug, Clone, Default)]
pub struct RestoringGames {
    inner: Arc<StdMutex<HashSet<GameId>>>,
}

impl RestoringGames {
    fn set(&self) -> std::sync::MutexGuard<'_, HashSet<GameId>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a restore of the game runs.
    #[must_use]
    pub fn contains(&self, game_id: GameId) -> bool {
        self.set().contains(&game_id)
    }

    /// Marks the game as restoring until the returned mark drops.
    pub(crate) fn mark(&self, game_id: GameId) -> RestoringMark {
        self.set().insert(game_id);
        RestoringMark {
            games: self.clone(),
            game_id,
        }
    }
}

/// A game marked as restoring; dropping it ends the mark.
#[derive(Debug)]
#[must_use = "the game is marked only while the mark lives"]
pub(crate) struct RestoringMark {
    games: RestoringGames,
    game_id: GameId,
}

impl Drop for RestoringMark {
    fn drop(&mut self) {
        self.games.set().remove(&self.game_id);
    }
}

/// A function that a test runs before each file that a restore writes, with its relative path.
#[cfg(test)]
pub(crate) type BeforeWrite = Arc<dyn Fn(&str) + Send + Sync>;

/// What restores share with the rest of the core: the tracker's unwritten sessions (for the
/// "game runs" check) and the set of games whose restore runs (for the launcher).
#[derive(Clone, Default)]
pub(crate) struct RestoreShared {
    pub(crate) unwritten: UnwrittenSessions,
    pub(crate) restoring: RestoringGames,
    #[cfg(test)]
    pub(crate) before_write: Arc<StdMutex<Option<BeforeWrite>>>,
}

impl std::fmt::Debug for RestoreShared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RestoreShared")
            .field("restoring", &self.restoring)
            .finish_non_exhaustive()
    }
}

impl RestoreShared {
    pub(crate) fn new(unwritten: UnwrittenSessions, restoring: RestoringGames) -> Self {
        Self {
            unwritten,
            restoring,
            #[cfg(test)]
            before_write: Arc::default(),
        }
    }
}

/// `backups_restore_preview`: what a restore would do. It decides nothing; the native dialog,
/// built from the plan under the root lock, is the authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct RestorePreview {
    /// The files the restore writes, and their total size in bytes.
    pub write_count: u64,
    pub write_bytes: u64,
    /// For an exact restore: the files it deletes. 0 otherwise.
    pub delete_count: u64,
    /// The first [`MAX_PREVIEW_DELETES`] of them, in `relative_path` order.
    pub delete_paths: Vec<String>,
    /// For an exact restore: links in the scope, which it leaves in place (at most 100 listed).
    pub links_left: Vec<String>,
}

/// What a restore did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct RestoreSummary {
    pub files_written: u64,
    pub files_deleted: u64,
    /// Links in the scope, left in place: never followed, never deleted (at most 100 listed).
    pub links_left: Vec<String>,
    /// Files that an exact restore would delete but kept, because the `pre_restore` snapshot
    /// could not hold them (an unreadable file, for example).
    pub not_deleted: Vec<String>,
    /// The snapshot of the files as they were before the restore. `None` when the save folder
    /// held no file in the scope.
    pub pre_restore_snapshot_id: Option<SnapshotId>,
}

/// What `backups_restore` returns. In JSON: `{ "outcome": "restored", "summary": { … } }` or
/// `{ "outcome": "declined" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "outcome", content = "summary", rename_all = "snake_case")]
pub enum RestoreOutcome {
    Restored(RestoreSummary),
    /// The user declined, or the dialog could not open. Nothing was written.
    Declined,
}

/// A restore's plan ([ADR 0028] § Restore, step 1).
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
#[derive(Debug)]
struct Plan {
    snapshot: Snapshot,
    game_name: String,
    save_path: String,
    root: BackupsRoot,
    /// The files to write, in `relative_path` order.
    rows: Vec<SnapshotFile>,
    write_bytes: u64,
    exact: bool,
    /// The files to delete, in `relative_path` order.
    deletes: Vec<String>,
    /// Links in the scope (at most 100).
    links: Vec<String>,
}

impl Plan {
    fn confirm_info(&self) -> RestoreConfirmInfo {
        RestoreConfirmInfo {
            game_name: self.game_name.clone(),
            trigger: self.snapshot.trigger,
            created_at: self.snapshot.created_at,
            save_path: self.save_path.clone(),
            write_count: self.rows.len() as u64,
            write_bytes: self.write_bytes,
            exact: self.exact,
            deletes: self.deletes.clone(),
        }
    }
}

/// Checks every stored row before anything is written ([ADR 0028] § Restore, step 4): the path
/// rules of the cloud (no `..`, not absolute, no drive prefix, no `\`, no `:`, no device name,
/// no trailing dot or space), and a hash that can name a blob.
///
/// # Errors
///
/// `backups.unsafe_path` for a bad path; `backups.blob_corrupt` for a bad hash.
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
pub(crate) fn check_rows(rows: &[SnapshotFile]) -> CoreResult<()> {
    for row in rows {
        if check_relative_path(&row.relative_path).is_err() {
            tracing::warn!("a stored snapshot file has an unsafe relative path; nothing restored");
            return Err(BackupFailure::UnsafePath.into());
        }
    }
    if rows.iter().any(|row| !blobs::is_sha256(&row.sha256)) {
        return Err(BackupFailure::BlobCorrupt.into());
    }
    Ok(())
}

/// The path with the Windows verbatim prefix (`\\?\`) that `canonicalize` adds taken away, so
/// that the save path check can read it. Unchanged elsewhere.
fn plain(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(text) = path.to_str() {
            if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = text.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    path
}

/// The resolved form of the save folder: every link resolved. A missing save folder resolves
/// through its parent. Blocking.
///
/// # Errors
///
/// `backups.save_path_missing` when neither the folder nor its parent exists.
fn resolve(save_path: &Path) -> CoreResult<PathBuf> {
    let missing = || CoreError::from(BackupFailure::SavePathMissing);
    match std::fs::canonicalize(save_path) {
        Ok(resolved) => Ok(plain(resolved)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let (Some(parent), Some(name)) = (save_path.parent(), save_path.file_name()) else {
                return Err(missing());
            };
            let parent = std::fs::canonicalize(parent).map_err(|_| missing())?;
            Ok(plain(parent).join(name))
        }
        Err(_) => Err(missing()),
    }
}

/// `path` resolved when it exists, as text; unchanged otherwise.
fn resolved_text(path: &str) -> String {
    std::fs::canonicalize(path).map_or_else(
        |_| path.to_owned(),
        |resolved| plain(resolved).to_string_lossy().into_owned(),
    )
}

/// The context with every folder resolved, to compare a resolved save path with. Blocking.
fn resolved_context(context: &SavePathContext) -> SavePathContext {
    SavePathContext {
        known: KnownFolders {
            platform: context.known.platform,
            home: context.known.home.as_deref().map(resolved_text),
            user_folders: context
                .known
                .user_folders
                .iter()
                .map(|f| resolved_text(f))
                .collect(),
            windows_folder: context.known.windows_folder.as_deref().map(resolved_text),
            shared_folders: context
                .known
                .shared_folders
                .iter()
                .map(|f| resolved_text(f))
                .collect(),
        },
        data_folder: resolved_text(&context.data_folder),
        backups_root: resolved_text(&context.backups_root),
    }
}

/// Runs the save path check on `path`. An invalid path is `backups.unsafe_path`; a refused one
/// `backups.save_path_rejected`, but only when `full` (an exact restore). Without `full`, only the
/// `gtt_data` rule refuses.
fn check_path(path: &str, context: &SavePathContext, full: bool) -> CoreResult<()> {
    match save_path::check_save_path(path, context) {
        Ok(()) => Ok(()),
        Err(SavePathError::Invalid) => Err(BackupFailure::UnsafePath.into()),
        Err(SavePathError::Rejected(reason)) if full || reason == SavePathReason::GttData => {
            Err(rejected(reason))
        }
        Err(SavePathError::Rejected(_)) => Ok(()),
    }
}

/// Whether `resolved` is, is inside, or holds GTT's data folder or the backups root, all
/// resolved. Blocking.
fn touches_gtt_data(resolved: &Path, data_folder: &Path, root: &Path) -> bool {
    [data_folder, root].into_iter().any(|gtt| {
        std::fs::canonicalize(gtt)
            .map(plain)
            .is_ok_and(|gtt| resolved.starts_with(&gtt) || gtt.starts_with(resolved))
    })
}

/// Opens the save folder, never through a final link. `None` when it does not exist. Blocking.
fn open_existing_save_folder(save_path: &Path) -> CoreResult<Option<Folder>> {
    match Folder::open_path(save_path) {
        Ok(folder) => Ok(Some(folder)),
        Err(OpenError::Link) => Err(BackupFailure::UnsafePath.into()),
        Err(OpenError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(OpenError::WrongKind | OpenError::Io(_)) => Err(BackupFailure::SavePathMissing.into()),
    }
}

/// Opens the save folder for writing, never through a final link. A missing save folder is
/// created, only it: its parent must exist and is opened without following a final link.
/// Blocking.
fn open_or_create_save_folder(save_path: &Path) -> CoreResult<Folder> {
    if let Some(folder) = open_existing_save_folder(save_path)? {
        return Ok(folder);
    }
    let missing = || CoreError::from(BackupFailure::SavePathMissing);
    let (Some(parent), Some(name)) = (save_path.parent(), save_path.file_name()) else {
        return Err(missing());
    };
    let parent = match Folder::open_path(parent) {
        Ok(parent) => parent,
        Err(OpenError::Link) => return Err(BackupFailure::UnsafePath.into()),
        Err(OpenError::WrongKind | OpenError::Io(_)) => return Err(missing()),
    };
    parent.create_folder(name).map_err(folder_error)
}

/// The error for a folder of a path that cannot be opened or created.
fn folder_error(error: OpenError) -> CoreError {
    match error {
        OpenError::Link | OpenError::WrongKind => BackupFailure::UnsafePath.into(),
        OpenError::Io(error) => write_failed(&error),
    }
}

fn write_failed(error: &io::Error) -> CoreError {
    tracing::warn!(%error, "a restore could not write");
    BackupFailure::WriteFailed.into()
}

/// The deletes and links of an exact restore: the files in the scope that the snapshot does not
/// hold. On Windows names compare without regard to case, as the file system does. Blocking.
fn find_deletes(
    save_path: &Path,
    scope: &GlobScope,
    rows: &[SnapshotFile],
    max_files: usize,
) -> CoreResult<(Vec<String>, Vec<String>)> {
    let Some(folder) = open_existing_save_folder(save_path)? else {
        return Ok((Vec::new(), Vec::new()));
    };
    let key = |path: &str| {
        if Platform::NATIVE == Platform::Windows {
            case_key(path)
        } else {
            path.to_owned()
        }
    };
    let kept: HashSet<String> = rows.iter().map(|row| key(&row.relative_path)).collect();
    let found = match walk::walk(&folder, scope, max_files) {
        Ok(found) => found,
        Err(CoreError::Backup {
            failure: BackupFailure::NothingToBackUp,
            ..
        }) => return Ok((Vec::new(), Vec::new())),
        Err(error) => return Err(error),
    };
    let deletes = found
        .files
        .iter()
        .filter(|file| !kept.contains(&key(&file.relative_path)))
        .map(|file| file.relative_path.clone())
        .collect();
    let links = found
        .skipped
        .listed
        .iter()
        .filter(|skipped| skipped.reason == SnapshotSkipReason::Link)
        .map(|skipped| skipped.relative_path.clone())
        .collect();
    Ok((deletes, links))
}

/// The open folders from the save folder down to the folder of the last file, by name.
#[derive(Default)]
struct FolderChain {
    stack: Vec<(String, Folder)>,
}

impl FolderChain {
    /// The folder of `folders` (the components of a relative path but its last), opened from
    /// `root` one component at a time; created when `create`, else `None` when one is missing.
    fn open<'a>(
        &'a mut self,
        root: &'a Folder,
        folders: &[&str],
        create: bool,
    ) -> Result<Option<&'a Folder>, OpenError> {
        let keep = self
            .stack
            .iter()
            .zip(folders)
            .take_while(|((open, _), wanted)| open == *wanted)
            .count();
        self.stack.truncate(keep);
        for &name in &folders[keep..] {
            let parent = self.stack.last().map_or(root, |(_, folder)| folder);
            let opened = if create {
                parent.create_folder(OsStr::new(name))
            } else {
                parent.open_folder(OsStr::new(name))
            };
            match opened {
                Ok(folder) => self.stack.push((name.to_owned(), folder)),
                Err(OpenError::Io(error)) if !create && error.kind() == io::ErrorKind::NotFound => {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(Some(self.stack.last().map_or(root, |(_, folder)| folder)))
    }
}

/// `<name>.gtt-restore.tmp`.
fn tmp_name(name: &str) -> OsString {
    OsString::from(format!("{name}{RESTORE_TMP_SUFFIX}"))
}

/// The time of `ms` epoch milliseconds.
fn system_time(ms: i64) -> Option<std::time::SystemTime> {
    let epoch = std::time::UNIX_EPOCH;
    let offset = std::time::Duration::from_millis(ms.unsigned_abs());
    if ms >= 0 {
        epoch.checked_add(offset)
    } else {
        epoch.checked_sub(offset)
    }
}

/// Refuses a name that is a link, a folder or a special file: the restore writes only over a
/// regular file, or a free name.
fn require_free_or_file(folder: &Folder, name: &OsStr) -> CoreResult<()> {
    match folder.kind_of_name(name) {
        Ok(None | Some(Kind::File)) => Ok(()),
        Ok(Some(Kind::Link | Kind::Folder | Kind::Special)) => {
            Err(BackupFailure::UnsafePath.into())
        }
        Err(error) => Err(write_failed(&error)),
    }
}

/// Copies the blob into `file`. A read error is `backups.blob_corrupt`.
fn copy_blob(reader: &mut blobs::BlobReader, file: &mut std::fs::File) -> CoreResult<()> {
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                tracing::warn!(%error, "cannot read a blob");
                return Err(BackupFailure::BlobCorrupt.into());
            }
        };
        file.write_all(&buffer[..read])
            .map_err(|error| write_failed(&error))?;
    }
}

/// Writes one file ([ADR 0028] § Restore, step 6). Blocking.
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
fn write_file(
    folder: &Folder,
    name: &str,
    store: &BlobStore,
    row: &SnapshotFile,
) -> CoreResult<()> {
    let target = OsStr::new(name);
    require_free_or_file(folder, target)?;
    let tmp = tmp_name(name);
    // A `.tmp` file left by a crashed restore: removed when it is a regular file, never followed.
    match folder.kind_of_name(&tmp) {
        Ok(None) => {}
        Ok(Some(Kind::File)) => folder.remove_file(&tmp).map_err(folder_error)?,
        Ok(Some(_)) => return Err(BackupFailure::UnsafePath.into()),
        Err(error) => return Err(write_failed(&error)),
    }
    let mut reader = store.open(&row.sha256).map_err(|error| {
        tracing::warn!(%error, "cannot open a blob");
        CoreError::from(BackupFailure::BlobCorrupt)
    })?;
    let mut file = folder
        .create_new_file(&tmp)
        .map_err(|error| write_failed(&error))?;
    let written = copy_blob(&mut reader, &mut file)
        .and_then(|()| reader.finish().map(|_| ()))
        .and_then(|()| file.sync_all().map_err(|error| write_failed(&error)));
    if written.is_ok()
        && let Some(time) = system_time(row.mtime)
        && let Err(error) = file.set_modified(time)
    {
        tracing::debug!(%error, "cannot set the time of a restored file");
    }
    drop(file);
    let renamed = written
        // Read again right before the rename: a link put in place meanwhile is refused.
        .and_then(|()| require_free_or_file(folder, target))
        .and_then(|()| {
            folder
                .rename(&tmp, target)
                .map_err(|error| write_failed(&error))
        });
    if renamed.is_err() {
        let _ = folder.remove_file(&tmp);
        return renamed;
    }
    folder.sync();
    Ok(())
}

/// The relative path split into its folders and its name.
fn split(relative_path: &str) -> (Vec<&str>, &str) {
    let mut parts: Vec<&str> = relative_path.split('/').collect();
    let name = parts.pop().unwrap_or_default();
    (parts, name)
}

/// Everything the blocking part of a restore needs.
struct WriteInput {
    save_path: PathBuf,
    root: BackupsRoot,
    rows: Vec<SnapshotFile>,
    deletes: Vec<String>,
    stop: Arc<AtomicBool>,
    progress: Progress,
    #[cfg(test)]
    before_write: Option<BeforeWrite>,
}

/// What the blocking part did.
#[derive(Debug, Default)]
struct WriteDone {
    written: u64,
    deleted: u64,
    /// Files of the plan that were links when they were to be deleted.
    links: Vec<String>,
}

fn stopped() -> CoreError {
    CoreError::Backup {
        failure: BackupFailure::WriteFailed,
        message: "The restore stopped because the app is closing".to_owned(),
        details: None,
    }
}

/// The blocking part of a restore: steps 5 to 7. See the module documentation.
fn write_all(input: &WriteInput) -> CoreResult<WriteDone> {
    let save_folder = open_or_create_save_folder(&input.save_path)?;
    let store = BlobStore::of(&input.root);
    let mut done = WriteDone::default();
    let mut chain = FolderChain::default();
    for row in &input.rows {
        if input.stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        #[cfg(test)]
        if let Some(hook) = &input.before_write {
            hook(&row.relative_path);
        }
        let (folders, name) = split(&row.relative_path);
        let folder = chain
            .open(&save_folder, &folders, true)
            .map_err(folder_error)?
            .ok_or_else(|| CoreError::from(BackupFailure::WriteFailed))?;
        write_file(folder, name, &store, row)?;
        done.written += 1;
        input.progress.add(1, u64::try_from(row.size).unwrap_or(0));
        input.progress.tick();
    }
    let mut chain = FolderChain::default();
    for path in &input.deletes {
        if input.stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        // Checked again: a delete path comes from the walk, which keeps only valid ones.
        if check_relative_path(path).is_err() {
            continue;
        }
        let (folders, name) = split(path);
        let folder = match chain.open(&save_folder, &folders, false) {
            Ok(Some(folder)) => folder,
            // Gone since the plan.
            Ok(None) => continue,
            // A folder of the path became a link (or no folder): never followed.
            Err(OpenError::Link) => {
                done.links.push(path.clone());
                chain = FolderChain::default();
                continue;
            }
            Err(OpenError::WrongKind) => {
                chain = FolderChain::default();
                continue;
            }
            Err(OpenError::Io(error)) => return Err(write_failed(&error)),
        };
        match folder.remove_file(OsStr::new(name)) {
            Ok(()) => {
                done.deleted += 1;
                folder.sync();
            }
            Err(OpenError::Link) => done.links.push(path.clone()),
            Err(OpenError::WrongKind) => {}
            Err(OpenError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
            Err(OpenError::Io(error)) => return Err(write_failed(&error)),
        }
    }
    Ok(done)
}

/// `error` with the `pre_restore` snapshot named in its details, so that the user can restore
/// it ([ADR 0028] § Restore: a failure half way).
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
fn with_undo(error: CoreError, pre_restore: Option<SnapshotId>) -> CoreError {
    let (failure, message, details) = match error {
        CoreError::Backup {
            failure,
            message,
            details,
        } => (failure, message, details),
        other => {
            tracing::warn!(code = other.code(), "a restore failed half way");
            (
                BackupFailure::WriteFailed,
                BackupFailure::WriteFailed.message().to_owned(),
                None,
            )
        }
    };
    let mut details = match details {
        Some(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    details.insert(
        "pre_restore_snapshot_id".to_owned(),
        pre_restore.map_or(serde_json::Value::Null, |id| {
            serde_json::Value::String(id.to_string())
        }),
    );
    // The fixed text of `unsafe_path` says that nothing was done, which is no longer true.
    let message = if failure == BackupFailure::UnsafePath {
        "A link or an unsafe path was found where none is allowed".to_owned()
    } else {
        message
    };
    let message = if pre_restore.is_some() {
        format!(
            "{message}. The restore stopped half way. The snapshot made before it holds the files as they were"
        )
    } else {
        format!("{message}. The restore stopped half way")
    };
    CoreError::Backup {
        failure,
        message,
        details: Some(serde_json::Value::Object(details)),
    }
}

impl Backups {
    /// The set of games whose restore runs, shared with the launcher.
    #[must_use]
    pub fn restoring(&self) -> &RestoringGames {
        &self.restore.restoring
    }

    /// Sets a function that runs before each file a restore writes, for tests.
    #[cfg(test)]
    pub(crate) fn set_before_write(&self, hook: Option<BeforeWrite>) {
        *self
            .restore
            .before_write
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = hook;
    }

    /// Whether the game runs: a running session in the database, or a session that the tracker
    /// holds and has not written yet.
    async fn game_running(&self, game_id: GameId) -> CoreResult<bool> {
        let unwritten = self
            .restore
            .unwritten
            .lock()
            .iter()
            .any(|session| session.game_id == game_id);
        if unwritten {
            return Ok(true);
        }
        let mut conn = self.pool.acquire().await?;
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM game_session WHERE game_id = ?1 AND ended_at IS NULL)",
        )
        .bind(game_id)
        .fetch_one(&mut *conn)
        .await?)
    }

    async fn refuse_running(&self, game_id: GameId) -> CoreResult<()> {
        if self.game_running(game_id).await? {
            return Err(BackupFailure::GameRunning.into());
        }
        Ok(())
    }

    /// The game's name (deleted or not) and config.
    async fn game_and_config(&self, game_id: GameId) -> CoreResult<(String, BackupConfig)> {
        let mut conn = self.pool.acquire().await?;
        let name: Option<String> = sqlx::query_scalar("SELECT name FROM game WHERE id = ?1")
            .bind(game_id)
            .fetch_optional(&mut *conn)
            .await?;
        let name = name.ok_or_else(|| CoreError::not_found(Entity::Game, game_id))?;
        let config = load_config(&mut conn, game_id)
            .await?
            .ok_or_else(|| CoreError::from(BackupFailure::NoConfig))?;
        Ok((name, config))
    }

    /// Builds the plan ([ADR 0028] § Restore, step 1). See the module documentation.
    ///
    /// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
    async fn plan(&self, snapshot: Snapshot, exact: bool, known: KnownFolders) -> CoreResult<Plan> {
        let (game_name, config) = self.game_and_config(snapshot.game_id).await?;
        let rows: Vec<SnapshotFile> = {
            let mut conn = self.pool.acquire().await?;
            sqlx::query_as(
                "SELECT relative_path, sha256, size, mtime FROM backup_snapshot_file
                 WHERE snapshot_id = ?1 ORDER BY relative_path",
            )
            .bind(snapshot.id)
            .fetch_all(&mut *conn)
            .await?
        };
        check_rows(&rows)?;
        let root = self.root().await?;
        let context = SavePathContext {
            known,
            data_folder: self.data_folder.to_string_lossy().into_owned(),
            backups_root: root.path.to_string_lossy().into_owned(),
        };
        // The stored path: an absolute path always; for an exact restore the full check.
        check_path(&config.save_path, &context, exact)?;
        let scope = config.scope(Platform::NATIVE)?;
        let save_path = PathBuf::from(&config.save_path);
        let data_folder = self.data_folder.clone();
        let root_path = root.path.clone();
        let max_files = self.max_files.load(Ordering::Relaxed);
        let (rows, deletes, links) = blocking(move || {
            let resolved = resolve(&save_path)?;
            if touches_gtt_data(&resolved, &data_folder, &root_path) {
                return Err(rejected(SavePathReason::GttData));
            }
            if !exact {
                return Ok((rows, Vec::new(), Vec::new()));
            }
            let text = resolved
                .to_str()
                .ok_or_else(|| CoreError::from(BackupFailure::UnsafePath))?;
            check_path(text, &resolved_context(&context), true)?;
            let (deletes, links) = find_deletes(&save_path, &scope, &rows, max_files)?;
            Ok((rows, deletes, links))
        })
        .await?;
        let write_bytes = rows
            .iter()
            .map(|row| u64::try_from(row.size).unwrap_or(0))
            .sum();
        Ok(Plan {
            snapshot,
            game_name,
            save_path: config.save_path,
            root,
            rows,
            write_bytes,
            exact,
            deletes,
            links,
        })
    }

    /// `backups_restore_preview`: the counts of a restore and, for an exact restore, the files
    /// it deletes (at most 1000 listed). It decides nothing.
    ///
    /// # Errors
    ///
    /// As [`restore`](Self::restore) before its dialog, but for `backups.game_running` and
    /// `backups.busy`.
    pub async fn restore_preview(
        &self,
        snapshot_id: SnapshotId,
        exact: bool,
    ) -> CoreResult<RestorePreview> {
        let known = blocking(|| Ok(known::from_os())).await?;
        self.restore_preview_with(snapshot_id, exact, known).await
    }

    /// [`restore_preview`](Self::restore_preview) with the known folders given, for tests.
    pub(crate) async fn restore_preview_with(
        &self,
        snapshot_id: SnapshotId,
        exact: bool,
        known: KnownFolders,
    ) -> CoreResult<RestorePreview> {
        let snapshot = self.snapshot_get(snapshot_id).await?;
        let plan = self.plan(snapshot, exact, known).await?;
        Ok(RestorePreview {
            write_count: plan.rows.len() as u64,
            write_bytes: plan.write_bytes,
            delete_count: plan.deletes.len() as u64,
            delete_paths: plan
                .deletes
                .iter()
                .take(MAX_PREVIEW_DELETES)
                .cloned()
                .collect(),
            links_left: plan.links,
        })
    }

    /// `backups_restore`: restores a snapshot into its game's save folder after the native
    /// confirmation ([ADR 0028] § Restore). See the module documentation. Emits
    /// `backup-progress`, and `backups-changed` for the `pre_restore` snapshot.
    ///
    /// # Errors
    ///
    /// - `backups.snapshot_not_found`, `game.not_found`, `backups.no_config`
    /// - `backups.game_running` before the dialog or after it; `backups.busy` while a restore of
    ///   the game waits or runs
    /// - `backups.save_path_rejected` (exact restore, or a save folder in GTT's data),
    ///   `backups.save_path_missing`, `backups.root_unavailable`, `backups.too_many_files`
    /// - `backups.unsafe_path` for a bad stored path or a link in the way, before any write or
    ///   half way
    /// - `backups.blob_corrupt`, `backups.write_failed`
    ///
    /// A failure after the `pre_restore` snapshot has `pre_restore_snapshot_id` in its details.
    ///
    /// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
    pub async fn restore<C: BackupConfirmer>(
        &self,
        snapshot_id: SnapshotId,
        exact: bool,
        confirmer: &C,
    ) -> CoreResult<RestoreOutcome> {
        let known = blocking(|| Ok(known::from_os())).await?;
        self.restore_with(snapshot_id, exact, confirmer, known)
            .await
    }

    /// [`restore`](Self::restore) with the known folders given, for tests.
    pub(crate) async fn restore_with<C: BackupConfirmer>(
        &self,
        snapshot_id: SnapshotId,
        exact: bool,
        confirmer: &C,
        known: KnownFolders,
    ) -> CoreResult<RestoreOutcome> {
        let snapshot = self.snapshot_get(snapshot_id).await?;
        let game_id = snapshot.game_id;
        self.game_and_config(game_id).await?;
        self.refuse_running(game_id).await?;
        let key = OperationKey::game(game_id, OperationKind::Restore);
        let Acquired::Run(guard) = self.lock.acquire(key, Admission::Refuse).await? else {
            // `Refuse` never joins.
            return Err(BackupFailure::Busy.into());
        };
        let _mark = self.restore.restoring.mark(game_id);
        // Again under the lock: the game may have started while this waited.
        self.refuse_running(game_id).await?;
        let plan = self.plan(snapshot, exact, known).await?;

        let request = restore_confirm_request(&plan.confirm_info(), &TimeZone::system());
        if confirmer.confirm(&request).await != Confirmation::Approved {
            return Ok(RestoreOutcome::Declined);
        }
        self.refuse_running(game_id).await?;
        let pre_restore = self
            .snapshot_pre_restore(&guard, game_id)
            .await?
            .map(|created| created.snapshot.id);
        let undo = |error| with_undo(error, pre_restore);
        check_rows(&plan.rows).map_err(undo)?;

        // Only the files that the `pre_restore` snapshot holds are deleted.
        let held: HashSet<String> = match pre_restore {
            Some(id) => {
                let mut conn = self.pool.acquire().await.map_err(|e| undo(e.into()))?;
                sqlx::query_scalar::<_, String>(
                    "SELECT relative_path FROM backup_snapshot_file WHERE snapshot_id = ?1",
                )
                .bind(id)
                .fetch_all(&mut *conn)
                .await
                .map_err(|e| undo(e.into()))?
                .into_iter()
                .collect()
            }
            None => HashSet::new(),
        };
        let (deletes, not_deleted): (Vec<String>, Vec<String>) = plan
            .deletes
            .into_iter()
            .partition(|path| held.contains(path));

        let progress = Progress::new(self.events.clone(), Some(game_id), BackupOperation::Restore);
        progress.set_totals(plan.rows.len() as u64, plan.write_bytes);
        let input = WriteInput {
            save_path: PathBuf::from(&plan.save_path),
            root: plan.root,
            rows: plan.rows,
            deletes,
            stop: Arc::clone(&self.stop),
            progress: progress.clone(),
            #[cfg(test)]
            before_write: self
                .restore
                .before_write
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        };
        let result = blocking(move || Ok(write_all(&input))).await;
        progress.finish();
        let done = result.and_then(|done| done).map_err(undo)?;
        let mut links_left = plan.links;
        for link in done.links {
            if !links_left.contains(&link) {
                links_left.push(link);
            }
        }
        tracing::info!(
            %game_id,
            written = done.written,
            deleted = done.deleted,
            links = links_left.len(),
            exact,
            "snapshot restored"
        );
        // The pre-restore snapshot is a new snapshot: apply the game's retention now, as after
        // any snapshot (ADR 0029). Not before the write: retention could then delete the snapshot
        // that is being restored, and GC its blobs.
        if pre_restore.is_some() {
            self.retention_after_snapshot(&guard, game_id).await;
        }
        drop(guard);
        Ok(RestoreOutcome::Restored(RestoreSummary {
            files_written: done.written,
            files_deleted: done.deleted,
            links_left,
            not_deleted,
            pre_restore_snapshot_id: pre_restore,
        }))
    }
}
