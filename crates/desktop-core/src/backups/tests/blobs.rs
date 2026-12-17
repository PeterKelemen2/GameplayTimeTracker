//! The blob store: writes, the `.tmp` file on failure, modes, and the reader that checks a blob.

use std::io::{self, Read};
use std::sync::atomic::AtomicBool;

use sha2::{Digest, Sha256};

use crate::backups::BackupsRoot;
use crate::backups::blobs::{BlobStore, CopyError, Written, hex};

fn sha(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn store(dir: &std::path::Path) -> BlobStore {
    BlobStore::prepare(&BackupsRoot {
        path: dir.join("root"),
        is_default: true,
    })
    .expect("prepare")
}

/// Every file name under `dir`, recursively.
fn names(dir: &std::path::Path) -> Vec<String> {
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(names(&path));
            } else {
                found.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    found
}

#[test]
fn a_blob_is_stored_under_its_hash() {
    let dir = super::tempdir().expect("tempdir");
    let store = store(dir.path());
    let content = b"save data";
    let hash = sha(content);
    let written = store
        .write(&hash, &content[..], &AtomicBool::new(false))
        .expect("write");
    assert_eq!(written, Written::Stored { size: 9 });
    let path = store.path_of(&hash);
    assert_eq!(std::fs::read(&path).expect("read"), content);
    assert_eq!(
        path.parent().and_then(|p| p.file_name()),
        Some(std::ffi::OsStr::new(&hash[..2]))
    );
    assert_eq!(names(&dir.path().join("root")), std::slice::from_ref(&hash));

    // The reader checks the content against the name.
    let mut reader = store.open(&hash).expect("open");
    let mut back = Vec::new();
    reader.read_to_end(&mut back).expect("read");
    assert_eq!(reader.finish().expect("matches"), 9);
    std::fs::write(&path, b"changed!!").expect("corrupt");
    let mut reader = store.open(&hash).expect("open");
    reader.read_to_end(&mut back).expect("read");
    assert_eq!(
        reader.finish().expect_err("corrupt").code(),
        "backups.blob_corrupt"
    );
    assert!(store.open("not-a-hash").is_err());
}

#[test]
fn a_mismatch_stores_nothing_and_leaves_no_tmp_file() {
    let dir = super::tempdir().expect("tempdir");
    let store = store(dir.path());
    let expected = sha(b"what the walk read");
    let written = store
        .write(
            &expected,
            &b"what the copy read"[..],
            &AtomicBool::new(false),
        )
        .expect("write");
    assert_eq!(
        written,
        Written::Mismatch {
            actual: sha(b"what the copy read"),
            size: 18
        }
    );
    assert!(names(&dir.path().join("root")).is_empty());
}

/// A source that fails after its first bytes.
struct Failing(bool);

impl Read for Failing {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0 {
            return Err(io::Error::other("gone"));
        }
        self.0 = true;
        buf[0] = b'x';
        Ok(1)
    }
}

#[test]
fn a_failed_read_leaves_no_tmp_file() {
    let dir = super::tempdir().expect("tempdir");
    let store = store(dir.path());
    let result = store.write(&sha(b"x"), Failing(false), &AtomicBool::new(false));
    assert!(matches!(result, Err(CopyError::Read(_))));
    assert!(names(&dir.path().join("root")).is_empty());
}

#[test]
fn a_stop_leaves_no_tmp_file() {
    let dir = super::tempdir().expect("tempdir");
    let store = store(dir.path());
    let result = store.write(&sha(b"x"), &b"x"[..], &AtomicBool::new(true));
    assert!(matches!(result, Err(CopyError::Stopped)));
    assert!(names(&dir.path().join("root")).is_empty());
}

#[test]
fn a_leftover_blob_file_is_replaced() {
    let dir = super::tempdir().expect("tempdir");
    let store = store(dir.path());
    let hash = sha(b"content");
    let path = store.path_of(&hash);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(&path, b"half").expect("leftover");
    store
        .write(&hash, &b"content"[..], &AtomicBool::new(false))
        .expect("write");
    assert_eq!(std::fs::read(&path).expect("read"), b"content");
}

#[cfg(unix)]
#[test]
fn blobs_are_private_whatever_the_umask() {
    use std::os::unix::fs::PermissionsExt;
    let dir = super::tempdir().expect("tempdir");
    let store = store(dir.path());
    let hash = sha(b"private");
    store
        .write(&hash, &b"private"[..], &AtomicBool::new(false))
        .expect("write");
    let mode = |path: &std::path::Path| {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };
    let blob = store.path_of(&hash);
    assert_eq!(mode(&blob), 0o600);
    assert_eq!(mode(blob.parent().expect("shard")), 0o700);
    assert_eq!(mode(&dir.path().join("root").join("blobs")), 0o700);
    assert_eq!(mode(&dir.path().join("root")), 0o700);
}

#[cfg(unix)]
#[test]
fn a_linked_blobs_folder_is_refused() {
    let dir = super::tempdir().expect("tempdir");
    let elsewhere = super::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("root")).expect("root");
    std::os::unix::fs::symlink(elsewhere.path(), dir.path().join("root").join("blobs"))
        .expect("symlink");
    let error = BlobStore::prepare(&BackupsRoot {
        path: dir.path().join("root"),
        is_default: true,
    })
    .expect_err("a link");
    assert_eq!(error.code(), "backups.unsafe_path");
}

/// A `<aa>/` folder that is a link is refused: the blob is never written through it.
#[cfg(unix)]
#[test]
fn a_linked_shard_folder_is_refused() {
    let dir = super::tempdir().expect("tempdir");
    let elsewhere = super::tempdir().expect("tempdir");
    let store = store(dir.path());
    let hash = sha(b"content");
    std::os::unix::fs::symlink(
        elsewhere.path(),
        dir.path().join("root").join("blobs").join(&hash[..2]),
    )
    .expect("symlink");
    let result = store.write(&hash, &b"content"[..], &AtomicBool::new(false));
    assert!(matches!(result, Err(CopyError::Write(_))), "{result:?}");
    assert!(names(elsewhere.path()).is_empty());
}

/// A store opened only for reading cannot write.
#[test]
fn a_store_for_reading_does_not_write() {
    let dir = super::tempdir().expect("tempdir");
    let store = BlobStore::of(&BackupsRoot {
        path: dir.path().join("root"),
        is_default: true,
    });
    let result = store.write(&sha(b"x"), &b"x"[..], &AtomicBool::new(false));
    assert!(matches!(result, Err(CopyError::Write(_))));
    assert!(!dir.path().join("root").exists());
}
