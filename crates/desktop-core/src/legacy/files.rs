//! Reading `data.json` and `settings.json` from the folder of a v2.0.0 install ([ADR 0027]).
//!
//! Only these two names are opened in the folder. Each must be a regular file: on Unix the file is
//! opened with `O_NOFOLLOW` (a symbolic link is refused, never followed) and `O_NONBLOCK` (a FIFO
//! cannot hang the read); on Windows with `FILE_FLAG_OPEN_REPARSE_POINT`, and a handle to a
//! reparse point (a symbolic link or a junction) is refused. The type is checked again on the open
//! handle. At most [`MAX_FILE_BYTES`] + 1 bytes are read, so a huge file costs no more than that.
//!
//! The JSON import opens the file the user picked with the same helpers ([`is_plain_file`],
//! [`open_no_follow`], [`is_link_error`]).
//!
//! [ADR 0027]: ../../../../docs/decisions/0027-v2-importer-in-m3.md

use std::fs::{File, Metadata};
use std::io::{self, ErrorKind, Read};
use std::path::Path;

/// The most bytes of either file that the importer reads: 16 MiB. A v2 `data.json` with a
/// thousand games is about 1 MiB.
pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Why a file could not be read.
#[derive(Debug)]
pub(super) enum ReadError {
    /// There is no file of that name.
    Missing,
    /// A folder, a symbolic link, a device, a FIFO or another file that is not a regular file.
    NotRegular,
    /// Larger than [`MAX_FILE_BYTES`].
    TooLarge,
    /// Any other error. The detail can hold a path: it goes to the `debug` log only.
    Io(io::Error),
}

/// Whether the metadata (of a path not followed, or of an open handle) is a plain regular file:
/// not a folder, link, device or FIFO, and on Windows no reparse point.
pub(crate) fn is_plain_file(metadata: &Metadata) -> bool {
    metadata.file_type().is_file() && !is_reparse_point(metadata)
}

/// Whether the metadata of a path not followed is a link: a symbolic link, or on Windows any
/// reparse point (a junction too).
pub(crate) fn is_link(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink() || is_reparse_point(metadata)
}

#[cfg(windows)]
fn is_reparse_point(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    /// `FILE_ATTRIBUTE_REPARSE_POINT`.
    const REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & REPARSE_POINT != 0
}

#[cfg(not(windows))]
const fn is_reparse_point(_: &Metadata) -> bool {
    false
}

/// Opens `path` for reading without following a final link and without blocking.
#[cfg(unix)]
pub(crate) fn open_no_follow(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC)
        .open(path)
}

/// Opens `path` for reading; a reparse point is opened itself, not its target.
#[cfg(windows)]
pub(crate) fn open_no_follow(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    /// `FILE_FLAG_OPEN_REPARSE_POINT`.
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn open_no_follow(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// `ELOOP`: what `open` with `O_NOFOLLOW` returns for a symbolic link.
#[cfg(unix)]
pub(crate) fn is_link_error(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::ELOOP)
}

#[cfg(not(unix))]
pub(crate) const fn is_link_error(_: &io::Error) -> bool {
    false
}

/// Reads the file `name` in `folder` with a cap of `max_bytes`. Blocking: call it from a blocking
/// thread.
pub(super) fn read_capped_in(
    folder: &Path,
    name: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, ReadError> {
    let path = folder.join(name);
    // Checked before `open`, so a device node or a folder is never opened.
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if !is_plain_file(&metadata) => return Err(ReadError::NotRegular),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(ReadError::Missing),
        Err(error) => return Err(ReadError::Io(error)),
    }
    let file = match open_no_follow(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(ReadError::Missing),
        Err(error) if is_link_error(&error) => return Err(ReadError::NotRegular),
        Err(error) => return Err(ReadError::Io(error)),
    };
    // Checked again on the handle: a path swapped after the check above is refused here.
    let metadata = file.metadata().map_err(ReadError::Io)?;
    if !is_plain_file(&metadata) {
        return Err(ReadError::NotRegular);
    }
    if metadata.len() > max_bytes {
        return Err(ReadError::TooLarge);
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    // One byte past the cap is enough to know that a growing file is too large.
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(ReadError::Io)?;
    if bytes.len() as u64 > max_bytes {
        return Err(ReadError::TooLarge);
    }
    Ok(bytes)
}
