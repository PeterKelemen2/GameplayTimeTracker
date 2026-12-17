//! The v2.0.0 import's native dialogs (docs/legacy-import.md, [ADR 0027]).
//!
//! The core plans the import and writes it; this module asks the user in between, in native
//! dialogs that the page can neither show nor answer:
//!
//! 1. The import review before anything is written ([ADR 0031]): the core writes its text
//!    ([`LegacyPlan::confirm_text`]): the counts, then each program and save folder that the
//!    import adds. It never shows a game name, and every path in it passed checks that refuse
//!    control and format characters, so nothing from the file can pose as a line of the dialog.
//! 2. On Windows, after a successful import, the offer to delete v2's Startup shortcut. The core
//!    finds it through the Known Folders API and deletes only a regular file of exactly that name;
//!    the page cannot trigger this dialog on its own.
//!
//! The import command holds the one native-dialog slot (`crate::picker::begin`) from its start to
//! the shortcut dialog, so one import runs at a time, and no picker or other confirmation opens
//! over its dialogs. A command that cannot claim the slot is declined without a dialog.
//!
//! [ADR 0027]: ../../../../docs/decisions/0027-v2-importer-in-m3.md
//! [ADR 0031]: ../../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md

use desktop_core::Core;
use desktop_core::error::CoreResult;
use desktop_core::legacy::{LegacyImportOutcome, LegacyPlan, ShortcutOutcome};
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

/// The text of the Startup shortcut dialog. v2.0.0 shipped as an archive with no installer, so
/// there is nothing to uninstall: its folder is deleted by hand.
const SHORTCUT_TEXT: &str = "Gameplay Time Tracker 2 still starts at login through its shortcut \
     in the Startup folder, next to this app. Delete the shortcut? Gameplay Time Tracker 2 itself \
     stays where it is: it has no installer, so delete its folder when you no longer need it.";

/// The title of the folder picker of `legacy_import_via_picker`.
pub(crate) const PICKER_TITLE: &str = "Choose the Gameplay Time Tracker 2 folder";

/// Asks for the confirmation, runs the import, then offers to delete the old Startup shortcut.
/// Returns `declined` when the user did not choose **Import**: nothing is written then. The caller
/// holds the dialog slot (`_slot`) throughout.
pub(crate) async fn run(
    window: &WebviewWindow<Wry>,
    core: &Core,
    plan: LegacyPlan,
    _slot: &crate::picker::OpenGuard,
) -> CoreResult<LegacyImportOutcome> {
    let (title, text) = plan.confirm_text();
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
    let text = SHORTCUT_TEXT.to_owned();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shortcut_text_does_not_send_the_user_to_an_uninstaller() {
        assert!(!SHORTCUT_TEXT.contains("uninstall"));
        assert!(SHORTCUT_TEXT.contains("delete its folder"));
    }
}
