//! Reading `data.json` and `settings.json` from the folder of a v2.0.0 install ([ADR 0027]).
//!
//! Only these two names are opened in the folder. Each must be a regular file: on Unix the file is
//! opened with `O_NOFOLLOW` (a symbolic link is refused, never followed) and `O_NONBLOCK` (a FIFO
//! cannot hang the read); on Windows with `FILE_FLAG_OPEN_REPARSE_POINT`, and a handle to a link
//! (a reparse point whose tag is a name surrogate: a symbolic link or a junction) is refused. The type is checked again on the open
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

/// Whether the metadata of a path not followed is a plain regular file: not a folder, link,
/// device or FIFO. On Windows a reparse point that is no link (a cloud files placeholder, a
/// deduplicated or WOF compressed file) is a plain file; a link is a reparse point whose tag is a
/// name surrogate ([`is_link_reparse_point`]), which the standard library reports as
/// `is_symlink`.
pub(crate) fn is_plain_file(metadata: &Metadata) -> bool {
    metadata.file_type().is_file()
}

/// Whether the metadata of a path not followed is a link: a symbolic link, or on Windows a
/// reparse point whose tag is a name surrogate (a junction or a mount point too). Other reparse
/// points are files and folders.
pub(crate) fn is_link(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// `FILE_ATTRIBUTE_REPARSE_POINT`.
#[cfg_attr(not(windows), allow(dead_code))]
const ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// The name-surrogate bit of a reparse tag (bit 29, `IsReparseTagNameSurrogate`): the reparse
/// point names another file or folder.
#[cfg_attr(not(windows), allow(dead_code))]
const NAME_SURROGATE: u32 = 0x2000_0000;

/// Whether a file with these attributes and this reparse tag is a link that the core never
/// follows: a reparse point whose tag is a name surrogate. That is a symbolic link
/// (`IO_REPARSE_TAG_SYMLINK`), a junction or mount point (`IO_REPARSE_TAG_MOUNT_POINT`), and any
/// other tag with bit 29 set. Every other reparse point (cloud files placeholders
/// `IO_REPARSE_TAG_CLOUD*`, deduplicated files, WOF compressed files, app execution aliases) is
/// a plain file or folder. Pure: tested on every platform.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const fn is_link_reparse_point(attributes: u32, tag: u32) -> bool {
    attributes & ATTRIBUTE_REPARSE_POINT != 0 && tag & NAME_SURROGATE != 0
}

/// The attributes and the reparse tag of an open handle, read with
/// `GetFileInformationByHandleEx(FileAttributeTagInfo)`. The tag is 0 when the handle is no
/// reparse point. The handle needs `FILE_READ_ATTRIBUTES` access.
#[cfg(windows)]
pub(crate) fn attribute_tag(file: &File) -> io::Result<(u32, u32)> {
    #![allow(unsafe_code)]
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_TAG_INFO, FileAttributeTagInfo, GetFileInformationByHandleEx,
    };

    let mut info = FILE_ATTRIBUTE_TAG_INFO {
        FileAttributes: 0,
        ReparseTag: 0,
    };
    // SAFETY: the handle is open for the length of the call, and `info` is a valid
    // `FILE_ATTRIBUTE_TAG_INFO` of the size passed, which the call fills.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            std::ptr::from_mut(&mut info).cast(),
            u32::try_from(std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>()).unwrap_or(u32::MAX),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let tag = if info.FileAttributes & ATTRIBUTE_REPARSE_POINT != 0 {
        info.ReparseTag
    } else {
        0
    };
    Ok((info.FileAttributes, tag))
}

/// Whether an open handle is a plain regular file: on Windows its attributes and reparse tag are
/// read on the handle ([`attribute_tag`]), so a link is refused and other reparse points pass.
#[cfg(windows)]
pub(crate) fn is_plain_file_handle(file: &File) -> io::Result<bool> {
    /// `FILE_ATTRIBUTE_DIRECTORY`.
    const ATTRIBUTE_DIRECTORY: u32 = 0x10;
    let (attributes, tag) = attribute_tag(file)?;
    Ok(!is_link_reparse_point(attributes, tag) && attributes & ATTRIBUTE_DIRECTORY == 0)
}

/// Whether an open handle is a plain regular file.
#[cfg(not(windows))]
pub(crate) fn is_plain_file_handle(file: &File) -> io::Result<bool> {
    Ok(file.metadata()?.file_type().is_file())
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
    if !is_plain_file_handle(&file).map_err(ReadError::Io)? {
        return Err(ReadError::NotRegular);
    }
    let metadata = file.metadata().map_err(ReadError::Io)?;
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
