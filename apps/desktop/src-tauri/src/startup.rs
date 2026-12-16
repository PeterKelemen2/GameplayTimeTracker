//! Opening the core at startup, and what the user sees when the database cannot be opened.
//!
//! Without this, a database that is damaged, read-only or locked by another program would end the
//! app before any window exists, and the user would see nothing at all. Instead a native dialog
//! opens (the dialog plugin, from Rust), says that the database could not be opened, and names the
//! database file and the log folder:
//!
//! - **Damaged file** (SQLite `CORRUPT` or `NOTADB`): the dialog offers "Move it aside and start
//!   fresh". That renames `gtt.db` to `gtt.db.corrupt-<UTC time>`, with its `-wal` and `-shm`
//!   files, in the same folder, opens a new, empty database and starts as usual. Nothing is
//!   deleted. "Quit" exits.
//! - **Any other failure**: the dialog has one button, and the app exits with status 1.
//!
//! The dialog runs on a thread of its own and blocks only that thread. The plugin draws it through
//! the main thread's event loop, so `setup` must return and let the loop run: a dialog that blocks
//! the main thread inside `setup` never appears (tested on Linux: the process hung with no
//! window). Until the user answers, the app runs with no window, no tray and no core.

use std::path::{Path, PathBuf};

use desktop_core::error::CoreError;
use desktop_core::{Core, CoreConfig};
use tauri::{AppHandle, Wry};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

use crate::{logging, paths};

/// The dialog title.
const TITLE: &str = "Gameplay Time Tracker";

/// The label of the button that moves a damaged database aside.
const MOVE_ASIDE: &str = "Move it aside and start fresh";

/// What runs once the core is open: the rest of the startup. Called on the main thread.
pub(crate) type Continue = fn(&AppHandle<Wry>, Core) -> Result<(), Box<dyn std::error::Error>>;

/// Opens the core (crash recovery runs inside `Core::open`), and logs a failure. The secrets
/// fallback file, the images folder and the database backups go next to the database.
pub(crate) fn open_core(db_path: &Path) -> Result<Core, CoreError> {
    let config = CoreConfig::new(db_path)
        .with_secrets_file(paths::secrets_file(db_path))
        .with_images_root(paths::images(db_path))
        .with_db_backups_root(paths::db_backups(db_path));
    let result = tauri::async_runtime::block_on(Core::open(config));
    if let Err(error) = &result {
        log_failure(error);
    }
    result
}

/// Handles a database that [`open_core`] could not open: shows the dialog of the module
/// documentation on a new thread, and returns at once. On "Move it aside and start fresh" it opens
/// the new database and calls `then` on the main thread; otherwise the process exits.
pub(crate) fn report_failure(
    app: AppHandle<Wry>,
    db_path: PathBuf,
    error: &CoreError,
    then: Continue,
) {
    let corrupt = error.is_corrupt_database();
    let spawned = std::thread::Builder::new()
        .name("gtt-startup-dialog".to_owned())
        .spawn(move || {
            if !corrupt {
                show_failure(&app, &db_path);
                exit();
            }
            if !ask_to_move_aside(&app, &db_path) {
                tracing::info!("the user chose to quit");
                exit();
            }
            if let Err(error) = move_aside(&db_path, desktop_core::db::now()) {
                tracing::error!(kind = ?error.kind(), "cannot move the damaged database aside");
                tracing::debug!(%error, "cannot move the damaged database aside");
                show_failure(&app, &db_path);
                exit();
            }
            tracing::warn!("the damaged database was moved aside; starting with an empty one");
            let handle = app.clone();
            let scheduled = app.run_on_main_thread(move || {
                // A fresh file that fails too gets the plain failure dialog, never a second offer.
                let result = open_core(&db_path)
                    .map_err(|_| None)
                    .and_then(|core| then(&handle, core).map_err(Some));
                match result {
                    Ok(()) => {}
                    Err(None) => report_failure_and_exit(handle, db_path),
                    Err(Some(error)) => {
                        tracing::error!(%error, "Gameplay Time Tracker cannot start");
                        exit();
                    }
                }
            });
            if let Err(error) = scheduled {
                tracing::error!(%error, "cannot continue the startup");
                exit();
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%error, "cannot show the startup error dialog");
        exit();
    }
}

/// Shows the plain failure dialog on a new thread, then exits.
fn report_failure_and_exit(app: AppHandle<Wry>, db_path: PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("gtt-startup-dialog".to_owned())
        .spawn(move || {
            show_failure(&app, &db_path);
            exit();
        });
    if spawned.is_err() {
        exit();
    }
}

/// Ends the process after a failed startup. There is no core to shut down.
fn exit() -> ! {
    tracing::info!("exiting: the database could not be opened");
    logging::flush();
    std::process::exit(1);
}

fn log_failure(error: &CoreError) {
    tracing::error!(
        code = %error.code(),
        sqlite_code = ?error.sqlite_code(),
        corrupt = error.is_corrupt_database(),
        "cannot open the database"
    );
    // The detail can hold the path: debug only.
    tracing::debug!(?error, "cannot open the database");
}

/// The lines that name the database and the log folder.
fn locations(db_path: &Path) -> String {
    let logs = paths::logs().map_or_else(
        || "(no log folder on this system)".to_owned(),
        |dir| dir.display().to_string(),
    );
    format!(
        "Database file:\n{}\n\nLog folder:\n{logs}",
        db_path.display()
    )
}

/// Asks whether to move a damaged database aside. True for "Move it aside and start fresh".
/// Blocks until the user answers: never call it on the main thread.
fn ask_to_move_aside(app: &AppHandle<Wry>, db_path: &Path) -> bool {
    let message = format!(
        "The database could not be opened: the file is damaged, or it is not a Gameplay Time \
         Tracker database.\n\n\
         You can move it aside and start with an empty library. The file is renamed to \
         {}.corrupt-<date> in the same folder, so nothing is deleted.\n\n{}",
        file_name(db_path),
        locations(db_path),
    );
    app.dialog()
        .message(message)
        .title(TITLE)
        .kind(MessageDialogKind::Error)
        .buttons(MessageDialogButtons::OkCancelCustom(
            MOVE_ASIDE.to_owned(),
            "Quit".to_owned(),
        ))
        .blocking_show()
}

/// Tells the user that the database could not be opened, and that the app closes. Blocks until
/// the user answers: never call it on the main thread.
fn show_failure(app: &AppHandle<Wry>, db_path: &Path) {
    let message = format!(
        "The database could not be opened. Another program may be using it, or the file or its \
         folder may be read-only or damaged.\n\n\
         Gameplay Time Tracker will close. The details are in the log.\n\n{}",
        locations(db_path),
    );
    app.dialog()
        .message(message)
        .title(TITLE)
        .kind(MessageDialogKind::Error)
        .buttons(MessageDialogButtons::OkCustom("Quit".to_owned()))
        .blocking_show();
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| "gtt.db".into(), |n| n.to_string_lossy().into_owned())
}

/// Renames the database `db_path` to `<name>.corrupt-<UTC time>`, and its `-wal` and `-shm` files
/// to the same name with their suffix, in the same folder. Returns the new path of the database.
///
/// A name that is taken gets `-2`, `-3`, … appended. The `-wal` and `-shm` files must go too:
/// SQLite would otherwise read the old journal into the new database.
pub(crate) fn move_aside(db_path: &Path, now_ms: i64) -> std::io::Result<PathBuf> {
    let name = file_name(db_path);
    let stamp = utc_stamp(now_ms);
    let sidecar = |path: &Path, suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let mut target = db_path.with_file_name(format!("{name}.corrupt-{stamp}"));
    let mut n = 1;
    while [
        &target,
        &sidecar(&target, "-wal"),
        &sidecar(&target, "-shm"),
    ]
    .iter()
    .any(|p| p.exists())
    {
        n += 1;
        target = db_path.with_file_name(format!("{name}.corrupt-{stamp}-{n}"));
    }
    std::fs::rename(db_path, &target)?;
    for suffix in ["-wal", "-shm"] {
        let from = sidecar(db_path, suffix);
        match std::fs::rename(&from, sidecar(&target, suffix)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(target)
}

/// UTC time as `YYYYMMDDTHHMMSSZ`, for file names.
fn utc_stamp(epoch_ms: i64) -> String {
    let secs = epoch_ms.div_euclid(1000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (hour, minute, second) = (rest / 3600, rest % 3600 / 60, rest % 60);
    // Days to a civil date (Howard Hinnant's `civil_from_days`).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_stamps_are_calendar_dates() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        // 2026-12-15T13:45:30.999Z
        assert_eq!(utc_stamp(1_797_342_330_999), "20261215T134530Z");
        // 2024-02-29T23:59:59Z, a leap day.
        assert_eq!(utc_stamp(1_709_251_199_000), "20240229T235959Z");
        assert_eq!(utc_stamp(951_782_400_000), "20000229T000000Z");
    }

    #[test]
    fn move_aside_renames_the_database_and_its_journal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("gtt.db");
        for (suffix, content) in [("", "db"), ("-wal", "wal"), ("-shm", "shm")] {
            std::fs::write(dir.path().join(format!("gtt.db{suffix}")), content).expect("write");
        }
        let moved = move_aside(&db, 0).expect("move");
        assert_eq!(moved, dir.path().join("gtt.db.corrupt-19700101T000000Z"));
        for (suffix, content) in [("", "db"), ("-wal", "wal"), ("-shm", "shm")] {
            assert!(!dir.path().join(format!("gtt.db{suffix}")).exists());
            let text = std::fs::read_to_string(
                dir.path()
                    .join(format!("gtt.db.corrupt-19700101T000000Z{suffix}")),
            )
            .expect("moved file");
            assert_eq!(text, content);
        }

        // A second damaged file in the same second does not overwrite the first; no journal is
        // fine.
        std::fs::write(&db, "db2").expect("write");
        let second = move_aside(&db, 999).expect("move again");
        assert_eq!(second, dir.path().join("gtt.db.corrupt-19700101T000000Z-2"));
        assert_eq!(std::fs::read_to_string(&second).expect("read"), "db2");
        assert!(!db.exists());
    }

    #[tokio::test]
    async fn a_moved_aside_database_lets_the_core_open_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("gtt.db");
        std::fs::write(&db, vec![0x42_u8; 8192]).expect("write");
        let error = Core::open(CoreConfig::new(&db)).await.expect_err("corrupt");
        assert!(error.is_corrupt_database());
        move_aside(&db, desktop_core::db::now()).expect("move");
        let core = Core::open(CoreConfig::new(&db)).await.expect("fresh");
        core.shutdown().await;
    }
}
