//! Where the app keeps its files (docs/architecture/desktop.md § Data locations).
//!
//! | Purpose    | Windows                                     | Linux                                            |
//! |------------|---------------------------------------------|--------------------------------------------------|
//! | Database   | `%APPDATA%\GameplayTimeTracker\gtt.db`      | `~/.local/share/GameplayTimeTracker/gtt.db`      |
//! | Secrets    | the Credential Manager                      | the Secret Service, or `…/secrets.json`          |
//! | Images     | `%APPDATA%\GameplayTimeTracker\images\`     | `~/.local/share/GameplayTimeTracker/images/`     |
//! | DB backups | `%APPDATA%\GameplayTimeTracker\backups\db\` | `~/.local/share/GameplayTimeTracker/backups/db/` |
//! | Save backups | default `%APPDATA%\GameplayTimeTracker\backups\` | default `~/.local/share/GameplayTimeTracker/backups/` |
//! | Logs       | `%LOCALAPPDATA%\GameplayTimeTracker\logs\`  | `$XDG_STATE_HOME/GameplayTimeTracker/logs/`      |
//!
//! `$XDG_STATE_HOME` defaults to `~/.local/state`. The folder is named after the product, not
//! the bundle identifier, so it does not use Tauri's `app_*_dir` helpers.

use std::path::{Path, PathBuf};

use tauri::{AppHandle, Manager, Runtime};

/// The folder name under each platform directory.
const APP_DIR: &str = "GameplayTimeTracker";

/// The database file name.
const DB_FILE: &str = "gtt.db";

/// The secrets fallback file name.
const SECRETS_FILE: &str = "secrets.json";

/// The images folder name.
const IMAGES_DIR: &str = "images";

/// The database file: under the roaming data folder on Windows (`%APPDATA%`), under
/// `$XDG_DATA_HOME` (default `~/.local/share`) on Linux.
pub(crate) fn database<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<PathBuf> {
    Ok(app.path().data_dir()?.join(APP_DIR).join(DB_FILE))
}

/// The fallback file for secrets, next to the database (desktop.md § Settings). Linux uses it only
/// when no Secret Service answers; Windows never does.
pub(crate) fn secrets_file(db_path: &Path) -> PathBuf {
    db_path.with_file_name(SECRETS_FILE)
}

/// The folder of the game images, next to the database (desktop.md § Assets). The asset protocol
/// may read this folder and nothing else; the database and the secrets file are beside it, never
/// in it.
pub(crate) fn images(db_path: &Path) -> PathBuf {
    db_path.with_file_name(IMAGES_DIR)
}

/// The folder of the database backups, `backups/db` next to the database (ADR 0026). It stays
/// there when the user moves the save backups root (ADR 0030), which the core keeps.
pub(crate) fn db_backups(db_path: &Path) -> PathBuf {
    db_path.with_file_name("backups").join("db")
}

/// The log folder. Logging starts before Tauri does, so this uses the `dirs` crate, which Tauri's
/// path API is built on. Tauri's API has no state folder.
///
/// `None` if the platform has no such folder (no home folder, for example).
pub(crate) fn logs() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        // %LOCALAPPDATA%: logs are per machine and do not roam.
        dirs::data_local_dir()
    } else {
        // $XDG_STATE_HOME, or ~/.local/state. `None` on macOS, which is not a target; fall back to
        // the local data folder there.
        dirs::state_dir().or_else(dirs::data_local_dir)
    }?;
    Some(base.join(APP_DIR).join("logs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The asset protocol is allowed to read the images folder, recursively. Nothing else the app
    /// keeps may be inside it.
    #[test]
    fn the_images_folder_holds_neither_the_database_nor_the_secrets_nor_the_logs() {
        let db = Path::new("/data/GameplayTimeTracker/gtt.db");
        let images = images(db);
        assert_eq!(images, Path::new("/data/GameplayTimeTracker/images"));
        assert!(!db.starts_with(&images));
        assert!(!secrets_file(db).starts_with(&images));
        assert!(!db_backups(db).starts_with(&images));
        assert_eq!(
            db_backups(db),
            Path::new("/data/GameplayTimeTracker/backups/db")
        );
        assert!(!db.with_extension("db-wal").starts_with(&images));
        if let Some(logs) = logs() {
            assert!(!logs.starts_with(&images));
            assert!(!images.starts_with(&logs));
        }
    }
}
