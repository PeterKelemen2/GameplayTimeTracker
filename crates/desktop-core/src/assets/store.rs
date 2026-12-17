//! The image store: one folder per game under the images root (desktop.md § Assets, § Data
//! locations).
//!
//! ```text
//! <images root>/<game_id>/icon.<hash8>.png
//! <images root>/<game_id>/hero.<hash8>.png
//! ```
//!
//! - `<hash8>` is the first 8 hex digits of the SHA-256 of the PNG bytes. A new image gets a new
//!   name, so the webview never shows a cached old one.
//! - A file is written atomically: a new temporary file in the game's folder, `fsync`, then a
//!   rename to its final name. A reader sees the whole old file or the whole new one.
//! - The database holds the path relative to the root (`<game_id>/icon.<hash8>.png`, always with
//!   `/`). The old version is removed only after the database points to the new one
//!   ([`ImageStore::prune`]), so a crash in between leaves an extra file, never a missing one.
//! - A stored path is used only if it has exactly that shape ([`parse_relative`]). A value with
//!   `..`, a drive, a backslash or any other name never becomes a path that the core reads,
//!   deletes or hands to the webview.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::assets::ImageKind;
use crate::ids::GameId;

/// The prefix of temporary files. They start with a dot, so a crash leaves no file that looks like
/// an image; [`ImageStore::prune`] removes them.
const TEMP_PREFIX: &str = ".tmp-";

/// The largest stored image the core reads back (for the hero generator). Stored files are the
/// core's own PNGs, far below this; a bigger file was not written by the core.
pub(crate) const MAX_STORED_BYTES: u64 = 64 * 1024 * 1024;

/// The folder of every game's images. Cheap to clone.
#[derive(Debug, Clone)]
pub struct ImageStore {
    root: Arc<PathBuf>,
}

impl ImageStore {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: Arc::new(root.into()),
        }
    }

    /// The images root. The shell allows the asset protocol to read this folder and nothing else.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn game_dir(&self, game_id: GameId) -> PathBuf {
        self.root.join(game_id.to_string())
    }

    /// Writes a PNG as the game's `kind` image and returns its relative path. Blocks.
    ///
    /// # Errors
    ///
    /// An I/O error if the folder or the file cannot be written. A temporary file left behind is
    /// removed.
    pub(crate) fn write(&self, game_id: GameId, kind: ImageKind, png: &[u8]) -> io::Result<String> {
        let dir = self.game_dir(game_id);
        fs::create_dir_all(&dir)?;
        let name = file_name(kind, png);
        let temp = dir.join(format!("{TEMP_PREFIX}{}", uuid::Uuid::new_v4().simple()));
        let written = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            file.write_all(png)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, dir.join(&name))?;
            sync_dir(&dir)
        })();
        if let Err(error) = written {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        Ok(format!("{game_id}/{name}"))
    }

    /// The absolute path of a relative path from the database, if it is one of `game_id`'s images
    /// of `kind` in the exact shape the store writes. Does not touch the file system.
    #[must_use]
    pub fn resolve(&self, game_id: GameId, kind: ImageKind, relative: &str) -> Option<PathBuf> {
        let (dir, file_kind, name) = parse_relative(relative)?;
        (dir == game_id.to_string() && file_kind == kind).then(|| self.game_dir(game_id).join(name))
    }

    /// Reads a stored image back, at most [`MAX_STORED_BYTES`]. Blocks.
    ///
    /// # Errors
    ///
    /// An I/O error if the file cannot be read, or `InvalidData` if it is larger than the cap.
    pub(crate) fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let file = File::open(path)?;
        let mut bytes = Vec::new();
        file.take(MAX_STORED_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_STORED_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "stored image too large",
            ));
        }
        Ok(bytes)
    }

    /// Removes the game's `kind` images except the file named `keep`, and every temporary file in
    /// the game's folder. Files of the other kind, and names the store never writes, stay. Blocks.
    ///
    /// Call it with the game's lock held, after the database points to `keep` (or to nothing, with
    /// `keep` `None`): a concurrent write could otherwise lose its new file.
    ///
    /// # Errors
    ///
    /// An I/O error if the folder cannot be read. A file that cannot be removed is logged and
    /// skipped.
    pub(crate) fn prune(
        &self,
        game_id: GameId,
        kind: ImageKind,
        keep: Option<&str>,
    ) -> io::Result<()> {
        let dir = self.game_dir(game_id);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let remove = name.starts_with(TEMP_PREFIX)
                || (parse_file_name(&name) == Some(kind) && Some(name.as_str()) != keep);
            // `file_type` does not follow symbolic links: a link is removed, never its target.
            if remove
                && entry.file_type().is_ok_and(|t| !t.is_dir())
                && let Err(error) = fs::remove_file(entry.path())
            {
                tracing::warn!(kind = ?error.kind(), "cannot remove an old image");
            }
        }
        Ok(())
    }

    /// Removes the folder of a game's images with everything in it, for a game that no longer
    /// exists (a replace import, [ADR 0024]). A missing folder is no error. Blocks.
    ///
    /// The folder name is the game's ID, never a stored path. `remove_dir_all` does not follow
    /// symbolic links: a link in the folder, or a link in place of the folder, is removed itself,
    /// never its target.
    ///
    /// # Errors
    ///
    /// An I/O error if the folder exists and cannot be removed.
    ///
    /// [ADR 0024]: ../../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
    pub(crate) fn remove_game(&self, game_id: GameId) -> io::Result<()> {
        let dir = self.game_dir(game_id);
        match fs::symlink_metadata(&dir) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
            Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(&dir),
            Ok(_) => fs::remove_file(&dir),
        }
    }
}

/// `icon.<hash8>.png` or `hero.<hash8>.png` for these bytes.
fn file_name(kind: ImageKind, png: &[u8]) -> String {
    let digest = Sha256::digest(png);
    let hash: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}.{hash}.png", kind.as_str())
}

/// The kind of a file name the store writes (`icon.<8 lowercase hex>.png`), or `None`.
fn parse_file_name(name: &str) -> Option<ImageKind> {
    let rest = name.strip_suffix(".png")?;
    let (kind, hash) = rest.split_once('.')?;
    let kind = match kind {
        "icon" => ImageKind::Icon,
        "hero" => ImageKind::Hero,
        _ => return None,
    };
    (hash.len() == 8 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then_some(kind)
}

/// Splits a relative path from the database into `(game folder, kind, file name)`, if it has
/// exactly the shape `<uuid>/<kind>.<hash8>.png`. The folder must be a hyphenated lowercase UUID.
pub(crate) fn parse_relative(relative: &str) -> Option<(&str, ImageKind, &str)> {
    let (dir, name) = relative.split_once('/')?;
    let uuid_shape = dir.len() == 36
        && dir.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
        });
    if !uuid_shape {
        return None;
    }
    Some((dir, parse_file_name(name)?, name))
}

/// `fsync` of a folder, so that a rename in it survives a power loss. Windows has no such call;
/// the rename is durable once `MoveFileEx` returns there.
#[cfg(unix)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn sync_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}
