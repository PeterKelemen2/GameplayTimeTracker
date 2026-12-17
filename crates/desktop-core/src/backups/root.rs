//! Where the blob store is ([ADR 0030] § Where the root is).
//!
//! `backups.root_dir` is internal state, not a setting: a row in `application_settings` that is
//! not in the settings registry, like `legacy.imported_at`. `settings_get_all` does not return
//! it, `settings_set` refuses it, and the export leaves it out. No row means the default root,
//! `<data>/backups`. Only the root move (a later task) writes it.
//!
//! [ADR 0030]: ../../../../docs/decisions/0030-the-backups-root-and-moving-it.md

use std::path::{Path, PathBuf};

use serde::Serialize;
use sqlx::SqliteConnection;

use super::BackupFailure;
use crate::error::{CoreError, CoreResult};

/// The internal state key of a root that the user chose: an absolute path, as a JSON string.
pub const ROOT_DIR_KEY: &str = "backups.root_dir";

/// The folder of the blobs inside a root.
pub const BLOBS_DIR: &str = "blobs";

/// The default root inside the data folder: `<data>/backups`. The database backups live in its
/// `db/` folder and never move ([ADR 0026]).
///
/// [ADR 0026]: ../../../../docs/decisions/0026-database-backup.md
pub(crate) fn default_root(data_folder: &Path) -> PathBuf {
    data_folder.join("backups")
}

/// The backups root in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupsRoot {
    /// The root folder.
    pub path: PathBuf,
    /// Whether it is the default root, `<data>/backups`.
    pub is_default: bool,
}

impl BackupsRoot {
    /// `<root>/blobs`.
    #[must_use]
    pub fn blobs(&self) -> PathBuf {
        self.path.join(BLOBS_DIR)
    }
}

/// `backups_root_get`: the root, whether it is the default, and whether it is there now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
pub struct BackupsRootInfo {
    pub path: String,
    pub is_default: bool,
    /// `false` when a root the user chose is missing (an unplugged drive). The default root is
    /// always available: it is created when the first snapshot needs it.
    pub available: bool,
}

/// The stored root, or the default one. A stored value that is no absolute path as a JSON
/// string is ignored with a warning, so the default root is used.
pub(crate) async fn read(
    conn: &mut SqliteConnection,
    data_folder: &Path,
) -> CoreResult<BackupsRoot> {
    let text: Option<String> =
        sqlx::query_scalar("SELECT value FROM application_settings WHERE key = ?1")
            .bind(ROOT_DIR_KEY)
            .fetch_optional(conn)
            .await?;
    let stored = text.and_then(|text| match serde_json::from_str::<String>(&text) {
        Ok(path) if Path::new(&path).is_absolute() => Some(PathBuf::from(path)),
        _ => {
            tracing::warn!("the stored backups root is not an absolute path; using the default");
            None
        }
    });
    Ok(match stored {
        Some(path) => BackupsRoot {
            path,
            is_default: false,
        },
        None => BackupsRoot {
            path: default_root(data_folder),
            is_default: true,
        },
    })
}

/// Whether the root is there: the default root always is (it is created when needed); a root
/// the user chose must be an existing folder. Blocking.
pub(crate) fn is_available(root: &BackupsRoot) -> bool {
    root.is_default || std::fs::metadata(&root.path).is_ok_and(|m| m.is_dir())
}

/// The root, or `backups.root_unavailable` when a root the user chose is missing. Nothing is
/// created in its place. Blocking.
pub(crate) fn require_available(root: BackupsRoot) -> CoreResult<BackupsRoot> {
    if is_available(&root) {
        Ok(root)
    } else {
        Err(CoreError::from(BackupFailure::RootUnavailable))
    }
}
