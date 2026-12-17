//! The blob store: `<root>/blobs/<aa>/<sha256>`, one file for each unique content ([ADR 0006],
//! [ADR 0028] § Creating a snapshot, step 4).
//!
//! - A blob is written to `<aa>/<sha256>.<random>.tmp`, created new (`O_EXCL`) and not through a
//!   link, hashed while it is written, `fsync`ed, and renamed to its name. On Unix the folder is
//!   `fsync`ed after the rename. A blob is never visible half-written.
//! - When the hash of the bytes is not the expected one, the `.tmp` file is removed and the
//!   caller learns the real hash ([`Written::Mismatch`]): the source changed while it was copied.
//! - On every failure the `.tmp` file is removed.
//! - On Unix, blobs have mode `0600` and the folders of the store `0700`, whatever the umask.
//! - [`BlobStore::open`] opens a blob for a restore; [`BlobReader`] hashes what it reads, and
//!   [`BlobReader::finish`] says whether the content matched its name.
//!
//! [ADR 0006]: ../../../../docs/decisions/0006-content-addressed-backups.md
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

use super::BackupFailure;
use super::root::BackupsRoot;
use crate::error::{CoreError, CoreResult};

/// The size of a read while hashing or copying.
const BUFFER_BYTES: usize = 64 * 1024;

/// The hex digits of a hash, in lower case.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

// The restore (a later M4 task) reads blobs: `is_sha256`, `BlobStore::open` and `BlobReader`.
/// Whether `text` is a SHA-256 as the store names blobs: 64 lower-case hex digits.
#[allow(dead_code)]
pub(crate) fn is_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Why a copy or a hash stopped.
#[derive(Debug)]
pub(crate) enum CopyError {
    /// Reading the source failed.
    Read(io::Error),
    /// Writing the blob failed.
    Write(io::Error),
    /// The core is shutting down.
    Stopped,
}

/// Reads `reader` to its end through SHA-256: the hash and the number of bytes.
pub(crate) fn hash_reader(
    mut reader: impl Read,
    stop: &AtomicBool,
) -> Result<(String, u64), CopyError> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; BUFFER_BYTES];
    let mut size = 0_u64;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(CopyError::Stopped);
        }
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(CopyError::Read(error)),
        };
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    Ok((hex(&hasher.finalize()), size))
}

/// What [`BlobStore::write`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Written {
    /// The blob is in the store, `size` bytes.
    Stored { size: u64 },
    /// The bytes did not hash to the expected hash; nothing was stored.
    Mismatch { actual: String, size: u64 },
}

/// The blob store of a root.
#[derive(Debug, Clone)]
pub(crate) struct BlobStore {
    blobs: PathBuf,
}

impl BlobStore {
    /// The store of `root`, for reading: nothing is created.
    pub(crate) fn of(root: &BackupsRoot) -> Self {
        Self {
            blobs: root.blobs(),
        }
    }

    /// The store of `root`, ready for writing: creates the root (when missing) and `blobs/`.
    /// Blocking.
    ///
    /// # Errors
    ///
    /// `backups.unsafe_path` when `blobs/` is a link or no folder; `backups.write_failed` when a
    /// folder cannot be created.
    pub(crate) fn prepare(root: &BackupsRoot) -> CoreResult<Self> {
        let write_failed = |error: io::Error| {
            tracing::warn!(%error, "cannot create the blob store");
            CoreError::from(BackupFailure::WriteFailed)
        };
        if !root.path.exists() {
            create_private_folder(&root.path, true).map_err(write_failed)?;
        }
        let store = Self::of(root);
        ensure_private_folder(&store.blobs)?;
        Ok(store)
    }

    /// The path of the blob `sha256`.
    pub(crate) fn path_of(&self, sha256: &str) -> PathBuf {
        self.blobs.join(&sha256[..2]).join(sha256)
    }

    /// Writes the bytes of `source` as the blob `expected`. See the module documentation.
    /// Blocking.
    pub(crate) fn write(
        &self,
        expected: &str,
        source: impl Read,
        stop: &AtomicBool,
    ) -> Result<Written, CopyError> {
        let shard = self.blobs.join(&expected[..2]);
        ensure_private_folder(&shard)
            .map_err(|_| CopyError::Write(io::Error::other("the blob folder cannot be created")))?;
        let tmp = shard.join(format!("{expected}.{}.tmp", uuid::Uuid::new_v4().simple()));
        let file = create_new_private(&tmp).map_err(CopyError::Write)?;
        let result = copy_hashing(source, &file, stop);
        let outcome = match result {
            Ok((actual, size)) if actual == expected => {
                match file.sync_all().and_then(|()| {
                    drop(file);
                    std::fs::rename(&tmp, self.path_of(expected))
                }) {
                    Ok(()) => {
                        sync_folder(&shard);
                        return Ok(Written::Stored { size });
                    }
                    Err(error) => Err(CopyError::Write(error)),
                }
            }
            Ok((actual, size)) => Ok(Written::Mismatch { actual, size }),
            Err(error) => Err(error),
        };
        let _ = std::fs::remove_file(&tmp);
        outcome
    }

    /// Opens the blob `sha256` for reading, not through a link. Blocking.
    #[allow(dead_code)]
    pub(crate) fn open(&self, sha256: &str) -> io::Result<BlobReader> {
        if !is_sha256(sha256) {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let file = crate::legacy::files::open_no_follow(&self.path_of(sha256))?;
        if !crate::legacy::files::is_plain_file(&file.metadata()?) {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(BlobReader {
            file,
            hasher: Sha256::new(),
            expected: sha256.to_owned(),
            size: 0,
        })
    }
}

/// Copies `source` into `file`, hashing the bytes.
fn copy_hashing(
    mut source: impl Read,
    mut file: &File,
    stop: &AtomicBool,
) -> Result<(String, u64), CopyError> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; BUFFER_BYTES];
    let mut size = 0_u64;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(CopyError::Stopped);
        }
        let read = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(CopyError::Read(error)),
        };
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read]).map_err(CopyError::Write)?;
        size += read as u64;
    }
    Ok((hex(&hasher.finalize()), size))
}

/// A blob opened for reading. It hashes what is read; [`finish`](Self::finish) checks the hash.
#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct BlobReader {
    file: File,
    hasher: Sha256,
    expected: String,
    size: u64,
}

impl Read for BlobReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buf)?;
        self.hasher.update(&buf[..read]);
        self.size += read as u64;
        Ok(read)
    }
}

#[allow(dead_code)]
impl BlobReader {
    /// After the last read: the size, or `backups.blob_corrupt` when the bytes read do not hash
    /// to the blob's name. Read to the end first.
    ///
    /// # Errors
    ///
    /// `backups.blob_corrupt`.
    pub(crate) fn finish(self) -> CoreResult<u64> {
        if hex(&self.hasher.finalize()) == self.expected {
            Ok(self.size)
        } else {
            Err(BackupFailure::BlobCorrupt.into())
        }
    }
}

/// Creates the folder `path` (and with `all` its parents) with mode `0700` on Unix.
fn create_private_folder(path: &Path, all: bool) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(all);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    set_private_folder_mode(path)
}

#[cfg(unix)]
fn set_private_folder_mode(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    // The umask may have taken bits away: set the mode itself.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
const fn set_private_folder_mode(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Makes sure that `path` is a folder of the store: creates it (mode `0700`) when missing, and
/// refuses a link or anything that is no folder.
fn ensure_private_folder(path: &Path) -> CoreResult<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if crate::legacy::files::is_link(&metadata) || !metadata.is_dir() => {
            Err(BackupFailure::UnsafePath.into())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match create_private_folder(path, false) {
                Ok(()) => Ok(()),
                // Another worker made it in between.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    ensure_existing_folder(path)
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot create a folder of the blob store");
                    Err(BackupFailure::WriteFailed.into())
                }
            }
        }
        Err(error) => {
            tracing::warn!(%error, "cannot read a folder of the blob store");
            Err(BackupFailure::WriteFailed.into())
        }
    }
}

fn ensure_existing_folder(path: &Path) -> CoreResult<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if !crate::legacy::files::is_link(&metadata) && metadata.is_dir() => Ok(()),
        _ => Err(BackupFailure::UnsafePath.into()),
    }
}

/// Creates the new file `path` for writing: never an existing file, never through a link, mode
/// `0600` on Unix.
#[cfg(unix)]
fn create_new_private(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

#[cfg(windows)]
fn create_new_private(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    /// `FILE_FLAG_OPEN_REPARSE_POINT`.
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
}

#[cfg(not(any(unix, windows)))]
fn create_new_private(path: &Path) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// `fsync`s the folder `path` after a rename in it, on Unix. Best effort: the blob is already
/// complete on disk.
fn sync_folder(path: &Path) {
    #[cfg(unix)]
    if let Err(error) = File::open(path).and_then(|folder| folder.sync_all()) {
        tracing::debug!(%error, "cannot fsync a folder of the blob store");
    }
    #[cfg(not(unix))]
    let _ = path;
}
