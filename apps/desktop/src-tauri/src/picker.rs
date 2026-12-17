//! Native file pickers, opened from Rust ([ADR 0014]).
//!
//! The page cannot set any option of a picker: no start folder, no file name, no filter. It only
//! learns the result of what the command does with the file. The webview holds no `dialog:*`
//! permission, so it cannot open a picker of its own either.
//!
//! [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
//! [ADR 0019]: ../../../../docs/decisions/0019-shortcut-import.md

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{WebviewWindow, Wry};
use tauri_plugin_dialog::DialogExt;

/// True while a native dialog that the page can trigger is open: a picker, the launcher's
/// confirmation, the review of the JSON import, the v2 import's dialogs (its review and the
/// Startup shortcut dialog), a save backup confirmation (restore, snapshot delete, stricter
/// retention, root move) or the update question. One slot for all of them, so at most one such dialog is open at a
/// time: a command that cannot claim it returns its "nothing happened" result (`null`, `false` or
/// `declined`) without a dialog.
static DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

/// Clears [`DIALOG_OPEN`] when the dialog ends, also when the command's future is dropped. A
/// command that shows more than one dialog (a picker, then a confirmation) holds it throughout.
pub(crate) struct OpenGuard;

impl Drop for OpenGuard {
    fn drop(&mut self) {
        DIALOG_OPEN.store(false, Ordering::Release);
    }
}

/// Claims the one native-dialog slot, or returns `None` when a dialog is open. The slot is free
/// again when the guard drops.
pub(crate) fn begin() -> Option<OpenGuard> {
    if DIALOG_OPEN.swap(true, Ordering::AcqRel) {
        tracing::debug!("a native dialog is already open");
        None
    } else {
        Some(OpenGuard)
    }
}

/// Lets the user pick the executable of a game, or a shortcut to it ([ADR 0019]), in a picker
/// that is modal to `window`. On Windows it shows programs and shortcuts (`.exe`, `.lnk`, `.url`);
/// on Linux every file, because a native game has no extension. The core tells shortcuts
/// (`.desktop`, `.url`) by their extension.
///
/// The Windows dialog resolves a `.lnk` itself unless `FOS_NODEREFERENCELINKS` is set, and the
/// dialog plugin (rfd) does not set it: the pick then returns the link's target, which the core
/// adds as a picked program, without the link's arguments. A `.lnk` path that does come back is
/// parsed by the core.
///
/// Returns `None` when the user cancels, when a picker is already open, or when the picker
/// returned no local path.
///
/// The plugin's callback API runs the picker on the main thread, and waits for it on a thread of
/// its own. This task only awaits a channel, so neither the async runtime nor the event loop is
/// blocked while the picker is open.
pub(crate) async fn pick_game_file(window: &WebviewWindow<Wry>) -> Option<PathBuf> {
    let _guard = begin()?;

    let mut builder = window
        .dialog()
        .file()
        .set_title("Add a game")
        .set_parent(window);
    if cfg!(windows) {
        builder = builder.add_filter("Programs and shortcuts", &["exe", "lnk", "url"]);
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.pick_file(move |picked| {
        // The receiver is gone if the command was dropped: nothing to do.
        let _ = tx.send(picked);
    });
    let picked = rx.await.ok().flatten()?;
    match picked.into_path() {
        Ok(path) => Some(path),
        Err(error) => {
            tracing::warn!(%error, "the picker returned no local path");
            None
        }
    }
}

/// Lets the user pick the program of a launch config again (**Locate…**, desktop.md § Launcher),
/// in a picker that is modal to `window`. `start` is the folder it opens in, which the core worked
/// out from the stored target: the nearest parent that exists. `None` leaves the choice to the
/// system. The page supplies neither: it only names the launch config.
///
/// The filter and the return value are those of [`pick_game_file`]: `.exe` files only on Windows,
/// every file on Linux; `None` when the user cancels, when a picker is already open, or when the
/// picker returned no local path. It shares the one-picker-at-a-time guard.
pub(crate) async fn pick_program_to_locate(
    window: &WebviewWindow<Wry>,
    start: Option<PathBuf>,
) -> Option<PathBuf> {
    let _guard = begin()?;

    let mut builder = window
        .dialog()
        .file()
        .set_title("Locate the game's program")
        .set_parent(window);
    if let Some(start) = start {
        builder = builder.set_directory(start);
    }
    if cfg!(windows) {
        builder = builder.add_filter("Programs", &["exe"]);
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.pick_file(move |picked| {
        // The receiver is gone if the command was dropped: nothing to do.
        let _ = tx.send(picked);
    });
    let picked = rx.await.ok().flatten()?;
    match picked.into_path() {
        Ok(path) => Some(path),
        Err(error) => {
            tracing::warn!(%error, "the picker returned no local path");
            None
        }
    }
}

/// Lets the user pick an image file for a game's icon or hero, in a picker that is modal to
/// `window` and shows PNG, JPEG, WebP and ICO files only. The same rules as [`pick_game_file`]:
/// the page sets no option, one picker at a time, `None` on cancel.
pub(crate) async fn pick_image_file(
    window: &WebviewWindow<Wry>,
    kind: desktop_core::assets::ImageKind,
) -> Option<PathBuf> {
    let _guard = begin()?;

    let title = match kind {
        desktop_core::assets::ImageKind::Icon => "Choose an icon",
        desktop_core::assets::ImageKind::Hero => "Choose a hero image",
    };
    let builder = window
        .dialog()
        .file()
        .set_title(title)
        .set_parent(window)
        .add_filter("Images", &["png", "jpg", "jpeg", "webp", "ico"]);
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.pick_file(move |picked| {
        let _ = tx.send(picked);
    });
    let picked = rx.await.ok().flatten()?;
    match picked.into_path() {
        Ok(path) => Some(path),
        Err(error) => {
            tracing::warn!(%error, "the picker returned no local path");
            None
        }
    }
}

/// Lets the user choose where to save a JSON export (`transfer_export_via_picker`), in a save
/// dialog that is modal to `window`. It offers `file_name` (`gtt-export-<UTC date>.json`, from the
/// core) and shows JSON files. The page sets no option.
///
/// Returns the one-picker guard with the path, so that the caller holds the slot until the file
/// is written; `None` when the user cancels, when a picker is already open, or when the picker
/// returned no local path.
pub(crate) async fn pick_export_target(
    window: &WebviewWindow<Wry>,
    file_name: &str,
) -> Option<(OpenGuard, PathBuf)> {
    let guard = begin()?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_title("Export all data")
        .set_parent(window)
        .set_file_name(file_name)
        .add_filter("JSON file", &["json"])
        .save_file(move |picked| {
            // The receiver is gone if the command was dropped: nothing to do.
            let _ = tx.send(picked);
        });
    let picked = rx.await.ok().flatten()?;
    match picked.into_path() {
        Ok(path) => Some((guard, path)),
        Err(error) => {
            tracing::warn!(%error, "the picker returned no local path");
            None
        }
    }
}

/// Lets the user pick a JSON export to import (`transfer_import_via_picker`), in a picker that
/// is modal to `window` and shows JSON files. The page sets no option.
///
/// Returns the one-picker guard with the path: the caller holds it through the confirmation and
/// the import, so that the page cannot open a second dialog meanwhile. `None` as in
/// [`pick_export_target`].
pub(crate) async fn pick_export_to_import(
    window: &WebviewWindow<Wry>,
) -> Option<(OpenGuard, PathBuf)> {
    let guard = begin()?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_title("Import data")
        .set_parent(window)
        .add_filter("JSON file", &["json"])
        .pick_file(move |picked| {
            let _ = tx.send(picked);
        });
    let picked = rx.await.ok().flatten()?;
    match picked.into_path() {
        Ok(path) => Some((guard, path)),
        Err(error) => {
            tracing::warn!(%error, "the picker returned no local path");
            None
        }
    }
}

/// Lets the user pick a folder, in a picker that is modal to `window`. `start` is the folder it
/// opens in, which Rust chose (for the v2 import, the default location on Windows); `None` leaves
/// the choice to the system. The page sets no option; `None` on cancel or when the picker returned
/// no local path. The caller holds the dialog slot (`_slot`) through the pick and what follows.
pub(crate) async fn pick_folder(
    window: &WebviewWindow<Wry>,
    title: &str,
    start: Option<PathBuf>,
    _slot: &OpenGuard,
) -> Option<PathBuf> {
    let mut builder = window.dialog().file().set_title(title).set_parent(window);
    if let Some(start) = start {
        builder = builder.set_directory(start);
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.pick_folder(move |picked| {
        // The receiver is gone if the command was dropped: nothing to do.
        let _ = tx.send(picked);
    });
    let picked = rx.await.ok().flatten()?;
    match picked.into_path() {
        Ok(path) => Some(path),
        Err(error) => {
            tracing::warn!(%error, "the picker returned no local path");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The only test that claims the slot: tests run in parallel, and the slot is global.
    #[test]
    fn one_native_dialog_at_a_time() {
        let first = begin().expect("free");
        assert!(begin().is_none(), "a second dialog of any kind waits");
        drop(first);
        let again = begin().expect("free again after the guard drops");
        drop(again);
    }
}
