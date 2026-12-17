//! The v2.0.0 import's native dialogs (docs/legacy-import.md, [ADR 0027]).
//!
//! The core plans the import and writes it; this module asks the user in between, in native
//! dialogs that the page can neither show nor answer:
//!
//! 1. The confirmation before anything is written. It shows counts only, never a name or a path
//!    from the files, so nothing from the file can pose as a line of the dialog.
//! 2. On Windows, after a successful import, the offer to delete v2's Startup shortcut. The core
//!    finds it through the Known Folders API and deletes only a regular file of exactly that name;
//!    the page cannot trigger this dialog on its own.
//!
//! One import runs at a time: a second command while one runs is declined without a dialog.
//!
//! [ADR 0027]: ../../../../docs/decisions/0027-v2-importer-in-m3.md

use std::sync::atomic::{AtomicBool, Ordering};

use desktop_core::Core;
use desktop_core::error::CoreResult;
use desktop_core::legacy::{
    LegacyCounts, LegacyImportOutcome, LegacyPlan, SettingsStatus, SgdbKeyOutcome, ShortcutOutcome,
};
use tauri::{WebviewWindow, Wry};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

/// The label of the button that confirms the import. Only this exact answer counts.
const IMPORT: &str = "Import";
const CANCEL: &str = "Cancel";
/// The labels of the Startup shortcut dialog. Only **Delete** deletes.
const DELETE: &str = "Delete";
const KEEP: &str = "Keep";

/// The title of the folder picker of `legacy_import_via_picker`.
pub(crate) const PICKER_TITLE: &str = "Choose the Gameplay Time Tracker 2 folder";

/// True while an import runs (from the confirmation to the shortcut dialog).
static IMPORT_RUNNING: AtomicBool = AtomicBool::new(false);

/// Clears [`IMPORT_RUNNING`], also when the command's future is dropped.
pub(crate) struct ImportGuard;

impl Drop for ImportGuard {
    fn drop(&mut self) {
        IMPORT_RUNNING.store(false, Ordering::Release);
    }
}

/// Claims the one import slot, or `None` while another import runs.
pub(crate) fn begin() -> Option<ImportGuard> {
    if IMPORT_RUNNING.swap(true, Ordering::AcqRel) {
        tracing::debug!("a v2 import is already running");
        None
    } else {
        Some(ImportGuard)
    }
}

/// Asks for the confirmation, runs the import, then offers to delete the old Startup shortcut.
/// Returns `declined` when the user did not choose **Import**: nothing is written then.
pub(crate) async fn run(
    window: &WebviewWindow<Wry>,
    core: &Core,
    plan: LegacyPlan,
) -> CoreResult<LegacyImportOutcome> {
    let (title, text) = confirmation_text(plan.counts());
    if !ask(
        window,
        &title,
        text,
        IMPORT,
        CANCEL,
        MessageDialogKind::Info,
    )
    .await
    {
        tracing::info!("the v2 import was declined");
        return Ok(LegacyImportOutcome::Declined);
    }
    let summary = core.legacy().apply(plan).await?;
    let startup_shortcut = offer_shortcut_delete(window).await;
    Ok(LegacyImportOutcome::Imported {
        summary,
        startup_shortcut,
    })
}

/// On Windows, when v2's Startup shortcut is there: asks whether to delete it, and deletes it on
/// **Delete**. Elsewhere, or with no shortcut, [`ShortcutOutcome::None`] without a dialog.
async fn offer_shortcut_delete(window: &WebviewWindow<Wry>) -> ShortcutOutcome {
    let Some(path) = desktop_core::legacy::old_startup_shortcut() else {
        return ShortcutOutcome::None;
    };
    let text = "Gameplay Time Tracker 2 still starts at login through its shortcut in the \
                Startup folder, next to this app. Delete the shortcut? Gameplay Time Tracker 2 \
                itself stays installed; you can uninstall it in the system settings."
        .to_owned();
    let delete = ask(
        window,
        "Delete the shortcut that starts Gameplay Time Tracker 2 at login?",
        text,
        DELETE,
        KEEP,
        MessageDialogKind::Info,
    )
    .await;
    if !delete {
        return ShortcutOutcome::Kept;
    }
    match desktop_core::legacy::delete_old_startup_shortcut(path).await {
        Ok(()) => ShortcutOutcome::Deleted,
        Err(error) => {
            tracing::warn!(code = %error.code(), "cannot delete the v2 Startup shortcut");
            ShortcutOutcome::Failed
        }
    }
}

/// Shows a native dialog over `window` with two buttons, and returns whether the user chose
/// `yes`. Closing the dialog in any other way is a no. As in `confirm.rs`, the plugin shows it on
/// the main thread and this task only awaits a channel.
async fn ask(
    window: &WebviewWindow<Wry>,
    title: &str,
    text: String,
    yes: &str,
    no: &str,
    kind: MessageDialogKind,
) -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .message(text)
        .title(title)
        .kind(kind)
        .buttons(MessageDialogButtons::OkCancelCustom(
            yes.to_owned(),
            no.to_owned(),
        ))
        .parent(window)
        .show_with_result(move |result| {
            let _ = tx.send(result);
        });
    matches!(rx.await, Ok(MessageDialogResult::Custom(label)) if label == yes)
}

/// `H h M min` for a playtime in seconds.
fn playtime(seconds: i64) -> String {
    let minutes = seconds.max(0) / 60;
    format!("{} h {} min", minutes / 60, minutes % 60)
}

/// The title and text of the confirmation: counts only.
fn confirmation_text(counts: &LegacyCounts) -> (String, String) {
    let mut lines = vec![
        "Gameplay Time Tracker 2 data was found. This is what the import adds:".to_owned(),
        String::new(),
        format!(
            "Games: {} (playtime {})",
            counts.games,
            playtime(counts.total_seconds)
        ),
        format!("Last sessions, added as sessions: {}", counts.sessions),
    ];
    if counts.duplicates > 0 {
        lines.push(format!(
            "Games already in the library, skipped: {}",
            counts.duplicates
        ));
    }
    if counts.skipped > 0 {
        lines.push(format!(
            "Entries that cannot be imported, skipped: {}",
            counts.skipped
        ));
    }
    if !counts.launch_configs_supported {
        lines.push(
            "Program paths are not imported on this system: they are Windows paths. The games \
             are still tracked by their program's file name."
                .to_owned(),
        );
    } else if counts.dropped_paths > 0 {
        lines.push(format!(
            "Games without a launch path, because the path or its arguments were refused: {}",
            counts.dropped_paths
        ));
    }
    if counts.save_paths_deferred > 0 {
        lines.push(format!(
            "Save backup settings are not imported yet (a later version adds them): {} games",
            counts.save_paths_deferred
        ));
    }
    lines.push(match counts.settings_status {
        SettingsStatus::Imported => {
            format!("Settings: {}, themes: {}", counts.settings, counts.themes)
        }
        SettingsStatus::Missing => {
            "There is no settings.json: settings and themes are not imported.".to_owned()
        }
        SettingsStatus::Unsupported
        | SettingsStatus::Damaged
        | SettingsStatus::TooLarge
        | SettingsStatus::Unreadable => {
            "settings.json cannot be used: settings and themes are not imported.".to_owned()
        }
    });
    match counts.sgdb_key {
        SgdbKeyOutcome::None => {}
        SgdbKeyOutcome::Imported => lines.push("The SteamGridDB API key is saved.".to_owned()),
        SgdbKeyOutcome::KeyExists => lines
            .push("The SteamGridDB API key is not imported: a key is already saved.".to_owned()),
        SgdbKeyOutcome::Refused => lines.push(
            "The SteamGridDB API key in the file is not valid, so it is not imported.".to_owned(),
        ),
        SgdbKeyOutcome::Failed => lines.push(
            "The SteamGridDB API key cannot be imported: the system keyring did not answer."
                .to_owned(),
        ),
    }
    lines.push(String::new());
    lines.push(
        "A backup of the database is made first. The old files are not changed. Each imported \
         program asks once before it starts the first time."
            .to_owned(),
    );
    (
        "Import Gameplay Time Tracker 2 data?".to_owned(),
        lines.join("\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts() -> LegacyCounts {
        LegacyCounts {
            games: 12,
            total_seconds: 100 * 3600 + 5 * 60 + 59,
            sessions: 10,
            duplicates: 0,
            skipped: 0,
            dropped_paths: 0,
            launch_configs_supported: true,
            save_paths_deferred: 0,
            settings_status: SettingsStatus::Imported,
            settings: 4,
            themes: 3,
            sgdb_key: SgdbKeyOutcome::None,
        }
    }

    #[test]
    fn the_confirmation_shows_the_counts() {
        let (title, text) = confirmation_text(&counts());
        assert_eq!(title, "Import Gameplay Time Tracker 2 data?");
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines.contains(&"Games: 12 (playtime 100 h 5 min)"),
            "{text}"
        );
        assert!(lines.contains(&"Last sessions, added as sessions: 10"));
        assert!(lines.contains(&"Settings: 4, themes: 3"));
        assert!(!text.contains("skipped"));
        assert!(!text.contains("SteamGridDB"));
    }

    #[test]
    fn the_confirmation_names_what_is_skipped_or_left_out() {
        let mut c = counts();
        c.duplicates = 2;
        c.skipped = 1;
        c.dropped_paths = 3;
        c.save_paths_deferred = 4;
        c.sgdb_key = SgdbKeyOutcome::KeyExists;
        c.settings_status = SettingsStatus::Unsupported;
        let (_, text) = confirmation_text(&c);
        assert!(
            text.contains("already in the library, skipped: 2"),
            "{text}"
        );
        assert!(text.contains("cannot be imported, skipped: 1"));
        assert!(text.contains("arguments were refused: 3"));
        assert!(text.contains("(a later version adds them): 4 games"));
        assert!(text.contains("a key is already saved"));
        assert!(text.contains("settings.json cannot be used"));
    }

    #[test]
    fn on_linux_the_confirmation_says_no_paths_are_imported() {
        let mut c = counts();
        c.launch_configs_supported = false;
        c.dropped_paths = 0;
        let (_, text) = confirmation_text(&c);
        assert!(text.contains("Program paths are not imported on this system"));
    }

    #[test]
    fn playtime_is_hours_and_minutes() {
        assert_eq!(playtime(0), "0 h 0 min");
        assert_eq!(playtime(3599), "0 h 59 min");
        assert_eq!(playtime(360_000_000), "100000 h 0 min");
        assert_eq!(playtime(-5), "0 h 0 min");
    }

    #[test]
    fn only_one_import_runs_at_a_time() {
        let first = begin().expect("free");
        assert!(begin().is_none());
        drop(first);
        assert!(begin().is_some());
    }
}
