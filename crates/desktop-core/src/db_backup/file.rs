//! The file steps of a backup ([ADR 0026] § Making a copy). All of them block: the service runs
//! them on the blocking thread pool.
//!
//! On Windows, files in `%APPDATA%` inherit the user's private ACL, so no step changes
//! permissions there. The temporary file is still created with `CREATE_NEW` (`create_new`), which
//! refuses any existing name, a link too. The folder is not `fsync`ed: Windows cannot open a
//! folder as a file without extra flags, and NTFS journals its metadata.
//!
//! [ADR 0026]: ../../docs/decisions/0026-database-backup.md

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use super::name::{self, Kind};

/// The first 16 bytes of every SQLite database file.
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// How many names a backup tries when its time is taken (`…Z-2.db`, `…Z-3.db`, …).
const MAX_COUNTER: u32 = 100;

fn refused(reason: &'static str) -> std::io::Error {
    std::io::Error::new(ErrorKind::PermissionDenied, reason)
}

/// Creates the backup folder if needed, and checks it: a real folder (not a link), and on Unix
/// owned by this user with mode `0700`. An existing folder with group or other bits is set to
/// `0700`, because only GTT writes in it.
pub(crate) fn prepare_folder(folder: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)?;

    let metadata = std::fs::symlink_metadata(folder)?;
    if metadata.file_type().is_symlink() {
        return Err(refused("the backup folder is a link"));
    }
    if !metadata.is_dir() {
        return Err(refused("the backup folder is not a folder"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != crate::secrets::file::effective_uid() {
            return Err(refused("the backup folder belongs to another user"));
        }
        if metadata.mode() & 0o077 != 0 {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// Deletes the temporary files (`.tmp-*.db`) that a run which died left in `folder`. Only regular
/// files: links and folders with such a name stay. Returns how many were deleted.
pub(crate) fn remove_stale_temps(folder: &Path) -> std::io::Result<usize> {
    let mut removed = 0;
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let Some(file_name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name::is_temp_name(&file_name) {
            continue;
        }
        // `DirEntry::file_type` does not follow links.
        if !entry.file_type()?.is_file() {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => removed += 1,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(removed)
}

/// Creates `path` empty, for writing, in one `open`: on Unix `O_CREAT | O_EXCL | O_NOFOLLOW |
/// O_CLOEXEC` with mode `0600`; on Windows `CREATE_NEW`. Fails if anything, a link too, exists at
/// `path`.
pub(crate) fn create_private(path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        crate::secrets::file::create_private(path)
    }
    #[cfg(not(unix))]
    {
        OpenOptions::new().write(true).create_new(true).open(path)
    }
}

/// A new, empty temporary file in `folder` (`.tmp-<random>.db`), from [`create_private`]. A
/// taken name is skipped, never opened.
pub(crate) fn create_temp(folder: &Path) -> std::io::Result<PathBuf> {
    let mut last = None;
    for _ in 0..8 {
        let path = folder.join(name::temp_name(&uuid::Uuid::new_v4().simple().to_string()));
        match create_private(&path) {
            Ok(file) => {
                drop(file);
                return Ok(path);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free temporary name")))
}

/// Checks the written copy on an opened descriptor and makes it durable: a regular file (on
/// Unix opened with `O_NOFOLLOW`, owned by this user, mode `0600`) that starts with the SQLite
/// header. Then `fsync`s it.
pub(crate) fn verify_and_sync(path: &Path) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOCTTY,
    );
    let mut file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(refused("the backup is not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != crate::secrets::file::effective_uid() {
            return Err(refused("the backup belongs to another user"));
        }
        if metadata.mode() & 0o777 != 0o600 {
            return Err(refused("the backup does not have mode 0600"));
        }
    }
    let mut header = [0_u8; 16];
    file.read_exact(&mut header)
        .map_err(|_| std::io::Error::new(ErrorKind::InvalidData, "the backup is empty"))?;
    if &header != SQLITE_HEADER {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "the backup is not a database",
        ));
    }
    file.sync_all()
}

/// Gives the temporary file its final name without replacing an existing file, removes the
/// temporary name, and makes it durable. A taken name gets a counter (`…Z-2.db`).
///
/// The new name is a hard link, which fails if the name exists; a plain rename would replace
/// it on both platforms.
pub(crate) fn publish(
    temp: &Path,
    folder: &Path,
    kind: Kind,
    epoch_s: i64,
) -> std::io::Result<PathBuf> {
    for counter in 1..=MAX_COUNTER {
        let target = folder.join(name::file_name(kind, epoch_s, counter));
        match std::fs::hard_link(temp, &target) {
            Ok(()) => {
                std::fs::remove_file(temp)?;
                sync_folder(folder)?;
                return Ok(target);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        ErrorKind::AlreadyExists,
        "every backup name for this second is taken",
    ))
}

/// The backups of `kind` in `folder`: regular files whose names parse, with their time and
/// counter. Other files are ignored.
fn list(folder: &Path, kind: Kind) -> std::io::Result<Vec<(i64, u32, PathBuf)>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let Some((time, counter)) = entry
            .file_name()
            .to_str()
            .and_then(|file_name| name::parse(kind, file_name))
        else {
            continue;
        };
        if entry.file_type()?.is_file() {
            found.push((time, counter, entry.path()));
        }
    }
    Ok(found)
}

/// The time in the name of the newest backup of `kind`, or `None` if there is none.
pub(crate) fn newest(folder: &Path, kind: Kind) -> std::io::Result<Option<i64>> {
    Ok(list(folder, kind)?.into_iter().map(|(time, ..)| time).max())
}

/// Deletes the oldest backups of `kind` beyond [`Kind::keep`]. `just_made` is never deleted,
/// even when other names carry a later time (the clock was set back). Returns how many were
/// deleted.
pub(crate) fn rotate(folder: &Path, kind: Kind, just_made: &Path) -> std::io::Result<usize> {
    let mut others: Vec<_> = list(folder, kind)?
        .into_iter()
        .filter(|(.., path)| path != just_made)
        .collect();
    // Newest first.
    others.sort_by_key(|(time, counter, _)| std::cmp::Reverse((*time, *counter)));
    let mut removed = 0;
    for (.., path) in others.iter().skip(kind.keep().saturating_sub(1)) {
        match std::fs::remove_file(path) {
            Ok(()) => removed += 1,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    if removed > 0 {
        sync_folder(folder)?;
    }
    Ok(removed)
}

/// Removes a temporary file after a failed run. Best effort: the next run deletes it anyway.
pub(crate) fn discard(temp: &Path) {
    if let Err(error) = std::fs::remove_file(temp)
        && error.kind() != ErrorKind::NotFound
    {
        tracing::debug!(%error, "cannot remove a temporary backup file");
    }
}

/// Makes a new name or a delete in `folder` durable. Unix only; see the module documentation.
fn sync_folder(folder: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        File::open(folder)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = folder;
        Ok(())
    }
}
