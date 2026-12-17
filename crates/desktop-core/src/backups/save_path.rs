//! The save path check ([ADR 0028] § The save path check): one pure function that decides
//! whether a folder may be a game's save folder. The picker, both imports and an exact restore
//! call it.
//!
//! It compares paths as text, after it removes `.` segments, empty segments and trailing
//! separators. A `..` segment, a relative path, and on Windows a path without a drive are refused
//! as invalid. On Windows it ignores case. It never touches the file system: the home folder,
//! the known folders, the data folder and the backups root come in a [`SavePathContext`], from
//! the OS and from the core, never from the page. The tests run the Windows and the Linux rules
//! on every platform.
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use serde::Serialize;

use crate::games::validate::Platform;

/// Why a save path was refused: the `reason` in the details of `backups.save_path_rejected`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SavePathReason {
    /// A file-system root or a drive root.
    Root,
    /// The user's home folder, or a folder that contains it.
    Home,
    /// A well-known user folder itself (Documents, `~/.config`, …).
    UserFolder,
    /// An OS folder or a folder inside it.
    SystemFolder,
    /// A shared top-level folder itself (`Program Files`, `/mnt`, …).
    SharedFolder,
    /// A Wine prefix's `drive_c`, its `users` folder, a user's folder there, or one of that
    /// user's well-known folders.
    WinePrefix,
    /// GTT's data folder or the backups root: equal, inside, or containing it.
    GttData,
}

impl SavePathReason {
    /// The reason code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Home => "home",
            Self::UserFolder => "user_folder",
            Self::SystemFolder => "system_folder",
            Self::SharedFolder => "shared_folder",
            Self::WinePrefix => "wine_prefix",
            Self::GttData => "gtt_data",
        }
    }

    /// The text for the user. Fixed: never the path.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Root => {
                "A drive or file-system root cannot be a save folder. Choose the game's own save folder"
            }
            Self::Home => {
                "The home folder, or a folder that contains it, cannot be a save folder. Choose the game's own save folder"
            }
            Self::UserFolder => {
                "This folder holds much more than one game's saves. Choose the game's own folder inside it"
            }
            Self::SystemFolder => "A system folder cannot be a save folder",
            Self::SharedFolder => {
                "This folder is shared by many programs. Choose the game's own folder inside it"
            }
            Self::WinePrefix => {
                "This folder of a Wine prefix holds much more than one game's saves. Choose the game's own folder inside it"
            }
            Self::GttData => {
                "Gameplay Time Tracker's own data folder or backups folder cannot be a save folder"
            }
        }
    }
}

/// The outcome of a refused check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SavePathError {
    /// The text is no absolute path, has no drive (Windows), or has a `..` segment.
    Invalid,
    /// The path is a well-formed path that may not be a save folder.
    Rejected(SavePathReason),
}

/// The folders of this machine that the check needs, from the OS ([`super::known`]). Every field
/// is optional or may be empty: a folder the OS does not report is simply not compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KnownFolders {
    /// Whose rules apply.
    pub(crate) platform: Platform,
    /// The user's home folder.
    pub(crate) home: Option<String>,
    /// Well-known user folders, as the OS reports them (Known Folders on Windows, the XDG folders
    /// on Linux). The check adds the usual ones under `home` itself.
    pub(crate) user_folders: Vec<String>,
    /// The Windows folder (`C:\Windows`). Windows only.
    pub(crate) windows_folder: Option<String>,
    /// Shared top-level folders the OS reports: `Program Files`, `ProgramData`, the folder of all
    /// user profiles, the public profile. Windows only; the Linux list is fixed.
    pub(crate) shared_folders: Vec<String>,
}

/// Everything the check compares a path with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SavePathContext {
    pub(crate) known: KnownFolders,
    /// GTT's data folder: the folder of the database.
    pub(crate) data_folder: String,
    /// The backups root.
    pub(crate) backups_root: String,
}

/// The Linux OS folders: refused, and every folder inside them, except inside the home folder.
const LINUX_SYSTEM_FOLDERS: &[&str] = &[
    "/usr", "/etc", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/boot", "/dev",
    "/proc", "/sys", "/run", "/var",
];

/// The Linux shared top-level folders: refused themselves; a folder inside them is allowed.
const LINUX_SHARED_FOLDERS: &[&str] = &["/home", "/opt", "/srv", "/media", "/mnt", "/tmp"];

/// The well-known folders under a Linux home folder, besides the XDG user folders that the OS
/// names. The English XDG defaults are refused too, whatever `xdg-user-dirs` says.
const LINUX_HOME_FOLDERS: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Music",
    "Pictures",
    "Videos",
    "Templates",
    "Public",
    ".config",
    ".local",
    ".local/share",
    ".local/state",
    ".cache",
];

/// The well-known folders of a Windows user profile, and of a Wine prefix's user, relative to
/// the profile.
const WINDOWS_PROFILE_FOLDERS: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Music",
    "Pictures",
    "Videos",
    "Saved Games",
    "AppData",
    "AppData/Roaming",
    "AppData/Local",
    "AppData/LocalLow",
];

/// The shared folders on the system drive of Windows, relative to the drive.
const WINDOWS_SHARED_FOLDERS: &[&str] = &[
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
    "Users",
    "Users/Public",
];

/// A path as its parts. On Unix every part is a name; on Windows the first is the drive (`c:`).
/// On Windows every part is lower-case, so that two paths compare without regard to case.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Parts(Vec<String>);

impl Parts {
    /// The path of `text`, or `None` if it is no absolute path, has a `..` segment, or (on
    /// Windows) does not start with a drive.
    fn parse(text: &str, platform: Platform) -> Option<Self> {
        match platform {
            Platform::Unix => {
                let rest = text.strip_prefix('/')?;
                Self::names(rest.split('/'), Vec::new(), false)
            }
            Platform::Windows => {
                let mut chars = text.chars();
                let drive = chars.next().filter(char::is_ascii_alphabetic)?;
                if chars.next() != Some(':') {
                    return None;
                }
                let rest = chars.as_str();
                // `C:` alone is the drive's current folder, not its root: refused as relative.
                if !rest.starts_with(['\\', '/']) {
                    return None;
                }
                let first = format!("{}:", drive.to_ascii_lowercase());
                Self::names(rest.split(['\\', '/']), vec![first], true)
            }
        }
    }

    fn names<'a>(
        segments: impl Iterator<Item = &'a str>,
        mut parts: Vec<String>,
        fold: bool,
    ) -> Option<Self> {
        for segment in segments {
            match segment {
                "" | "." => {}
                ".." => return None,
                name if fold => parts.push(name.to_lowercase()),
                name => parts.push(name.to_owned()),
            }
        }
        Some(Self(parts))
    }

    /// `self` joined with the `/`-separated `relative` path.
    fn join(&self, relative: &str, fold: bool) -> Self {
        let mut parts = self.0.clone();
        for name in relative.split('/') {
            parts.push(if fold {
                name.to_lowercase()
            } else {
                name.to_owned()
            });
        }
        Self(parts)
    }

    /// Whether `self` is `other` or a folder inside it.
    fn is_within(&self, other: &Self) -> bool {
        self.0.starts_with(&other.0)
    }

    /// Whether `self` is a root: `/`, or a drive root on Windows.
    fn is_root(&self, platform: Platform) -> bool {
        match platform {
            Platform::Unix => self.0.is_empty(),
            Platform::Windows => self.0.len() <= 1,
        }
    }
}

/// Checks a save path. See the module documentation and [ADR 0028] for the rules; the first rule
/// that refuses the path names the reason, in this order: `root`, `home`, `user_folder`,
/// `system_folder`, `shared_folder`, `wine_prefix`, `gtt_data`.
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
pub(crate) fn check_save_path(path: &str, context: &SavePathContext) -> Result<(), SavePathError> {
    let known = &context.known;
    let platform = known.platform;
    let fold = platform == Platform::Windows;
    let parse = |text: &str| Parts::parse(text, platform);
    let path = parse(path).ok_or(SavePathError::Invalid)?;
    let reject = |reason| Err(SavePathError::Rejected(reason));

    if path.is_root(platform) {
        return reject(SavePathReason::Root);
    }

    let home = known.home.as_deref().and_then(parse);
    if home.as_ref().is_some_and(|home| home.is_within(&path)) {
        return reject(SavePathReason::Home);
    }

    let profile_folders = match platform {
        Platform::Unix => LINUX_HOME_FOLDERS,
        Platform::Windows => WINDOWS_PROFILE_FOLDERS,
    };
    let mut user_folders: Vec<Parts> = known
        .user_folders
        .iter()
        .filter_map(|text| parse(text))
        .collect();
    if let Some(home) = &home {
        user_folders.extend(profile_folders.iter().map(|rel| home.join(rel, fold)));
    }
    if user_folders.contains(&path) {
        return reject(SavePathReason::UserFolder);
    }

    let inside_home = home.as_ref().is_some_and(|home| path.is_within(home));
    let system_folders: Vec<Parts> = match platform {
        Platform::Unix => LINUX_SYSTEM_FOLDERS
            .iter()
            .filter_map(|t| parse(t))
            .collect(),
        Platform::Windows => known
            .windows_folder
            .as_deref()
            .and_then(parse)
            .into_iter()
            .collect(),
    };
    if !inside_home && system_folders.iter().any(|folder| path.is_within(folder)) {
        return reject(SavePathReason::SystemFolder);
    }

    let shared_folders: Vec<Parts> = match platform {
        Platform::Unix => LINUX_SHARED_FOLDERS
            .iter()
            .filter_map(|t| parse(t))
            .collect(),
        Platform::Windows => {
            let mut folders: Vec<Parts> = known
                .shared_folders
                .iter()
                .filter_map(|text| parse(text))
                .collect();
            // The usual names on the system drive, in case the OS reported none of them.
            if let Some(drive) = known
                .windows_folder
                .as_deref()
                .and_then(parse)
                .and_then(|windows| windows.0.first().cloned())
            {
                let drive = Parts(vec![drive]);
                folders.extend(
                    WINDOWS_SHARED_FOLDERS
                        .iter()
                        .map(|rel| drive.join(rel, fold)),
                );
            }
            folders
        }
    };
    if shared_folders.contains(&path) {
        return reject(SavePathReason::SharedFolder);
    }

    if is_wine_prefix_folder(&path) {
        return reject(SavePathReason::WinePrefix);
    }

    for gtt in [&context.data_folder, &context.backups_root] {
        if parse(gtt).is_some_and(|gtt| path.is_within(&gtt) || gtt.is_within(&path)) {
            return reject(SavePathReason::GttData);
        }
    }
    Ok(())
}

/// Whether `path` is a Wine prefix's `drive_c`, `drive_c/users`, `drive_c/users/<name>`, or one
/// of that user's well-known folders. Wine ignores case, so this does too, on every platform.
fn is_wine_prefix_folder(path: &Parts) -> bool {
    let lower: Vec<String> = path.0.iter().map(|p| p.to_lowercase()).collect();
    lower.iter().enumerate().any(|(i, part)| {
        if part != "drive_c" {
            return false;
        }
        let rest = &lower[i + 1..];
        match rest {
            [] => true,
            [users, ..] if users != "users" => false,
            [_] | [_, _] => true,
            [_, _, folder @ ..] => {
                let folder = folder.join("/");
                WINDOWS_PROFILE_FOLDERS
                    .iter()
                    .any(|known| known.to_lowercase() == folder)
            }
        }
    })
}

/// Whether `path` is a file-system or drive root, or a system folder by the rules of
/// [`check_save_path`]: the checks that a new backups root must pass too ([ADR 0030] § Moving
/// the root). `None` when it is neither; an invalid path is [`SavePathError::Invalid`].
///
/// [ADR 0030]: ../../../../docs/decisions/0030-the-backups-root-and-moving-it.md
pub(crate) fn root_or_system_folder(
    path: &str,
    known: &KnownFolders,
) -> Result<Option<SavePathReason>, SavePathError> {
    let platform = known.platform;
    let parse = |text: &str| Parts::parse(text, platform);
    let path = parse(path).ok_or(SavePathError::Invalid)?;
    if path.is_root(platform) {
        return Ok(Some(SavePathReason::Root));
    }
    let home = known.home.as_deref().and_then(parse);
    let inside_home = home.as_ref().is_some_and(|home| path.is_within(home));
    let system = match platform {
        Platform::Unix => LINUX_SYSTEM_FOLDERS
            .iter()
            .filter_map(|t| parse(t))
            .any(|folder| path.is_within(&folder)),
        Platform::Windows => known
            .windows_folder
            .as_deref()
            .and_then(parse)
            .is_some_and(|folder| path.is_within(&folder)),
    };
    Ok((system && !inside_home).then_some(SavePathReason::SystemFolder))
}

/// How two absolute paths relate, compared as text by the rules of [`check_save_path`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Relation {
    Same,
    /// The first is inside the second.
    Inside,
    /// The first contains the second.
    Contains,
    Apart,
}

/// How `a` relates to `b`. `None` when either is no valid absolute path.
pub(crate) fn relation(a: &str, b: &str, platform: Platform) -> Option<Relation> {
    let a = Parts::parse(a, platform)?;
    let b = Parts::parse(b, platform)?;
    Some(if a == b {
        Relation::Same
    } else if a.is_within(&b) {
        Relation::Inside
    } else if b.is_within(&a) {
        Relation::Contains
    } else {
        Relation::Apart
    })
}
