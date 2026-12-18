//! The fallback file for Linux systems without a Secret Service provider (desktop.md § Settings).
//!
//! One JSON file, `secrets.json` next to the database, holds every entry:
//! `{"version":1,"entries":{"sgdb_api_key":"…"}}`. Only file permissions protect it, and the UI
//! says so.
//!
//! **Writing.** Every write makes a new temporary file in the same folder, writes it, `fsync`s it,
//! and renames it over `secrets.json`, then `fsync`s the folder. A reader sees the old file or the
//! new one, never a part. The temporary file is created in one step with `open(O_CREAT | O_EXCL |
//! O_NOFOLLOW | O_CLOEXEC, 0600)`: it never exists with wider permissions, and nothing `chmod`s it
//! later. `O_EXCL` refuses a name that exists, a planted symlink too. The rename replaces a symlink
//! at `secrets.json` itself and never writes through it.
//!
//! **Reading.** The file is opened with `O_NOFOLLOW` (and `O_NONBLOCK`, so a FIFO cannot hang the
//! open), and checked on the open descriptor (`fstat`). The read is refused, and the file is left
//! as it is, when it:
//!
//! - is a symbolic link,
//! - is not a regular file,
//! - belongs to another user than the effective user of the app, or
//! - has any group or other permission bit (`mode & 0o077`).
//!
//! It is refused, not repaired: a file that others could read may have leaked the key, so the user
//! is told to remove the key and save it again (a new one, ideally). Saving or removing the key
//! replaces or deletes the file, so both work on a refused file; entries other than the one saved
//! are dropped with it.
//!
//! A damaged file (not JSON, an unknown version, larger than [`MAX_FILE_LEN`]) is refused in the
//! same way. The JSON parser's error is never logged: it can quote the file's content.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{SecretKey, SecretName};
use crate::error::{CoreError, CoreResult};

/// The format version of the file.
const VERSION: u32 = 1;

/// The largest file that is read. A few keys and tokens need far less.
pub(crate) const MAX_FILE_LEN: u64 = 64 * 1024;

/// The mode of the file and of its temporary files.
const MODE: u32 = 0o600;

/// The fixed reasons of [`CoreError::SecretFileRejected`].
pub(crate) mod reason {
    pub(crate) const SYMLINK: &str = "the secrets file is a symbolic link";
    pub(crate) const NOT_A_FILE: &str = "the secrets file is not a regular file";
    pub(crate) const OTHER_OWNER: &str = "the secrets file belongs to another user";
    pub(crate) const WIDE_MODE: &str = "other users could read or change the secrets file";
    pub(crate) const TOO_LARGE: &str = "the secrets file is too large";
    pub(crate) const DAMAGED: &str = "the secrets file is damaged";
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contents {
    version: u32,
    entries: BTreeMap<String, Zeroizing<String>>,
}

/// The fallback file at one path.
#[derive(Debug, Clone)]
pub(crate) struct FileStore {
    path: PathBuf,
}

impl FileStore {
    /// The file at `path`. Nothing is read or created until a call needs it.
    pub(crate) fn new(path: PathBuf) -> Option<Self> {
        Some(Self { path })
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The entry `name`, or `None` if the file or the entry does not exist. Refused (see the
    /// module documentation) as [`CoreError::SecretFileRejected`].
    pub(crate) fn get(&self, name: SecretName) -> CoreResult<Option<SecretKey>> {
        let Some(mut contents) = self.read()? else {
            return Ok(None);
        };
        let Some(value) = contents.entries.remove(&*name.as_str()) else {
            return Ok(None);
        };
        SecretKey::from_stored(name, value)
            .map(Some)
            .ok_or(CoreError::SecretFileRejected {
                reason: reason::DAMAGED,
            })
    }

    /// Stores the entry `name`, keeping the other entries of a file that can be read. A file that
    /// is refused is replaced.
    pub(crate) fn set(&self, name: SecretName, key: &SecretKey) -> CoreResult<()> {
        let mut contents = self.read_or_replace()?;
        contents.entries.insert(
            name.as_str().into_owned(),
            Zeroizing::new(key.expose().to_owned()),
        );
        self.write(&contents)
    }

    /// Deletes the entry `name`. The file goes when its last entry does, or when it is refused.
    /// No file or no entry is not an error.
    pub(crate) fn remove(&self, name: SecretName) -> CoreResult<()> {
        let mut contents = match self.read() {
            Ok(Some(contents)) => contents,
            Ok(None) => return Ok(()),
            Err(CoreError::SecretFileRejected { reason }) => {
                tracing::warn!(reason, "deleting the refused secrets file");
                return self.delete_file();
            }
            Err(error) => return Err(error),
        };
        if contents.entries.remove(&*name.as_str()).is_none() {
            return Ok(());
        }
        if contents.entries.is_empty() {
            self.delete_file()
        } else {
            self.write(&contents)
        }
    }

    fn read_or_replace(&self) -> CoreResult<Contents> {
        match self.read() {
            Ok(Some(contents)) => Ok(contents),
            Ok(None) => Ok(empty()),
            Err(CoreError::SecretFileRejected { reason }) => {
                tracing::warn!(reason, "replacing the refused secrets file");
                Ok(empty())
            }
            Err(error) => Err(error),
        }
    }

    fn read(&self) -> CoreResult<Option<Contents>> {
        let rejected = |reason| CoreError::SecretFileRejected { reason };
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(&self.path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
                return Err(rejected(reason::SYMLINK));
            }
            Err(error) => return Err(error.into()),
        };
        let metadata = file.metadata()?;
        check(
            &Facts {
                is_file: metadata.file_type().is_file(),
                uid: metadata.uid(),
                mode: metadata.mode(),
            },
            effective_uid(),
        )
        .map_err(rejected)?;
        let mut data = Zeroizing::new(Vec::new());
        file.take(MAX_FILE_LEN + 1).read_to_end(&mut data)?;
        if data.len() as u64 > MAX_FILE_LEN {
            return Err(rejected(reason::TOO_LARGE));
        }
        // The parser's error can quote the content: dropped unread.
        let contents: Contents =
            serde_json::from_slice(&data).map_err(|_| rejected(reason::DAMAGED))?;
        if contents.version != VERSION {
            return Err(rejected(reason::DAMAGED));
        }
        Ok(Some(contents))
    }

    fn write(&self, contents: &Contents) -> CoreResult<()> {
        let dir = self.dir();
        std::fs::create_dir_all(dir)?;
        let data =
            Zeroizing::new(
                serde_json::to_vec(contents).map_err(|_| CoreError::Internal {
                    detail: "cannot encode the secrets file".to_owned(),
                })?,
            );
        let (temp_path, mut temp) = create_temp(dir, &self.path)?;
        let written = temp
            .write_all(&data)
            .and_then(|()| temp.sync_all())
            .and_then(|()| {
                drop(temp);
                std::fs::rename(&temp_path, &self.path)
            });
        if let Err(error) = written {
            if let Err(cleanup) = std::fs::remove_file(&temp_path) {
                tracing::debug!(%cleanup, "cannot remove a temporary secrets file");
            }
            return Err(error.into());
        }
        sync_dir(dir)?;
        Ok(())
    }

    fn delete_file(&self) -> CoreResult<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => sync_dir(self.dir()).map_err(CoreError::from),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn dir(&self) -> &Path {
        self.path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
    }
}

fn empty() -> Contents {
    Contents {
        version: VERSION,
        entries: BTreeMap::new(),
    }
}

/// Creates `path` for writing with mode `0600` in one `open` call: `O_CREAT | O_EXCL` (`create_new`),
/// `O_NOFOLLOW` and `O_CLOEXEC`. Fails if anything, a symlink too, exists at `path`. The umask can
/// only take bits away, so the file is never wider than `0600`.
pub(crate) fn create_private(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(MODE)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

/// A new temporary file next to `target`, from [`create_private`]. A name that is taken (a stale
/// file, or one planted there) is skipped, never opened.
fn create_temp(dir: &Path, target: &Path) -> std::io::Result<(PathBuf, File)> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let stem = target
        .file_name()
        .map_or_else(|| "secrets".into(), |n| n.to_string_lossy().into_owned());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let mut last = None;
    for _ in 0..16 {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".{stem}.{}-{nanos}-{n}.tmp", std::process::id()));
        match create_private(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free temporary name")))
}

/// Makes a rename or a delete in `dir` durable.
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    File::open(dir)?.sync_all()
}

/// What [`check`] looks at, from `fstat` on the open file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Facts {
    pub(crate) is_file: bool,
    pub(crate) uid: u32,
    pub(crate) mode: u32,
}

/// Whether a file with these facts may be read by the user `euid`: a regular file of that user
/// with no group or other permission. The error is a fixed reason.
pub(crate) fn check(facts: &Facts, euid: u32) -> Result<(), &'static str> {
    if !facts.is_file {
        return Err(reason::NOT_A_FILE);
    }
    if facts.uid != euid {
        return Err(reason::OTHER_OWNER);
    }
    if facts.mode & 0o077 != 0 {
        return Err(reason::WIDE_MODE);
    }
    Ok(())
}

/// The effective user ID of the process: the owner that files it creates get.
#[allow(unsafe_code)]
pub(crate) fn effective_uid() -> u32 {
    // SAFETY: `geteuid` takes no arguments, touches no memory of ours and cannot fail.
    unsafe { libc::geteuid() }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef";
    const OTHER: &str = "fedcba9876543210fedcba9876543210";

    fn store(dir: &tempfile::TempDir) -> FileStore {
        FileStore::new(dir.path().join("secrets.json")).expect("unix")
    }

    fn key(text: &str) -> SecretKey {
        SecretKey::sgdb(text).expect("valid key")
    }

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path).expect("stat").mode() & 0o7777
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("read dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn rejected(result: CoreResult<impl std::fmt::Debug>) -> &'static str {
        match result {
            Err(CoreError::SecretFileRejected { reason }) => reason,
            other => panic!("expected a refused file, got {other:?}"),
        }
    }

    #[test]
    fn a_private_file_has_mode_0600_from_its_creation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("new");
        let file = create_private(&path).expect("create");
        // Checked before anything is written, and with no chmod anywhere in this module.
        assert_eq!(file.metadata().expect("fstat").mode() & 0o777, MODE);
        assert_eq!(mode(&path), MODE);
        // A second create of the same name fails: O_EXCL.
        let again = create_private(&path).expect_err("exists");
        assert_eq!(again.kind(), ErrorKind::AlreadyExists);
    }

    #[test]
    fn create_private_does_not_follow_a_planted_symlink() {
        let dir = tempfile::tempdir().expect("tempdir");
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "keep").expect("write");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&victim, &link).expect("symlink");
        assert!(create_private(&link).is_err());
        let dangling = dir.path().join("dangling");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &dangling).expect("symlink");
        assert!(create_private(&dangling).is_err());
        assert!(!dir.path().join("nowhere").exists());
        assert_eq!(std::fs::read_to_string(&victim).expect("read"), "keep");
    }

    #[test]
    fn set_get_and_remove_round_trip_with_mode_0600() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store(&dir);
        let name = SecretName::SgdbApiKey;
        assert!(store.get(name).expect("no file").is_none());
        store.remove(name).expect("removing nothing is fine");

        store.set(name, &key(KEY)).expect("set");
        assert_eq!(mode(store.path()), MODE);
        assert_eq!(store.get(name).expect("get").expect("set").expose(), KEY);
        assert_eq!(
            names_in(dir.path()),
            ["secrets.json"],
            "no temporary file left"
        );

        store.remove(name).expect("remove");
        assert!(
            !store.path().exists(),
            "the last entry takes the file with it"
        );
        assert!(store.get(name).expect("gone").is_none());
    }

    #[test]
    fn a_new_value_replaces_the_file_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store(&dir);
        let name = SecretName::SgdbApiKey;
        store.set(name, &key(KEY)).expect("set");
        let before = std::fs::metadata(store.path()).expect("stat").ino();
        // A reader that holds the old file keeps reading the old content.
        let mut old = File::open(store.path()).expect("open");
        store.set(name, &key(OTHER)).expect("replace");
        let after = std::fs::metadata(store.path()).expect("stat").ino();
        assert_ne!(before, after, "renamed over, not rewritten in place");
        let mut text = String::new();
        old.read_to_string(&mut text).expect("read old");
        assert!(text.contains(KEY));
        assert_eq!(store.get(name).expect("get").expect("set").expose(), OTHER);
        assert_eq!(mode(store.path()), MODE);
        assert_eq!(names_in(dir.path()), ["secrets.json"]);
    }

    #[test]
    fn a_symlink_is_refused_and_saving_replaces_the_link_not_its_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store(&dir);
        let name = SecretName::SgdbApiKey;
        // A target that would pass every other check.
        let target = dir.path().join("elsewhere.json");
        let file = create_private(&target).expect("create");
        drop(file);
        std::fs::write(
            &target,
            format!(r#"{{"version":1,"entries":{{"sgdb_api_key":"{KEY}"}}}}"#),
        )
        .expect("write");
        std::os::unix::fs::symlink(&target, store.path()).expect("symlink");

        assert_eq!(rejected(store.get(name)), reason::SYMLINK);
        store.set(name, &key(OTHER)).expect("set replaces the link");
        assert!(
            !std::fs::symlink_metadata(store.path())
                .expect("stat")
                .file_type()
                .is_symlink()
        );
        assert_eq!(store.get(name).expect("get").expect("set").expose(), OTHER);
        let untouched = std::fs::read_to_string(&target).expect("read target");
        assert!(untouched.contains(KEY) && !untouched.contains(OTHER));
    }

    #[test]
    fn a_file_others_can_read_is_refused_not_repaired() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store(&dir);
        let name = SecretName::SgdbApiKey;
        store.set(name, &key(KEY)).expect("set");
        for wide in [0o640, 0o604, 0o620, 0o602, 0o610, 0o601, 0o644, 0o666] {
            std::fs::set_permissions(store.path(), std::fs::Permissions::from_mode(wide))
                .expect("chmod (test setup)");
            assert_eq!(rejected(store.get(name)), reason::WIDE_MODE, "{wide:o}");
            assert_eq!(
                mode(store.path()),
                wide,
                "the read must not change the file"
            );
        }
        // Saving again writes a new 0600 file; removing deletes a refused file.
        store.set(name, &key(OTHER)).expect("set");
        assert_eq!(mode(store.path()), MODE);
        assert_eq!(store.get(name).expect("get").expect("set").expose(), OTHER);
        std::fs::set_permissions(store.path(), std::fs::Permissions::from_mode(0o644))
            .expect("chmod (test setup)");
        store.remove(name).expect("remove");
        assert!(!store.path().exists());
    }

    #[test]
    fn a_directory_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store(&dir);
        std::fs::create_dir(store.path()).expect("mkdir");
        std::fs::set_permissions(store.path(), std::fs::Permissions::from_mode(0o700))
            .expect("chmod (test setup)");
        assert_eq!(
            rejected(store.get(SecretName::SgdbApiKey)),
            reason::NOT_A_FILE
        );
    }

    #[test]
    fn ownership_and_type_checks() {
        let ok = Facts {
            is_file: true,
            uid: 1000,
            mode: 0o100_600,
        };
        assert_eq!(check(&ok, 1000), Ok(()));
        assert_eq!(
            check(
                &Facts {
                    mode: 0o100_400,
                    ..ok
                },
                1000
            ),
            Ok(())
        );
        assert_eq!(check(&ok, 1001), Err(reason::OTHER_OWNER));
        assert_eq!(check(&ok, 0), Err(reason::OTHER_OWNER));
        assert_eq!(
            check(
                &Facts {
                    is_file: false,
                    ..ok
                },
                1000
            ),
            Err(reason::NOT_A_FILE)
        );
        assert_eq!(
            check(
                &Facts {
                    mode: 0o100_640,
                    ..ok
                },
                1000
            ),
            Err(reason::WIDE_MODE)
        );
        assert_eq!(
            check(
                &Facts {
                    mode: 0o100_601,
                    ..ok
                },
                1000
            ),
            Err(reason::WIDE_MODE)
        );
    }

    #[test]
    fn damaged_files_are_refused_without_quoting_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store(&dir);
        let name = SecretName::SgdbApiKey;
        let cases: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            format!("not json {KEY}").into_bytes(),
            format!(r#"{{"version":1,"entries":{{"sgdb_api_key":"{KEY}"#).into_bytes(),
            format!(r#"{{"version":2,"entries":{{"sgdb_api_key":"{KEY}"}}}}"#).into_bytes(),
            format!(r#"{{"version":1,"entries":{{"sgdb_api_key":42}},"x":"{KEY}"}}"#).into_bytes(),
            br#"{"version":1,"entries":{"sgdb_api_key":"bad key\u0000"}}"#.to_vec(),
            vec![b' '; usize::try_from(MAX_FILE_LEN).expect("fits") + 1],
            vec![0xff, 0xfe, 0x00],
        ];
        for content in cases {
            let _ = std::fs::remove_file(store.path());
            let mut file = create_private(store.path()).expect("create");
            file.write_all(&content).expect("write");
            drop(file);
            let error = store.get(name).expect_err("refused");
            let text = format!("{error} {error:?}");
            assert!(!text.contains(KEY), "{text}");
            let reason = rejected(Err::<(), _>(error));
            assert!(
                reason == reason::DAMAGED || reason == reason::TOO_LARGE,
                "{reason}"
            );
        }
    }
}
