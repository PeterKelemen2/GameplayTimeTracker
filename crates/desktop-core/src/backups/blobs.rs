//! The blob store: `<root>/blobs/<aa>/<sha256>`, one file for each unique content ([ADR 0006],
//! [ADR 0028] § Creating a snapshot, step 4).
//!
//! - [`BlobStore::prepare`] opens the root (following a link: the user chose it) and then
//!   `blobs/` and every `<aa>/` folder by handle ([`Folder`]), never through a link; a missing one
//!   is created from its parent's handle.
//! - A blob is written to `<aa>/<sha256>.<random>.tmp`, created new (`O_EXCL`) from the folder's
//!   handle and not through a link, hashed while it is written, `fsync`ed, and renamed to its name
//!   in the same folder. On Unix the folder is `fsync`ed after the rename. A blob is never visible
//!   half-written.
//! - When the hash of the bytes is not the expected one, the `.tmp` file is removed and the
//!   caller learns the real hash ([`Written::Mismatch`]): the source changed while it was copied.
//! - On every failure the `.tmp` file is removed.
//! - On Unix, blobs have mode `0600` and the folders of the store `0700`, whatever the umask.
//! - [`BlobStore::open`] opens a blob for a restore; [`BlobReader`] hashes what it reads, and
//!   [`BlobReader::finish`] says whether the content matched its name.
//!
//! [ADR 0006]: ../../../../docs/decisions/0006-content-addressed-backups.md
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

use super::BackupFailure;
use super::folder::{Folder, OpenError};
use super::root::{BLOBS_DIR, BackupsRoot};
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

/// Whether `text` is a SHA-256 as the store names blobs: 64 lower-case hex digits.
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

/// The open folders of a store that is ready for writing.
#[derive(Debug)]
pub(crate) struct OpenStore {
    /// The root, opened following a link (the user chose it).
    pub(crate) root: Folder,
    /// `blobs/`, opened from the root's handle, never through a link.
    pub(crate) blobs: Folder,
}

/// The blob store of a root.
#[derive(Debug, Clone)]
pub(crate) struct BlobStore {
    blobs: PathBuf,
    /// The open folders, after [`prepare`](Self::prepare).
    open: Option<Arc<OpenStore>>,
}

/// The name of the `<aa>/` folder of a blob.
pub(crate) fn shard_of(sha256: &str) -> &OsStr {
    OsStr::new(&sha256[..2])
}

/// `blobs/` of `root`, opened by handle: the root following a link, `blobs/` never through one.
/// `Ok(None)` when either is missing. Blocking.
///
/// # Errors
///
/// [`OpenError::Link`] when `blobs/` is a link; any other error of the opens.
pub(crate) fn open_existing(root: &BackupsRoot) -> Result<Option<OpenStore>, OpenError> {
    let not_found = |error: &OpenError| matches!(error, OpenError::Io(e) if e.kind() == io::ErrorKind::NotFound);
    let root = match Folder::open_path_following(&root.path) {
        Ok(root) => root,
        Err(error) if not_found(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    match root.open_folder(OsStr::new(BLOBS_DIR)) {
        Ok(blobs) => Ok(Some(OpenStore { root, blobs })),
        Err(error) if not_found(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

impl BlobStore {
    /// The store of `root`, for reading: nothing is created.
    pub(crate) fn of(root: &BackupsRoot) -> Self {
        Self {
            blobs: root.blobs(),
            open: None,
        }
    }

    /// The store of `root`, ready for writing: creates the root (when missing, by its path) and
    /// opens it, then opens `blobs/` from its handle, never through a link, and creates it when
    /// missing (mode `0700` on Unix). Blocking.
    ///
    /// # Errors
    ///
    /// `backups.unsafe_path` when `blobs/` is a link or no folder; `backups.write_failed` when a
    /// folder cannot be created or opened.
    pub(crate) fn prepare(root: &BackupsRoot) -> CoreResult<Self> {
        let write_failed = |error: &dyn std::fmt::Display| {
            tracing::warn!(%error, "cannot create the blob store");
            CoreError::from(BackupFailure::WriteFailed)
        };
        if !root.path.exists() {
            create_private_folder(&root.path, true).map_err(|error| write_failed(&error))?;
        }
        let root_folder = match Folder::open_path_following(&root.path) {
            Ok(folder) => folder,
            Err(OpenError::WrongKind) => return Err(BackupFailure::UnsafePath.into()),
            Err(OpenError::Link) => return Err(write_failed(&"the root is a link")),
            Err(OpenError::Io(error)) => return Err(write_failed(&error)),
        };
        let blobs = root_folder
            .create_private_folder(OsStr::new(BLOBS_DIR))
            .map_err(|error| match error {
                OpenError::Link | OpenError::WrongKind => {
                    CoreError::from(BackupFailure::UnsafePath)
                }
                OpenError::Io(error) => write_failed(&error),
            })?;
        Ok(Self {
            blobs: root.blobs(),
            open: Some(Arc::new(OpenStore {
                root: root_folder,
                blobs,
            })),
        })
    }

    /// The open folders, after [`prepare`](Self::prepare).
    pub(crate) fn open_folders(&self) -> Option<&OpenStore> {
        self.open.as_deref()
    }

    /// The open folders, taken out of the store.
    pub(crate) fn into_open(self) -> Option<Arc<OpenStore>> {
        self.open
    }

    /// The path of the blob `sha256`.
    pub(crate) fn path_of(&self, sha256: &str) -> PathBuf {
        self.blobs.join(&sha256[..2]).join(sha256)
    }

    /// Writes the bytes of `source` as the blob `expected`. See the module documentation. The
    /// store must come from [`prepare`](Self::prepare). Blocking.
    pub(crate) fn write(
        &self,
        expected: &str,
        source: impl Read,
        stop: &AtomicBool,
    ) -> Result<Written, CopyError> {
        let not_prepared = || CopyError::Write(io::Error::other("the blob store is not prepared"));
        let open = self.open.as_deref().ok_or_else(not_prepared)?;
        if !is_sha256(expected) {
            return Err(CopyError::Write(io::Error::from(
                io::ErrorKind::InvalidInput,
            )));
        }
        let shard = open
            .blobs
            .create_private_folder(shard_of(expected))
            .map_err(|_| CopyError::Write(io::Error::other("the blob folder cannot be created")))?;
        let tmp = OsString::from(format!("{expected}.{}.tmp", uuid::Uuid::new_v4().simple()));
        let file = shard
            .create_new_private_file(&tmp)
            .map_err(CopyError::Write)?;
        let result = copy_hashing(source, &file, stop);
        let outcome = match result {
            Ok((actual, size)) if actual == expected => {
                match file.sync_all().and_then(|()| {
                    drop(file);
                    shard.rename(&tmp, OsStr::new(expected))
                }) {
                    Ok(()) => {
                        shard.sync();
                        return Ok(Written::Stored { size });
                    }
                    Err(error) => Err(CopyError::Write(error)),
                }
            }
            Ok((actual, size)) => Ok(Written::Mismatch { actual, size }),
            Err(error) => Err(error),
        };
        let _ = shard.remove_file(&tmp);
        outcome
    }

    /// Opens the blob `sha256` for reading, not through a link. Blocking.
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
