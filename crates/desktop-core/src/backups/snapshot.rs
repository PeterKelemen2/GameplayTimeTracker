//! Creating, listing and deleting snapshots ([ADR 0028] § Creating a snapshot, § Triggers,
//! § Deleting a snapshot).
//!
//! A snapshot runs under the root lock ([`super::lock`]), in these steps:
//!
//! 1. **Checks** (async): the config, the root, the scope of the globs, and the hash cache (the
//!    files of the game's newest snapshot).
//! 2. **Capture** (blocking): the save folder check, the walk ([`super::walk`]), then hashing
//!    and copying on the worker pool ([`super::workers`]) into the blob store
//!    ([`super::blobs`]).
//! 3. **Rows** (async): one transaction inserts the new blobs, the snapshot and its files.
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};

use super::blobs::{self, BlobStore, CopyError, Written};
use super::config::GlobScope;
use super::confirm::{BackupConfirmer, SnapshotDeleteInfo, delete_confirm_request};
use super::folder::{self, Folder, OpenError};
use super::lock::{Acquired, Admission, OperationGuard, OperationKey, OperationKind};
use super::progress::Progress;
use super::root::BackupsRoot;
use super::save_path::{self, SavePathContext, SavePathError};
use super::walk::{self, Skipped, SnapshotSkipReason, SnapshotSkippedFile, Walk, WalkedFile};
use super::{BackupConfig, BackupFailure, Backups, blocking, load_config, rejected};
use crate::db;
use crate::error::{CoreError, CoreResult, Entity};
use crate::events::{BackupOperation, SessionEnded};
use crate::games::validate::{self, Platform};
use crate::ids::{GameId, SessionId, SnapshotId};
use crate::launcher::Confirmation;
use crate::model::Timestamp;

/// The longest note of a manual snapshot, in characters.
pub const MAX_NOTE_CHARS: usize = 200;

/// The most files that `backups_snapshot_files` returns at once.
pub const FILES_PAGE: i64 = 500;

/// What made a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotTrigger {
    /// After a session, when the game's config has `auto_enabled`.
    Auto,
    /// `backups_snapshot_create`.
    Manual,
    /// Before a restore writes: the undo of the restore.
    PreRestore,
}

impl SnapshotTrigger {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
            Self::PreRestore => "pre_restore",
        }
    }

    pub(crate) fn parse(text: &str) -> Self {
        match text {
            "auto" => Self::Auto,
            "pre_restore" => Self::PreRestore,
            // The CHECK constraint allows only these three.
            _ => Self::Manual,
        }
    }
}

/// A row of `backup_snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct Snapshot {
    pub id: SnapshotId,
    pub game_id: GameId,
    pub trigger: SnapshotTrigger,
    pub created_at: Timestamp,
    /// Manual snapshots only.
    pub note: Option<String>,
    pub file_count: i64,
    pub total_size: i64,
    /// Files the walk skipped.
    pub skipped_count: i64,
    /// The session that triggered an auto snapshot, while it exists.
    pub session_id: Option<SessionId>,
}

/// `backups_snapshot_create`: the snapshot, and the first 100 files it skipped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SnapshotCreated {
    pub snapshot: Snapshot,
    pub skipped: Vec<SnapshotSkippedFile>,
}

/// A row of `backup_snapshot_file`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type, sqlx::FromRow)]
pub struct SnapshotFile {
    /// `/`-separated.
    pub relative_path: String,
    pub sha256: String,
    pub size: i64,
    /// Epoch milliseconds.
    pub mtime: i64,
}

/// What `backups_snapshot_delete` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotDeleteOutcome {
    Deleted,
    /// The user declined, or the dialog could not open. Nothing was deleted.
    Declined,
}

#[derive(sqlx::FromRow)]
struct SnapshotRow {
    id: SnapshotId,
    game_id: GameId,
    trigger: String,
    created_at: i64,
    note: Option<String>,
    file_count: i64,
    total_size: i64,
    skipped_count: i64,
    session_id: Option<SessionId>,
}

impl From<SnapshotRow> for Snapshot {
    fn from(row: SnapshotRow) -> Self {
        Self {
            id: row.id,
            game_id: row.game_id,
            trigger: SnapshotTrigger::parse(&row.trigger),
            created_at: row.created_at,
            note: row.note,
            file_count: row.file_count,
            total_size: row.total_size,
            skipped_count: row.skipped_count,
            session_id: row.session_id,
        }
    }
}

/// The columns of [`SnapshotRow`]. A macro, so that `concat!` can build the query as a
/// `&'static str`.
macro_rules! snapshot_columns {
    () => {
        "id, game_id, trigger, created_at, note, file_count, total_size, skipped_count, session_id"
    };
}

/// A note as stored: trimmed, `None` when empty; 1 to 200 characters with the name checks of
/// `games_update`.
fn check_note(note: Option<String>) -> CoreResult<Option<String>> {
    match note.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(text) => validate::name("note", text, MAX_NOTE_CHARS).map(Some),
    }
}

/// What a snapshot request asks for.
#[derive(Debug, Clone)]
struct Request {
    game_id: GameId,
    trigger: SnapshotTrigger,
    note: Option<String>,
    session_id: Option<SessionId>,
}

/// The hash cache: the files of the game's newest snapshot, by relative path.
#[derive(Debug, Default)]
struct HashCache {
    files: HashMap<String, (String, i64, i64)>,
}

impl HashCache {
    fn hash_of(&self, file: &WalkedFile) -> Option<&str> {
        let size = i64::try_from(file.size).ok()?;
        self.files
            .get(&file.relative_path)
            .filter(|(_, cached_size, mtime)| *cached_size == size && *mtime == file.mtime)
            .map(|(sha, _, _)| sha.as_str())
    }

    /// Whether `rows` has the same `(relative_path, sha256)` set as the cached snapshot.
    fn same_files(&self, rows: &[SnapshotFile]) -> bool {
        rows.len() == self.files.len()
            && rows.iter().all(|row| {
                self.files
                    .get(&row.relative_path)
                    .is_some_and(|(sha, _, _)| *sha == row.sha256)
            })
    }
}

/// The game's newest snapshot, or `None`.
async fn newest_snapshot(
    conn: &mut SqliteConnection,
    game_id: GameId,
) -> CoreResult<Option<SnapshotId>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM backup_snapshot WHERE game_id = ?1
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(game_id)
    .fetch_optional(conn)
    .await?)
}

async fn load_cache(conn: &mut SqliteConnection, game_id: GameId) -> CoreResult<HashCache> {
    let Some(newest) = newest_snapshot(conn, game_id).await? else {
        return Ok(HashCache::default());
    };
    let rows: Vec<SnapshotFile> = sqlx::query_as(
        "SELECT relative_path, sha256, size, mtime FROM backup_snapshot_file WHERE snapshot_id = ?1",
    )
    .bind(newest)
    .fetch_all(conn)
    .await?;
    Ok(HashCache {
        files: rows
            .into_iter()
            .map(|row| (row.relative_path, (row.sha256, row.size, row.mtime)))
            .collect(),
    })
}

/// Everything the blocking part of a snapshot needs.
struct CaptureInput {
    save_path: PathBuf,
    data_folder: PathBuf,
    root: BackupsRoot,
    scope: GlobScope,
    cache: Arc<HashCache>,
    max_files: usize,
    stop: Arc<AtomicBool>,
    progress: Progress,
    pool: SqlitePool,
    runtime: tokio::runtime::Handle,
}

/// What the blocking part found.
struct Captured {
    rows: Vec<SnapshotFile>,
    /// The blobs this snapshot wrote, with their sizes.
    new_blobs: HashMap<String, i64>,
    skipped: Skipped,
}

/// What happened to one file.
enum Outcome {
    Kept {
        row: SnapshotFile,
        new_blob: Option<i64>,
    },
    Skipped(SnapshotSkipReason),
}

fn stopped() -> CoreError {
    CoreError::Internal {
        detail: "the snapshot stopped: the core is shutting down".to_owned(),
    }
}

/// Checks the save folder ([ADR 0028] § Creating a snapshot, step 1) and opens it: the folder is
/// no link, and the full save path check passes on its text and on its resolved form (every link
/// in its parents resolved), against the known folders of this machine in the same form.
/// Blocking.
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
fn open_save_folder(save_path: &Path, data_folder: &Path, root: &Path) -> CoreResult<Folder> {
    let missing = || CoreError::from(BackupFailure::SavePathMissing);
    let metadata = std::fs::symlink_metadata(save_path).map_err(|_| missing())?;
    if crate::legacy::files::is_link(&metadata) {
        return Err(BackupFailure::UnsafePath.into());
    }
    if !metadata.is_dir() {
        return Err(missing());
    }
    let text = save_path
        .to_str()
        .ok_or_else(|| CoreError::from(BackupFailure::UnsafePath))?;
    let context = SavePathContext::new(
        super::known::from_os(),
        data_folder.to_string_lossy().into_owned(),
        root.to_string_lossy().into_owned(),
    )
    .with_resolved();
    match save_path::check_save_path_on_disk(text, &context) {
        Ok(()) => {}
        Err(SavePathError::Invalid) => return Err(BackupFailure::UnsafePath.into()),
        Err(SavePathError::Rejected(reason)) => return Err(rejected(reason)),
    }
    match Folder::open_path(save_path) {
        Ok(folder) => Ok(folder),
        Err(OpenError::Link) => Err(BackupFailure::UnsafePath.into()),
        Err(OpenError::WrongKind | OpenError::Io(_)) => Err(missing()),
    }
}

/// The open folders of one worker, from the save folder down to the folder of its last file.
/// Files come in walk order, so most files reuse the folders of the one before.
#[derive(Default)]
struct FolderCache {
    stack: Vec<(usize, Folder)>,
}

impl FolderCache {
    fn open_file(
        &mut self,
        root: &Folder,
        walk: &Walk,
        file: &WalkedFile,
    ) -> Result<File, OpenError> {
        let chain = walk.chain(file.folder);
        let keep = self
            .stack
            .iter()
            .zip(&chain)
            .take_while(|((open, _), wanted)| open == *wanted)
            .count();
        self.stack.truncate(keep);
        for &index in &chain[keep..] {
            let parent = self.stack.last().map_or(root, |(_, folder)| folder);
            let sub = parent.open_folder(&walk.folders[index].name)?;
            self.stack.push((index, sub));
        }
        let parent = self.stack.last().map_or(root, |(_, folder)| folder);
        parent.open_file(&file.name)
    }
}

/// The blocking part of a snapshot. See the module documentation.
fn capture(input: &CaptureInput) -> CoreResult<Captured> {
    let save_folder = open_save_folder(&input.save_path, &input.data_folder, &input.root.path)?;
    let walk = walk::walk(&save_folder, &input.scope, input.max_files)?;
    let total_bytes = walk.files.iter().map(|file| file.size).sum();
    input
        .progress
        .set_totals(walk.files.len() as u64, total_bytes);
    let store = BlobStore::prepare(&input.root)?;
    // Hashes stored during this snapshot, so that a second file of the same content is not
    // copied again.
    let stored: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
    let outcomes = super::workers::run(
        walk.files.len(),
        FolderCache::default,
        |folders, index| {
            let file = &walk.files[index];
            let outcome = capture_file(input, &store, &stored, &save_folder, &walk, folders, file);
            input.progress.add(1, file.size);
            outcome
        },
        || input.progress.tick(),
    )?;
    let mut captured = Captured {
        rows: Vec::with_capacity(outcomes.len()),
        new_blobs: HashMap::new(),
        skipped: walk.skipped,
    };
    for (outcome, file) in outcomes.into_iter().zip(&walk.files) {
        match outcome {
            Outcome::Kept { row, new_blob } => {
                if let Some(size) = new_blob {
                    captured.new_blobs.insert(row.sha256.clone(), size);
                }
                captured.rows.push(row);
            }
            Outcome::Skipped(reason) => {
                captured.skipped.add(file.relative_path.clone(), reason);
            }
        }
    }
    if captured.rows.is_empty() {
        return Err(BackupFailure::NothingToBackUp.into());
    }
    Ok(captured)
}

/// Hashes one file, or reuses its cached hash, and copies it into the store when its blob is
/// missing ([ADR 0028] § Creating a snapshot, steps 3 and 4).
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
#[allow(clippy::too_many_arguments)]
fn capture_file(
    input: &CaptureInput,
    store: &BlobStore,
    stored: &Mutex<HashSet<String>>,
    save_folder: &Folder,
    walk: &Walk,
    folders: &mut FolderCache,
    file: &WalkedFile,
) -> CoreResult<Outcome> {
    if input.stop.load(Ordering::Relaxed) {
        return Err(stopped());
    }
    let size = |bytes: u64| i64::try_from(bytes).unwrap_or(i64::MAX);
    if let Some(sha256) = input.cache.hash_of(file) {
        return Ok(Outcome::Kept {
            row: SnapshotFile {
                relative_path: file.relative_path.clone(),
                sha256: sha256.to_owned(),
                size: size(file.size),
                mtime: file.mtime,
            },
            new_blob: None,
        });
    }
    let mut source = match folders.open_file(save_folder, walk, file) {
        Ok(source) => source,
        Err(OpenError::Link) => return Ok(Outcome::Skipped(SnapshotSkipReason::Link)),
        Err(OpenError::WrongKind) => return Ok(Outcome::Skipped(SnapshotSkipReason::Special)),
        Err(OpenError::Io(error)) => {
            tracing::debug!(%error, "cannot open a file of a save folder");
            return Ok(Outcome::Skipped(SnapshotSkipReason::Unreadable));
        }
    };
    let unreadable = |error: &std::io::Error| {
        tracing::debug!(%error, "cannot read a file of a save folder");
        Ok(Outcome::Skipped(SnapshotSkipReason::Unreadable))
    };
    let (mut sha256, mut bytes) = match blobs::hash_reader(&source, &input.stop) {
        Ok(hashed) => hashed,
        Err(CopyError::Read(error) | CopyError::Write(error)) => return unreadable(&error),
        Err(CopyError::Stopped) => return Err(stopped()),
    };
    let known = |sha256: &str| -> CoreResult<bool> {
        if stored
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(sha256)
        {
            return Ok(true);
        }
        let pool = input.pool.clone();
        let sha256 = sha256.to_owned();
        let found: Option<i64> = input.runtime.block_on(async move {
            sqlx::query_scalar("SELECT 1 FROM backup_blob WHERE sha256 = ?1")
                .bind(sha256)
                .fetch_optional(&pool)
                .await
        })?;
        Ok(found.is_some())
    };
    let mut new_blob = None;
    if !known(&sha256)? {
        // The copy must hash to the hash just read. When it does not, the file changed: it is
        // copied once more, and must then hash as the first copy did.
        let mut attempts = 0;
        loop {
            attempts += 1;
            if let Err(error) = source.seek(SeekFrom::Start(0)) {
                return unreadable(&error);
            }
            match store.write(&sha256, &source, &input.stop) {
                Ok(Written::Stored { size: copied }) => {
                    bytes = copied;
                    break;
                }
                Ok(Written::Mismatch { actual, .. }) if attempts < 2 => sha256 = actual,
                Ok(Written::Mismatch { .. }) => return Err(BackupFailure::FileChanged.into()),
                Err(CopyError::Read(error)) => return unreadable(&error),
                Err(CopyError::Write(error)) => {
                    tracing::warn!(%error, "cannot write a blob");
                    return Err(BackupFailure::WriteFailed.into());
                }
                Err(CopyError::Stopped) => return Err(stopped()),
            }
        }
        stored
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(sha256.clone());
        new_blob = Some(size(bytes));
    }
    // The time of the content that was read: the walk's, unless the file changed since.
    let mtime = source
        .metadata()
        .map_or(file.mtime, |metadata| folder::mtime_ms(&metadata));
    Ok(Outcome::Kept {
        row: SnapshotFile {
            relative_path: file.relative_path.clone(),
            sha256,
            size: size(bytes),
            mtime,
        },
        new_blob,
    })
}

/// Inserts the blobs, the snapshot and its files in one transaction.
async fn insert_snapshot(
    pool: &SqlitePool,
    request: &Request,
    captured: &Captured,
) -> CoreResult<Snapshot> {
    let now = db::now();
    let snapshot = Snapshot {
        id: SnapshotId::generate(),
        game_id: request.game_id,
        trigger: request.trigger,
        created_at: now,
        note: request.note.clone(),
        file_count: i64::try_from(captured.rows.len()).unwrap_or(i64::MAX),
        total_size: captured
            .rows
            .iter()
            .fold(0_i64, |total, row| total.saturating_add(row.size)),
        skipped_count: i64::try_from(captured.skipped.count).unwrap_or(i64::MAX),
        session_id: None,
    };
    crate::games::write_tx(pool, async |conn: &mut SqliteConnection| {
        let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM game WHERE id = ?1")
            .bind(request.game_id)
            .fetch_optional(&mut *conn)
            .await?;
        if exists.is_none() {
            return Err(CoreError::not_found(Entity::Game, request.game_id));
        }
        for (sha256, size) in &captured.new_blobs {
            sqlx::query(
                "INSERT INTO backup_blob (sha256, size, created_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (sha256) DO NOTHING",
            )
            .bind(sha256)
            .bind(size)
            .bind(now)
            .execute(&mut *conn)
            .await?;
        }
        // The session may have been deleted since it ended.
        sqlx::query(
            "INSERT INTO backup_snapshot (id, game_id, session_id, trigger, note, file_count,
                 total_size, skipped_count, created_at)
             VALUES (?1, ?2, (SELECT id FROM game_session WHERE id = ?3), ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .bind(snapshot.id)
        .bind(snapshot.game_id)
        .bind(request.session_id)
        .bind(snapshot.trigger.as_str())
        .bind(&snapshot.note)
        .bind(snapshot.file_count)
        .bind(snapshot.total_size)
        .bind(snapshot.skipped_count)
        .bind(snapshot.created_at)
        .execute(&mut *conn)
        .await?;
        for row in &captured.rows {
            sqlx::query(
                "INSERT INTO backup_snapshot_file (snapshot_id, relative_path, sha256, size, mtime)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .bind(snapshot.id)
            .bind(&row.relative_path)
            .bind(&row.sha256)
            .bind(row.size)
            .bind(row.mtime)
            .execute(&mut *conn)
            .await?;
        }
        let session_id: Option<SessionId> =
            sqlx::query_scalar("SELECT session_id FROM backup_snapshot WHERE id = ?1")
                .bind(snapshot.id)
                .fetch_one(&mut *conn)
                .await?;
        Ok(Snapshot {
            session_id,
            ..snapshot.clone()
        })
    })
    .await
}

/// Fails with `game.not_found` unless the game exists, deleted or not.
async fn require_any_game(conn: &mut SqliteConnection, id: GameId) -> CoreResult<()> {
    let found: Option<i64> = sqlx::query_scalar("SELECT 1 FROM game WHERE id = ?1")
        .bind(id)
        .fetch_optional(conn)
        .await?;
    found
        .map(|_| ())
        .ok_or_else(|| CoreError::not_found(Entity::Game, id))
}

/// Whether the game exists and is not deleted.
async fn is_live_game(conn: &mut SqliteConnection, id: GameId) -> CoreResult<bool> {
    let found: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM game WHERE id = ?1 AND is_deleted = 0")
            .bind(id)
            .fetch_optional(conn)
            .await?;
    Ok(found.is_some())
}

impl Backups {
    /// `backups_snapshot_create`: a manual snapshot of the game's save folder, always created
    /// (also when nothing changed). Emits `backup-progress` and `backups-changed`.
    ///
    /// # Errors
    ///
    /// - `validation.invalid` (field `note`) for a note of more than 200 characters or with
    ///   control or text-direction characters
    /// - `game.not_found` for an unknown or soft-deleted game
    /// - `backups.busy` while a snapshot of the game waits or runs
    /// - `backups.no_config`, `backups.save_path_missing`, `backups.save_path_rejected`,
    ///   `backups.unsafe_path`, `backups.root_unavailable`, `backups.too_many_files`,
    ///   `backups.nothing_to_back_up`, `backups.file_changed`, `backups.write_failed`
    pub async fn snapshot_create(
        &self,
        game_id: GameId,
        note: Option<String>,
    ) -> CoreResult<SnapshotCreated> {
        let note = check_note(note)?;
        {
            let mut conn = self.pool.acquire().await?;
            super::require_game(&mut conn, game_id).await?;
        }
        let key = OperationKey::game(game_id, OperationKind::Snapshot);
        let Acquired::Run(guard) = self.lock.acquire(key, Admission::Refuse).await? else {
            // `Refuse` never joins.
            return Err(BackupFailure::Busy.into());
        };
        let request = Request {
            game_id,
            trigger: SnapshotTrigger::Manual,
            note,
            session_id: None,
        };
        let created = self.create_locked(&guard, request).await?;
        created.ok_or_else(|| CoreError::Internal {
            detail: "a manual snapshot was not created".to_owned(),
        })
    }

    /// The `pre_restore` snapshot, for a restore that holds the root lock (`guard`). Returns
    /// `None` when the save folder does not exist or holds no file in the scope: there is
    /// nothing to undo. A soft-deleted game's snapshot can be restored, so it gets one too.
    ///
    /// # Errors
    ///
    /// As [`snapshot_create`](Self::snapshot_create), but for `backups.save_path_missing` and
    /// `backups.nothing_to_back_up`.
    pub(crate) async fn snapshot_pre_restore(
        &self,
        guard: &OperationGuard,
        game_id: GameId,
    ) -> CoreResult<Option<SnapshotCreated>> {
        let request = Request {
            game_id,
            trigger: SnapshotTrigger::PreRestore,
            note: None,
            session_id: None,
        };
        match self.create_locked(guard, request).await {
            Err(CoreError::Backup {
                failure: BackupFailure::SavePathMissing | BackupFailure::NothingToBackUp,
                ..
            }) => Ok(None),
            other => other,
        }
    }

    /// The auto snapshot after `ended` ([ADR 0028] § Triggers): when the game is not deleted,
    /// has a config with `auto_enabled`, and the session lasted at least
    /// `min_session_minutes`. Joins an auto snapshot of the game that already waits. Returns
    /// the snapshot, or `None` when none was due, or it was the same as the newest one.
    ///
    /// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
    pub(crate) async fn snapshot_after_session(
        &self,
        ended: &SessionEnded,
    ) -> CoreResult<Option<SnapshotCreated>> {
        let game_id = ended.game_id;
        if !self.auto_due(ended).await? {
            return Ok(None);
        }
        let key = OperationKey::game(game_id, OperationKind::Snapshot);
        let Acquired::Run(guard) = self.lock.acquire(key, Admission::Join).await? else {
            return Ok(None);
        };
        // Read again under the lock: the config may have changed while this waited.
        if !self.auto_due(ended).await? {
            return Ok(None);
        }
        let request = Request {
            game_id,
            trigger: SnapshotTrigger::Auto,
            note: None,
            session_id: Some(ended.session_id),
        };
        self.create_locked(&guard, request).await
    }

    async fn auto_due(&self, ended: &SessionEnded) -> CoreResult<bool> {
        let mut conn = self.pool.acquire().await?;
        if !is_live_game(&mut conn, ended.game_id).await? {
            return Ok(false);
        }
        let Some(config) = load_config(&mut conn, ended.game_id).await? else {
            return Ok(false);
        };
        let length_ms = ended.ended_at.saturating_sub(ended.started_at);
        Ok(config.auto_enabled && length_ms >= config.min_session_minutes.saturating_mul(60_000))
    }

    /// Makes a snapshot under the root lock. Returns `None` for an auto snapshot that is the
    /// same as the game's newest one. Always sends the last `backup-progress` event.
    async fn create_locked(
        &self,
        guard: &OperationGuard,
        request: Request,
    ) -> CoreResult<Option<SnapshotCreated>> {
        let progress = Progress::new(
            self.events.clone(),
            Some(request.game_id),
            BackupOperation::Snapshot,
        );
        let result = self.create_with(&request, &progress).await;
        progress.finish();
        let created = result?;
        if created.is_some() {
            self.emit_changed(request.game_id);
            // A pre-restore snapshot leaves retention to the restore, which may still read the
            // blobs of the snapshot it restores.
            if request.trigger != SnapshotTrigger::PreRestore {
                self.retention_after_snapshot(guard, request.game_id).await;
            }
        }
        Ok(created)
    }

    async fn create_with(
        &self,
        request: &Request,
        progress: &Progress,
    ) -> CoreResult<Option<SnapshotCreated>> {
        let (config, cache): (BackupConfig, HashCache) = {
            let mut conn = self.pool.acquire().await?;
            require_any_game(&mut conn, request.game_id).await?;
            let config = load_config(&mut conn, request.game_id)
                .await?
                .ok_or_else(|| CoreError::from(BackupFailure::NoConfig))?;
            let cache = load_cache(&mut conn, request.game_id).await?;
            (config, cache)
        };
        let root = self.root().await?;
        let input = CaptureInput {
            save_path: PathBuf::from(&config.save_path),
            data_folder: self.data_folder.clone(),
            root,
            scope: config.scope(Platform::NATIVE)?,
            cache: Arc::new(cache),
            max_files: self.max_files.load(Ordering::Relaxed),
            stop: Arc::clone(&self.stop),
            progress: progress.clone(),
            pool: self.pool.clone(),
            runtime: tokio::runtime::Handle::current(),
        };
        let (captured, input) = blocking(move || {
            let captured = capture(&input);
            Ok((captured, input))
        })
        .await?;
        let captured = captured?;
        if request.trigger == SnapshotTrigger::Auto && input.cache.same_files(&captured.rows) {
            tracing::info!(game_id = %request.game_id, "the saves did not change; no auto snapshot");
            return Ok(None);
        }
        #[cfg(test)]
        self.pause_before_insert().await;
        let snapshot = insert_snapshot(&self.pool, request, &captured).await?;
        tracing::info!(
            game_id = %request.game_id,
            trigger = request.trigger.as_str(),
            files = snapshot.file_count,
            skipped = snapshot.skipped_count,
            new_blobs = captured.new_blobs.len(),
            "snapshot created"
        );
        Ok(Some(SnapshotCreated {
            snapshot,
            skipped: captured.skipped.listed,
        }))
    }

    /// `backups_snapshots_list`: the game's snapshots, newest first. A soft-deleted game's
    /// snapshots are listed too.
    ///
    /// # Errors
    ///
    /// `game.not_found`; `internal.database`.
    pub async fn snapshots_list(&self, game_id: GameId) -> CoreResult<Vec<Snapshot>> {
        let mut conn = self.pool.acquire().await?;
        require_any_game(&mut conn, game_id).await?;
        let rows: Vec<SnapshotRow> = sqlx::query_as(concat!(
            "SELECT ",
            snapshot_columns!(),
            " FROM backup_snapshot WHERE game_id = ?1 ORDER BY created_at DESC, id DESC"
        ))
        .bind(game_id)
        .fetch_all(&mut *conn)
        .await?;
        Ok(rows.into_iter().map(Snapshot::from).collect())
    }

    /// A snapshot, or `backups.snapshot_not_found`.
    pub(crate) async fn snapshot_get(&self, id: SnapshotId) -> CoreResult<Snapshot> {
        let mut conn = self.pool.acquire().await?;
        let row: Option<SnapshotRow> = sqlx::query_as(concat!(
            "SELECT ",
            snapshot_columns!(),
            " FROM backup_snapshot WHERE id = ?1"
        ))
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
        row.map(Snapshot::from)
            .ok_or_else(|| BackupFailure::SnapshotNotFound.into())
    }

    /// `backups_snapshot_files`: at most 500 files of the snapshot in `relative_path` order
    /// (byte order), after `after` when it is given.
    ///
    /// # Errors
    ///
    /// `backups.snapshot_not_found`; `internal.database`.
    pub async fn snapshot_files(
        &self,
        snapshot_id: SnapshotId,
        after: Option<String>,
    ) -> CoreResult<Vec<SnapshotFile>> {
        self.snapshot_get(snapshot_id).await?;
        let mut conn = self.pool.acquire().await?;
        Ok(sqlx::query_as(
            "SELECT relative_path, sha256, size, mtime FROM backup_snapshot_file
             WHERE snapshot_id = ?1 AND (?2 IS NULL OR relative_path > ?2)
             ORDER BY relative_path LIMIT ?3",
        )
        .bind(snapshot_id)
        .bind(after)
        .bind(FILES_PAGE)
        .fetch_all(&mut *conn)
        .await?)
    }

    /// `backups_snapshot_delete`: deletes a snapshot of any trigger after the native
    /// confirmation ([ADR 0028] § Deleting a snapshot). Its blobs go with the next garbage
    /// collection. Emits `backups-changed`.
    ///
    /// # Errors
    ///
    /// `backups.snapshot_not_found`; `internal.database`.
    ///
    /// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
    pub async fn snapshot_delete<C: BackupConfirmer>(
        &self,
        id: SnapshotId,
        confirmer: &C,
    ) -> CoreResult<SnapshotDeleteOutcome> {
        let snapshot = self.snapshot_get(id).await?;
        let game_name: String = {
            let mut conn = self.pool.acquire().await?;
            sqlx::query_scalar("SELECT name FROM game WHERE id = ?1")
                .bind(snapshot.game_id)
                .fetch_one(&mut *conn)
                .await?
        };
        let info = SnapshotDeleteInfo {
            game_name,
            trigger: snapshot.trigger,
            created_at: snapshot.created_at,
            file_count: snapshot.file_count,
        };
        let request = delete_confirm_request(&info, &TimeZone::system());
        if confirmer.confirm(&request).await != Confirmation::Approved {
            return Ok(SnapshotDeleteOutcome::Declined);
        }
        self.snapshot_delete_unconfirmed(id).await?;
        // GC step 1 (ADR 0029) waits for the root lock in the background, so the delete does
        // not wait for a snapshot that runs.
        let backups = self.clone();
        tokio::spawn(async move { backups.gc_db().await });
        Ok(SnapshotDeleteOutcome::Deleted)
    }

    /// Deletes a snapshot without asking: for retention, and after a confirmation. Emits
    /// `backups-changed`.
    ///
    /// # Errors
    ///
    /// `backups.snapshot_not_found`; `internal.database`.
    pub(crate) async fn snapshot_delete_unconfirmed(&self, id: SnapshotId) -> CoreResult<()> {
        let game_id = crate::games::write_tx(&self.pool, async |conn: &mut SqliteConnection| {
            let game_id: Option<GameId> =
                sqlx::query_scalar("SELECT game_id FROM backup_snapshot WHERE id = ?1")
                    .bind(id)
                    .fetch_optional(&mut *conn)
                    .await?;
            let game_id =
                game_id.ok_or_else(|| CoreError::from(BackupFailure::SnapshotNotFound))?;
            sqlx::query("DELETE FROM backup_snapshot WHERE id = ?1")
                .bind(id)
                .execute(&mut *conn)
                .await?;
            Ok(game_id)
        })
        .await?;
        tracing::info!(%game_id, "snapshot deleted");
        self.emit_changed(game_id);
        Ok(())
    }
}
