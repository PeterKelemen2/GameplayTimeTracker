//! Where v2 kept its files and its Startup shortcut (docs/legacy-import.md § Detection, [ADR 0027]).
//!
//! v2 ran on Windows only. Its folder is `<Documents>\Gameplay Time Tracker\`, and it started at
//! login through `<Startup>\Gameplay Time Tracker.lnk`. Both folders come from the Known Folders
//! API, because users can move them; the OS gives these paths, not the page. On other platforms
//! there is neither, and the functions here return `None`.
//!
//! The Windows calls are small and `cfg`-gated; the rest takes the folder as a parameter, so the
//! tests run it everywhere.
//!
//! [ADR 0027]: ../../../../docs/decisions/0027-v2-importer-in-m3.md

use std::path::{Path, PathBuf};

use super::files::is_plain_file;
use crate::error::{CoreError, CoreResult};

/// The folder name under `Documents`: v2's assembly name, with spaces.
pub const V2_FOLDER_NAME: &str = "Gameplay Time Tracker";

/// v2's Startup shortcut, by exactly this name.
pub const STARTUP_SHORTCUT_NAME: &str = "Gameplay Time Tracker.lnk";

/// v2's folder inside a `Documents` folder.
pub(super) fn v2_folder_in(documents: &Path) -> PathBuf {
    documents.join(V2_FOLDER_NAME)
}

/// The Startup shortcut in `startup`, if it is there as a regular file. A link, a junction, a
/// folder or anything else by that name is not v2's shortcut, and is left alone.
pub(super) fn startup_shortcut_in(startup: &Path) -> Option<PathBuf> {
    let path = startup.join(STARTUP_SHORTCUT_NAME);
    std::fs::symlink_metadata(&path)
        .ok()
        .filter(is_plain_file)
        .map(|_| path)
}

/// Deletes the shortcut at `path`, which [`startup_shortcut_in`] found, after checking again that
/// it is a regular file named [`STARTUP_SHORTCUT_NAME`]. Blocking.
pub(super) fn delete_shortcut(path: &Path) -> CoreResult<()> {
    let refuse =
        || CoreError::invalid_field("shortcut", "The old Startup shortcut was not deleted");
    if path.file_name().and_then(|n| n.to_str()) != Some(STARTUP_SHORTCUT_NAME) {
        return Err(refuse());
    }
    let metadata = std::fs::symlink_metadata(path)?;
    if !is_plain_file(&metadata) {
        return Err(refuse());
    }
    std::fs::remove_file(path)?;
    Ok(())
}

/// The user's `Documents` folder (`FOLDERID_Documents`).
#[cfg(windows)]
pub(super) fn documents_folder() -> Option<PathBuf> {
    known_folders::path(&windows_sys::Win32::UI::Shell::FOLDERID_Documents)
}

/// No `Documents` folder of v2's on other platforms.
#[cfg(not(windows))]
pub(super) const fn documents_folder() -> Option<PathBuf> {
    None
}

/// The user's Startup folder (`FOLDERID_Startup`).
#[cfg(windows)]
pub(super) fn startup_folder() -> Option<PathBuf> {
    known_folders::path(&windows_sys::Win32::UI::Shell::FOLDERID_Startup)
}

/// No Startup folder on other platforms.
#[cfg(not(windows))]
pub(super) const fn startup_folder() -> Option<PathBuf> {
    None
}

/// The path of a known folder (`FOLDERID_*`), or `None` if the OS has none for this user. The
/// save path check of backups reads its folders with it too.
#[cfg(windows)]
pub(crate) fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    known_folders::path(id)
}

#[cfg(windows)]
mod known_folders {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    use windows_sys::core::{GUID, PWSTR};

    /// The path of a known folder, or `None` if the OS has none for this user.
    #[allow(unsafe_code)]
    pub(super) fn path(id: &GUID) -> Option<PathBuf> {
        let mut raw: PWSTR = std::ptr::null_mut();
        // SAFETY: `id` points to a valid GUID, a null token means the current user, and `raw`
        // receives a NUL-terminated UTF-16 string that the OS allocated with `CoTaskMemAlloc`.
        let hr = unsafe {
            SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, std::ptr::null_mut(), &mut raw)
        };
        let path = if hr >= 0 && !raw.is_null() {
            // SAFETY: on success `raw` is a valid NUL-terminated string; the length stops at the
            // NUL, and the slice lives only until the copy into the `OsString`.
            let wide = unsafe {
                let len = (0..).take_while(|&i| *raw.add(i) != 0).count();
                std::slice::from_raw_parts(raw, len)
            };
            Some(PathBuf::from(OsString::from_wide(wide)))
        } else {
            None
        };
        // SAFETY: the function asks the caller to free the buffer, on failure too; freeing null
        // does nothing.
        unsafe { CoTaskMemFree(raw.cast_const().cast()) };
        path
    }
}
