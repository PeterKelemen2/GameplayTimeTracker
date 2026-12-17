//! The folders of this machine that the save path check needs, read from the OS, best effort
//! ([ADR 0028] § The save path check). A folder the OS does not report is left out; the check
//! adds the usual names under the home folder itself.
//!
//! - Windows: the Known Folders API (`SHGetKnownFolderPath`), as the v2 importer uses it.
//! - Linux: the home folder, the `XDG_*_HOME` folders (or their defaults) and the XDG user folders
//!   that `xdg-user-dirs` names (`~/.config/user-dirs.dirs`), through the `dirs` crate.
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::path::PathBuf;

use super::save_path::KnownFolders;
use crate::games::validate::Platform;

fn text(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

/// The known folders of the current user. Blocking only in the sense that it reads a small file
/// on Linux; cheap enough to call from async code.
#[cfg(windows)]
pub(crate) fn from_os() -> KnownFolders {
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_LocalAppData,
        FOLDERID_LocalAppDataLow, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile,
        FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_Public,
        FOLDERID_RoamingAppData, FOLDERID_SavedGames, FOLDERID_UserProfiles, FOLDERID_Videos,
        FOLDERID_Windows,
    };

    use crate::legacy::known_folder;

    let get = |id: &windows_sys::core::GUID| known_folder(id).map(text);
    let user_folders = [
        &FOLDERID_Desktop,
        &FOLDERID_Documents,
        &FOLDERID_Downloads,
        &FOLDERID_Music,
        &FOLDERID_Pictures,
        &FOLDERID_Videos,
        &FOLDERID_SavedGames,
        &FOLDERID_RoamingAppData,
        &FOLDERID_LocalAppData,
        &FOLDERID_LocalAppDataLow,
    ]
    .into_iter()
    .filter_map(get)
    .collect();
    let shared_folders = [
        &FOLDERID_ProgramFiles,
        &FOLDERID_ProgramFilesX86,
        &FOLDERID_ProgramData,
        &FOLDERID_UserProfiles,
        &FOLDERID_Public,
    ]
    .into_iter()
    .filter_map(get)
    .collect();
    KnownFolders {
        platform: Platform::Windows,
        home: get(&FOLDERID_Profile),
        user_folders,
        windows_folder: get(&FOLDERID_Windows).or_else(|| Some(r"C:\Windows".to_owned())),
        shared_folders,
    }
}

/// The known folders of the current user. Reads `~/.config/user-dirs.dirs`, a small file.
#[cfg(unix)]
pub(crate) fn from_os() -> KnownFolders {
    let user_folders = [
        dirs::desktop_dir(),
        dirs::document_dir(),
        dirs::download_dir(),
        dirs::audio_dir(),
        dirs::picture_dir(),
        dirs::video_dir(),
        dirs::template_dir(),
        dirs::public_dir(),
        dirs::config_dir(),
        dirs::data_dir(),
        dirs::state_dir(),
        dirs::cache_dir(),
    ]
    .into_iter()
    .flatten()
    .map(text)
    .collect();
    KnownFolders {
        platform: Platform::Unix,
        home: dirs::home_dir().map(text),
        user_folders,
        windows_folder: None,
        shared_folders: Vec::new(),
    }
}

/// Neither Windows nor Unix: only the fixed rules.
#[cfg(not(any(unix, windows)))]
pub(crate) fn from_os() -> KnownFolders {
    KnownFolders {
        platform: Platform::NATIVE,
        home: None,
        user_folders: Vec::new(),
        windows_folder: None,
        shared_folders: Vec::new(),
    }
}
