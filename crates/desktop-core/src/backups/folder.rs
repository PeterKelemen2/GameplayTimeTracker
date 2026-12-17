//! Folders opened by handle, never through a link ([ADR 0028] § Creating a snapshot, § Restore).
//!
//! A [`Folder`] is an open handle on a folder. Its subfolders and files are opened from it, one
//! name at a time, and a link is refused at every level, so a link inside the save folder can
//! never make the core read (or a restore write) outside it.
//!
//! - **Unix:** `openat` relative to the parent's descriptor, with `O_NOFOLLOW` (and
//!   `O_DIRECTORY` for a folder). The entries are listed with `fdopendir` on a copy of the
//!   descriptor, and their type is read with `fstatat(AT_SYMLINK_NOFOLLOW)`, so a FIFO or a device
//!   is never opened.
//! - **Windows:** each folder is opened by its full path, built from its checked parent, with
//!   `FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT`, and refused when the handle is a
//!   reparse point (a symbolic link, a junction, a mount point or any other). Folder handles are
//!   opened without `FILE_SHARE_DELETE`: while the core holds them, no folder of the chain can be
//!   renamed, deleted or replaced by a junction, so the full path of a child still names the
//!   folder that was checked. Files are opened with `FILE_FLAG_OPEN_REPARSE_POINT` and checked on
//!   the handle in the same way.
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;

/// What an entry of a folder is, as read without following it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Folder,
    /// A symbolic link, or on Windows any reparse point (a junction too).
    Link,
    /// A FIFO, a socket or a device.
    Special,
}

/// An entry of a folder.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub(crate) name: OsString,
    pub(crate) kind: Kind,
    /// The size of a file; 0 for anything else.
    pub(crate) size: u64,
    /// The modification time in epoch milliseconds.
    pub(crate) mtime: i64,
}

/// Why a name could not be opened.
#[derive(Debug)]
pub(crate) enum OpenError {
    /// The name is a link (or a reparse point): it is never followed.
    Link,
    /// The name is not of the kind asked for: no folder, or no regular file.
    WrongKind,
    /// Any other error: missing, no permission, locked by another program.
    Io(io::Error),
}

impl From<io::Error> for OpenError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// An open folder.
#[derive(Debug)]
pub(crate) struct Folder {
    #[cfg(unix)]
    fd: std::os::fd::OwnedFd,
    #[cfg(windows)]
    handle: File,
    #[cfg(windows)]
    path: PathBuf,
}

/// The modification time of `metadata` in epoch milliseconds; 0 when the OS gives none.
pub(crate) fn mtime_ms(metadata: &std::fs::Metadata) -> i64 {
    metadata.modified().map_or(0, system_time_ms)
}

fn system_time_ms(time: std::time::SystemTime) -> i64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_millis()).unwrap_or(i64::MAX),
        Err(before) => i64::try_from(before.duration().as_millis()).map_or(i64::MIN, |ms| -ms),
    }
}

#[cfg(unix)]
mod sys {
    //! The `libc` calls that the standard library has no safe form of.
    #![allow(unsafe_code)]

    use std::ffi::{CStr, CString, OsStr, OsString};
    use std::io;
    use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    fn c_name(name: &OsStr) -> io::Result<CString> {
        CString::new(name.as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
    }

    /// `openat(dir, name, flags | O_CLOEXEC)`.
    pub(super) fn openat(dir: BorrowedFd<'_>, name: &OsStr, flags: i32) -> io::Result<OwnedFd> {
        let name = c_name(name)?;
        // SAFETY: `name` is a valid NUL-terminated string that outlives the call, and `dir` is
        // an open descriptor. A descriptor that `openat` returns is ours alone.
        let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags | libc::O_CLOEXEC) };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: `fd` is a new, open descriptor that nothing else owns.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        }
    }

    /// `openat(dir, name, flags | O_CLOEXEC, mode)`, for `O_CREAT`.
    pub(super) fn openat_mode(
        dir: BorrowedFd<'_>,
        name: &OsStr,
        flags: i32,
        mode: libc::mode_t,
    ) -> io::Result<OwnedFd> {
        let name = c_name(name)?;
        // SAFETY: as in `openat`; the mode is passed as the variadic argument that `O_CREAT`
        // reads, promoted to `c_uint` as C does.
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_CLOEXEC,
                libc::c_uint::from(mode),
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: `fd` is a new, open descriptor that nothing else owns.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        }
    }

    /// `mkdirat(dir, name, mode)`.
    pub(super) fn mkdirat(dir: BorrowedFd<'_>, name: &OsStr, mode: libc::mode_t) -> io::Result<()> {
        let name = c_name(name)?;
        // SAFETY: `name` is NUL-terminated and outlives the call; `dir` is open.
        let rc = unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), mode) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// `renameat(dir, from, dir, to)`: both names in the one folder `dir`.
    pub(super) fn renameat(dir: BorrowedFd<'_>, from: &OsStr, to: &OsStr) -> io::Result<()> {
        let from = c_name(from)?;
        let to = c_name(to)?;
        // SAFETY: both names are NUL-terminated and outlive the call; `dir` is open.
        let rc =
            unsafe { libc::renameat(dir.as_raw_fd(), from.as_ptr(), dir.as_raw_fd(), to.as_ptr()) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// `unlinkat(dir, name, 0)`: removes a name that is no folder. A link is removed itself,
    /// never followed.
    pub(super) fn unlinkat(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<()> {
        let name = c_name(name)?;
        // SAFETY: `name` is NUL-terminated and outlives the call; `dir` is open.
        let rc = unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// `fstatat(dir, name, AT_SYMLINK_NOFOLLOW)`.
    pub(super) fn lstatat(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<libc::stat> {
        let name = c_name(name)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `name` is NUL-terminated, `stat` has room for one `struct stat`, and `dir` is
        // open. On success `fstatat` has filled `stat`.
        let rc = unsafe {
            libc::fstatat(
                dir.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if rc == 0 {
            // SAFETY: see above.
            Ok(unsafe { stat.assume_init() })
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// The names in the folder `dir`, without `.` and `..`.
    pub(super) fn list(dir: BorrowedFd<'_>) -> io::Result<Vec<OsString>> {
        // A copy of the descriptor: `closedir` closes the one that `fdopendir` takes.
        let copy = dir.try_clone_to_owned()?;
        let raw = std::os::fd::IntoRawFd::into_raw_fd(copy);
        // SAFETY: `raw` is an open folder descriptor that we own; `fdopendir` takes it over.
        let stream = unsafe { libc::fdopendir(raw) };
        if stream.is_null() {
            let error = io::Error::last_os_error();
            // SAFETY: `fdopendir` failed, so `raw` is still ours to close.
            drop(unsafe { OwnedFd::from_raw_fd(raw) });
            return Err(error);
        }
        // The copy shares its offset with `dir`: start at the beginning.
        // SAFETY: `stream` is a valid stream until `closedir` below.
        unsafe { libc::rewinddir(stream) };
        let mut names = Vec::new();
        let result = loop {
            clear_errno();
            // SAFETY: `stream` is valid; the entry it returns is valid until the next call.
            let entry = unsafe { libc::readdir(stream) };
            if entry.is_null() {
                let error = io::Error::last_os_error();
                break if error.raw_os_error().unwrap_or(0) == 0 {
                    Ok(())
                } else {
                    Err(error)
                };
            }
            // SAFETY: `d_name` of a valid entry is a NUL-terminated string.
            let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            let bytes = name.to_bytes();
            if bytes != b"." && bytes != b".." {
                names.push(OsString::from_vec(bytes.to_vec()));
            }
        };
        // SAFETY: `stream` is valid and is not used after this call.
        unsafe { libc::closedir(stream) };
        result.map(|()| names)
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn clear_errno() {
        // SAFETY: `__errno_location` returns the calling thread's `errno`.
        unsafe { *libc::__errno_location() = 0 };
    }

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    fn clear_errno() {
        // SAFETY: `__error` returns the calling thread's `errno`.
        unsafe { *libc::__error() = 0 };
    }

    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd"
    )))]
    fn clear_errno() {}
}

#[cfg(unix)]
impl Folder {
    /// Opens the folder at `path`. A final link is refused ([`OpenError::Link`]); links in the
    /// parents of `path` are followed (the caller checks the resolved path).
    pub(crate) fn open_path(path: &Path) -> Result<Self, OpenError> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(unix_open_error)?;
        Ok(Self {
            fd: std::os::fd::OwnedFd::from(file),
        })
    }

    /// Opens the subfolder `name`, never through a link.
    pub(crate) fn open_folder(&self, name: &OsStr) -> Result<Self, OpenError> {
        use std::os::fd::AsFd;
        let fd = sys::openat(
            self.fd.as_fd(),
            name,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )
        .map_err(unix_open_error)?;
        Ok(Self { fd })
    }

    /// Opens the regular file `name` for reading, never through a link. A FIFO or a device is
    /// refused before it is opened.
    pub(crate) fn open_file(&self, name: &OsStr) -> Result<File, OpenError> {
        use std::os::fd::AsFd;
        let stat = sys::lstatat(self.fd.as_fd(), name)?;
        match kind_of(stat.st_mode) {
            Kind::File => {}
            Kind::Link => return Err(OpenError::Link),
            Kind::Folder | Kind::Special => return Err(OpenError::WrongKind),
        }
        let fd = sys::openat(
            self.fd.as_fd(),
            name,
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY,
        )
        .map_err(unix_open_error)?;
        let file = File::from(fd);
        // Checked again on the handle: a name swapped after the check above is refused here.
        if !file.metadata()?.file_type().is_file() {
            return Err(OpenError::WrongKind);
        }
        Ok(file)
    }

    /// The entries of the folder, with their kind, size and modification time.
    pub(crate) fn entries(&self) -> io::Result<Vec<Entry>> {
        use std::os::fd::AsFd;
        let mut entries = Vec::new();
        for name in sys::list(self.fd.as_fd())? {
            let stat = match sys::lstatat(self.fd.as_fd(), &name) {
                Ok(stat) => stat,
                // Gone since the listing.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let kind = kind_of(stat.st_mode);
            let mtime = stat
                .st_mtime
                .saturating_mul(1000)
                .saturating_add(stat.st_mtime_nsec / 1_000_000);
            entries.push(Entry {
                name,
                kind,
                size: if kind == Kind::File {
                    u64::try_from(stat.st_size).unwrap_or(0)
                } else {
                    0
                },
                mtime,
            });
        }
        Ok(entries)
    }
}

/// The writes of a restore ([ADR 0028] § Restore, steps 5 to 7), all relative to the handle.
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
#[cfg(unix)]
impl Folder {
    /// What `name` is, read without following it, or `None` when there is no such name.
    pub(crate) fn kind_of_name(&self, name: &OsStr) -> io::Result<Option<Kind>> {
        use std::os::fd::AsFd;
        match sys::lstatat(self.fd.as_fd(), name) {
            Ok(stat) => Ok(Some(kind_of(stat.st_mode))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Opens the subfolder `name`, never through a link, and creates it first (`mkdirat`) when
    /// it is missing. The new folder gets the user's default permissions.
    pub(crate) fn create_folder(&self, name: &OsStr) -> Result<Self, OpenError> {
        use std::os::fd::AsFd;
        match sys::mkdirat(self.fd.as_fd(), name, 0o777) {
            Ok(()) => {}
            // A folder, a file or a link: `open_folder` tells them apart.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(OpenError::Io(error)),
        }
        self.open_folder(name)
    }

    /// Creates the new regular file `name` for writing: never an existing name, never through a
    /// link (`O_CREAT | O_EXCL | O_NOFOLLOW`). It gets the user's default permissions.
    pub(crate) fn create_new_file(&self, name: &OsStr) -> io::Result<File> {
        use std::os::fd::AsFd;
        let fd = sys::openat_mode(
            self.fd.as_fd(),
            name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_NOCTTY,
            0o666,
        )?;
        Ok(File::from(fd))
    }

    /// Renames `from` to `to` in this folder, replacing `to`. Neither name is followed: a link
    /// named `to` would be replaced itself, never its target (the caller refuses one first).
    pub(crate) fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        use std::os::fd::AsFd;
        sys::renameat(self.fd.as_fd(), from, to)
    }

    /// Deletes the regular file `name`. Its type is read again on the folder handle
    /// (`fstatat(AT_SYMLINK_NOFOLLOW)`) right before `unlinkat`: a link, a folder or a special
    /// file is refused and left in place.
    pub(crate) fn remove_file(&self, name: &OsStr) -> Result<(), OpenError> {
        use std::os::fd::AsFd;
        let stat = sys::lstatat(self.fd.as_fd(), name)?;
        match kind_of(stat.st_mode) {
            Kind::File => {}
            Kind::Link => return Err(OpenError::Link),
            Kind::Folder | Kind::Special => return Err(OpenError::WrongKind),
        }
        // `unlinkat` without `AT_REMOVEDIR` never removes a folder, and never follows a link.
        sys::unlinkat(self.fd.as_fd(), name).map_err(OpenError::Io)
    }

    /// `fsync`s the folder, so that renames in it are on disk. Best effort.
    pub(crate) fn sync(&self) {
        use std::os::fd::AsFd;
        if let Err(error) = self
            .fd
            .as_fd()
            .try_clone_to_owned()
            .map(File::from)
            .and_then(|folder| folder.sync_all())
        {
            tracing::debug!(%error, "cannot fsync a folder of a restore");
        }
    }
}

#[cfg(unix)]
fn kind_of(mode: libc::mode_t) -> Kind {
    match mode & libc::S_IFMT {
        libc::S_IFREG => Kind::File,
        libc::S_IFDIR => Kind::Folder,
        libc::S_IFLNK => Kind::Link,
        _ => Kind::Special,
    }
}

/// `ELOOP` from `O_NOFOLLOW` is a link; `ENOTDIR` from `O_DIRECTORY` is no folder.
#[cfg(unix)]
fn unix_open_error(error: io::Error) -> OpenError {
    match error.raw_os_error() {
        Some(libc::ELOOP) => OpenError::Link,
        Some(libc::ENOTDIR) => OpenError::WrongKind,
        _ => OpenError::Io(error),
    }
}

#[cfg(windows)]
mod win {
    /// `FILE_FLAG_OPEN_REPARSE_POINT`.
    pub(super) const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    /// `FILE_FLAG_BACKUP_SEMANTICS`: needed to open a folder.
    pub(super) const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    /// `FILE_ATTRIBUTE_REPARSE_POINT`.
    pub(super) const ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    /// `FILE_ATTRIBUTE_DIRECTORY`.
    pub(super) const ATTRIBUTE_DIRECTORY: u32 = 0x10;
    /// `FILE_SHARE_READ | FILE_SHARE_WRITE`, without `FILE_SHARE_DELETE`.
    pub(super) const SHARE_READ_WRITE: u32 = 0x1 | 0x2;
    /// `FILE_SHARE_DELETE`: only for a file that the restore deletes through its own handle.
    pub(super) const SHARE_DELETE: u32 = 0x4;
}

/// The kind of an entry from its metadata, read without following it.
#[cfg(windows)]
fn windows_kind(metadata: &std::fs::Metadata) -> Kind {
    use std::os::windows::fs::MetadataExt;
    if metadata.file_attributes() & win::ATTRIBUTE_REPARSE_POINT != 0 {
        Kind::Link
    } else if metadata.is_dir() {
        Kind::Folder
    } else if metadata.is_file() {
        Kind::File
    } else {
        Kind::Special
    }
}

#[cfg(windows)]
impl Folder {
    /// Opens the folder at `path`. A final reparse point is refused ([`OpenError::Link`]).
    pub(crate) fn open_path(path: &Path) -> Result<Self, OpenError> {
        Self::open_checked(path.to_path_buf())
    }

    fn open_checked(path: PathBuf) -> Result<Self, OpenError> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(win::SHARE_READ_WRITE)
            .custom_flags(win::BACKUP_SEMANTICS | win::OPEN_REPARSE_POINT)
            .open(&path)?;
        let attributes = handle.metadata()?.file_attributes();
        if attributes & win::ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(OpenError::Link);
        }
        if attributes & win::ATTRIBUTE_DIRECTORY == 0 {
            return Err(OpenError::WrongKind);
        }
        Ok(Self { handle, path })
    }

    /// Opens the subfolder `name`, never through a reparse point.
    pub(crate) fn open_folder(&self, name: &OsStr) -> Result<Self, OpenError> {
        Self::open_checked(self.path.join(name))
    }

    /// Opens the regular file `name` for reading, never through a reparse point.
    pub(crate) fn open_file(&self, name: &OsStr) -> Result<File, OpenError> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(win::OPEN_REPARSE_POINT)
            .open(self.path.join(name))?;
        let metadata = file.metadata()?;
        if metadata.file_attributes() & win::ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(OpenError::Link);
        }
        if !metadata.is_file() {
            return Err(OpenError::WrongKind);
        }
        Ok(file)
    }

    /// What `name` is, read without following it, or `None` when there is no such name.
    pub(crate) fn kind_of_name(&self, name: &OsStr) -> io::Result<Option<Kind>> {
        match std::fs::symlink_metadata(self.path.join(name)) {
            Ok(metadata) => Ok(Some(windows_kind(&metadata))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Opens the subfolder `name`, never through a reparse point, and creates it first when it
    /// is missing. It is created by its full path, built from this checked folder, whose handle
    /// (held without `FILE_SHARE_DELETE`) keeps the path naming it; the new folder is then
    /// opened with `FILE_FLAG_OPEN_REPARSE_POINT` and refused if it is a reparse point.
    pub(crate) fn create_folder(&self, name: &OsStr) -> Result<Self, OpenError> {
        match std::fs::create_dir(self.path.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(OpenError::Io(error)),
        }
        self.open_folder(name)
    }

    /// Creates the new regular file `name` for writing: never an existing name (`CREATE_NEW`,
    /// which also fails on a link or a junction of that name), with
    /// `FILE_FLAG_OPEN_REPARSE_POINT`. It gets the folder's inherited permissions.
    pub(crate) fn create_new_file(&self, name: &OsStr) -> io::Result<File> {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(win::OPEN_REPARSE_POINT)
            .open(self.path.join(name))
    }

    /// Renames `from` to `to` in this folder, replacing `to`. `MoveFileExW` replaces a link
    /// named `to` itself, never its target (the caller refuses one first).
    pub(crate) fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        std::fs::rename(self.path.join(from), self.path.join(to))
    }

    /// Deletes the regular file `name`: it is opened with `DELETE` access and
    /// `FILE_FLAG_OPEN_REPARSE_POINT`, checked on the handle, and deleted through the same handle
    /// (`FileDispositionInfo`). A reparse point, a folder or anything else is refused and left in
    /// place.
    pub(crate) fn remove_file(&self, name: &OsStr) -> Result<(), OpenError> {
        #![allow(unsafe_code)]
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use std::os::windows::io::AsRawHandle;

        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_DISPOSITION_INFO, FILE_READ_ATTRIBUTES, FileDispositionInfo,
            SetFileInformationByHandle,
        };

        let file = std::fs::OpenOptions::new()
            .access_mode(DELETE | FILE_READ_ATTRIBUTES)
            .share_mode(win::SHARE_READ_WRITE | win::SHARE_DELETE)
            .custom_flags(win::OPEN_REPARSE_POINT)
            .open(self.path.join(name))?;
        let metadata = file.metadata()?;
        if metadata.file_attributes() & win::ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(OpenError::Link);
        }
        if !metadata.is_file() {
            return Err(OpenError::WrongKind);
        }
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the handle is open for `DELETE` and lives until the end of this function;
        // `info` is a valid `FILE_DISPOSITION_INFO` of the size passed.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                std::ptr::from_ref(&info).cast(),
                u32::try_from(std::mem::size_of::<FILE_DISPOSITION_INFO>()).unwrap_or(u32::MAX),
            )
        };
        if ok == 0 {
            return Err(OpenError::Io(io::Error::last_os_error()));
        }
        Ok(())
    }

    /// Windows writes the folder's entries itself; nothing to do.
    #[allow(clippy::unused_self)]
    pub(crate) const fn sync(&self) {}

    /// The entries of the folder, with their kind, size and modification time, as the listing
    /// reports them (a reparse point is not followed).
    pub(crate) fn entries(&self) -> io::Result<Vec<Entry>> {
        use std::os::windows::fs::MetadataExt;
        // The handle keeps the folder in place while it is listed by path.
        let _held = &self.handle;
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&self.path)? {
            let entry = entry?;
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let attributes = metadata.file_attributes();
            let kind = if attributes & win::ATTRIBUTE_REPARSE_POINT != 0 {
                Kind::Link
            } else if metadata.is_dir() {
                Kind::Folder
            } else if metadata.is_file() {
                Kind::File
            } else {
                Kind::Special
            };
            entries.push(Entry {
                name: entry.file_name(),
                kind,
                size: if kind == Kind::File {
                    metadata.len()
                } else {
                    0
                },
                mtime: mtime_ms(&metadata),
            });
        }
        Ok(entries)
    }
}
