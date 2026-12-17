//! The walk of a save folder ([ADR 0028] § Creating a snapshot, step 2).
//!
//! The walk starts from a [`Folder`] handle on the save folder and opens each subfolder from the
//! handle of its parent ([`super::folder`]), never by a path string and never through a link. It
//! keeps the regular files in the scope of the globs, and skips, counts and lists (at most
//! [`MAX_LISTED`]) links, special files, paths that break the path rules ([`super::paths`]),
//! case clashes and folders it cannot open. Files that cannot be opened are found later, when
//! they are read, and skipped as `unreadable` then. A name that ends in `.gtt-restore.tmp` (the
//! leftover of a restore that crashed, [`RESTORE_TMP_SUFFIX`]) is skipped silently: it is neither
//! kept, nor counted, nor listed.
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};

use serde::{Deserialize, Serialize};

use super::BackupFailure;
use super::config::GlobScope;
use super::folder::{Folder, Kind, OpenError};
use super::paths::{case_key, check_relative_path};
use super::restore::RESTORE_TMP_SUFFIX;
use crate::error::{CoreError, CoreResult};

/// The most files a snapshot takes: the cloud's limit for one manifest.
pub const MAX_FILES: usize = 100_000;

/// The most skipped files that a snapshot lists. All are counted.
pub const MAX_LISTED: usize = 100;

/// Why the walk skipped a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotSkipReason {
    /// A symbolic link, a junction or another reparse point. A link to a folder is not entered.
    Link,
    /// A FIFO, a socket or a device.
    Special,
    /// The relative path breaks the path rules of the cloud: it could not be restored on Windows.
    InvalidPath,
    /// The path differs only in case from one that comes before it in sorted order.
    CaseClash,
    /// The file (or its folder) could not be opened or read.
    Unreadable,
}

/// A skipped file, as the snapshot lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SnapshotSkippedFile {
    /// `/`-separated. A name that is no valid Unicode is shown with U+FFFD in its place.
    pub relative_path: String,
    pub reason: SnapshotSkipReason,
}

/// The skipped files: all counted, the first [`MAX_LISTED`] listed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Skipped {
    pub(crate) listed: Vec<SnapshotSkippedFile>,
    pub(crate) count: u64,
}

impl Skipped {
    pub(crate) fn add(&mut self, relative_path: String, reason: SnapshotSkipReason) {
        self.count += 1;
        if self.listed.len() < MAX_LISTED {
            self.listed.push(SnapshotSkippedFile {
                relative_path,
                reason,
            });
        }
    }
}

/// A folder that the walk found: its name in its parent, and its parent's index. The save folder
/// itself is index 0, with no parent.
#[derive(Debug, Clone)]
pub(crate) struct FolderNode {
    pub(crate) parent: Option<usize>,
    pub(crate) name: OsString,
}

/// A file that the walk keeps.
#[derive(Debug, Clone)]
pub(crate) struct WalkedFile {
    pub(crate) relative_path: String,
    /// The index of its folder in [`Walk::folders`].
    pub(crate) folder: usize,
    pub(crate) name: OsString,
    pub(crate) size: u64,
    pub(crate) mtime: i64,
}

/// What the walk found.
#[derive(Debug, Default)]
pub(crate) struct Walk {
    pub(crate) folders: Vec<FolderNode>,
    /// In `relative_path` order (byte order).
    pub(crate) files: Vec<WalkedFile>,
    pub(crate) skipped: Skipped,
}

impl Walk {
    /// The indexes of the folders from the save folder (excluded) down to `folder` (included).
    pub(crate) fn chain(&self, folder: usize) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut current = Some(folder);
        while let Some(index) = current {
            let node = &self.folders[index];
            if node.parent.is_none() {
                break;
            }
            chain.push(index);
            current = node.parent;
        }
        chain.reverse();
        chain
    }
}

/// The relative path of `name` in the folder at `prefix`, or `None` when the name is no valid
/// Unicode.
fn join(prefix: &str, name: &OsStr) -> Option<String> {
    let name = name.to_str()?;
    Some(if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    })
}

fn join_lossy(prefix: &str, name: &OsStr) -> String {
    let name = name.to_string_lossy();
    if prefix.is_empty() {
        name.into_owned()
    } else {
        format!("{prefix}/{name}")
    }
}

/// Walks the folder `root`. `max_files` is [`MAX_FILES`] outside tests. Blocking.
///
/// # Errors
///
/// - `backups.too_many_files` when more than `max_files` files are in the scope
/// - `backups.nothing_to_back_up` when no file is in the scope
/// - `backups.save_path_missing` when the save folder itself cannot be listed
pub(crate) fn walk(root: &Folder, scope: &GlobScope, max_files: usize) -> CoreResult<Walk> {
    let mut walk = Walk {
        folders: vec![FolderNode {
            parent: None,
            name: OsString::new(),
        }],
        ..Walk::default()
    };
    let entries = root
        .entries()
        .map_err(|_| CoreError::from(BackupFailure::SavePathMissing))?;
    // Depth first: a folder's handle stays open only while its subfolders are walked.
    let mut files = Vec::new();
    visit(
        &mut walk, &mut files, root, 0, "", entries, scope, max_files, 0,
    )?;
    files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    drop_case_clashes(&mut files, &mut walk.skipped);
    if files.is_empty() {
        return Err(BackupFailure::NothingToBackUp.into());
    }
    walk.files = files;
    Ok(walk)
}

/// How deep the walk goes. Deeper folders are skipped as unreadable: no real save folder nests
/// this deep, and the cloud's 1024-byte path limit is reached long before.
const MAX_DEPTH: usize = 256;

#[allow(clippy::too_many_arguments)]
fn visit(
    walk: &mut Walk,
    files: &mut Vec<WalkedFile>,
    folder: &Folder,
    index: usize,
    prefix: &str,
    mut entries: Vec<super::folder::Entry>,
    scope: &GlobScope,
    max_files: usize,
    depth: usize,
) -> CoreResult<()> {
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for entry in entries {
        let Some(path) = join(prefix, &entry.name) else {
            // A name that is no Unicode cannot be stored: listed as an invalid path.
            if entry.kind != Kind::Folder {
                walk.skipped.add(
                    join_lossy(prefix, &entry.name),
                    SnapshotSkipReason::InvalidPath,
                );
            } else {
                walk.skipped.add(
                    format!("{}/", join_lossy(prefix, &entry.name)),
                    SnapshotSkipReason::InvalidPath,
                );
            }
            continue;
        };
        match entry.kind {
            Kind::Folder => {
                if depth + 1 >= MAX_DEPTH {
                    walk.skipped
                        .add(format!("{path}/"), SnapshotSkipReason::Unreadable);
                    continue;
                }
                let sub = match folder.open_folder(&entry.name) {
                    Ok(sub) => sub,
                    Err(OpenError::Link) => {
                        if scope.contains(&path) {
                            walk.skipped.add(path, SnapshotSkipReason::Link);
                        }
                        continue;
                    }
                    Err(OpenError::WrongKind | OpenError::Io(_)) => {
                        walk.skipped
                            .add(format!("{path}/"), SnapshotSkipReason::Unreadable);
                        continue;
                    }
                };
                let sub_entries = match sub.entries() {
                    Ok(entries) => entries,
                    Err(_) => {
                        walk.skipped
                            .add(format!("{path}/"), SnapshotSkipReason::Unreadable);
                        continue;
                    }
                };
                let sub_index = walk.folders.len();
                walk.folders.push(FolderNode {
                    parent: Some(index),
                    name: entry.name,
                });
                visit(
                    walk,
                    files,
                    &sub,
                    sub_index,
                    &path,
                    sub_entries,
                    scope,
                    max_files,
                    depth + 1,
                )?;
            }
            kind => {
                // A restore's leftover: never part of a snapshot, and not worth a line.
                if !scope.contains(&path) || path.ends_with(RESTORE_TMP_SUFFIX) {
                    continue;
                }
                match kind {
                    Kind::Link => walk.skipped.add(path, SnapshotSkipReason::Link),
                    Kind::Special => walk.skipped.add(path, SnapshotSkipReason::Special),
                    _ if check_relative_path(&path).is_err() => {
                        walk.skipped.add(path, SnapshotSkipReason::InvalidPath);
                    }
                    _ => {
                        if files.len() >= max_files {
                            return Err(BackupFailure::TooManyFiles.into());
                        }
                        files.push(WalkedFile {
                            relative_path: path,
                            folder: index,
                            name: entry.name,
                            size: entry.size,
                            mtime: entry.mtime,
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

/// Drops the files whose path clashes on Windows with one before it in sorted order: the same
/// path in another case, or a file named as a folder of another path (`a` and `A/b`).
fn drop_case_clashes(files: &mut Vec<WalkedFile>, skipped: &mut Skipped) {
    let mut file_keys: HashSet<String> = HashSet::new();
    let mut folder_keys: HashSet<String> = HashSet::new();
    files.retain(|file| {
        let key = case_key(&file.relative_path);
        let folders: Vec<&str> = key.match_indices('/').map(|(at, _)| &key[..at]).collect();
        let clash = file_keys.contains(&key)
            || folder_keys.contains(&key)
            || folders.iter().any(|folder| file_keys.contains(*folder));
        if clash {
            skipped.add(file.relative_path.clone(), SnapshotSkipReason::CaseClash);
            return false;
        }
        for folder in folders {
            folder_keys.insert(folder.to_owned());
        }
        file_keys.insert(key);
        true
    });
}
