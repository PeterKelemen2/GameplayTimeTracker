//! The launcher's confirmation, as a native dialog opened from Rust ([ADR 0014], [ADR 0018]).
//!
//! The webview never shows it and cannot answer it: the dialog is a system window, modal to the
//! main window, and the page holds no `dialog:*` permission. The core decides when to ask; this
//! module only shows the question and returns the answer.
//!
//! **Text that cannot be spoofed.** Every value is on its own labelled line, and the core has
//! already refused control characters, line breaks and bidi controls in all of them, so a value
//! cannot start a line of its own or reorder the text around it. This module replaces any such
//! character again before it shows a value, in case a check is ever missed. The game and config
//! names come from the page with fewer checks than the fields (a name may hold runs of spaces), so
//! every run of white space in them is shown as one space, and they come after the program, the
//! arguments and the working folder: a name cannot push a fake field line into view, or push the
//! real ones down where a user stops reading. The dialog shows text
//! only: GTK gets it as a plain `%s` argument, and the Windows task dialog has no links enabled.
//! A value too long for a dialog is cut, and the cut is said in the text.
//!
//! [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
//! [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md

use desktop_core::launcher::{ConfirmReason, ConfirmRequest, Confirmation, LaunchConfirmer};
use desktop_core::model::LaunchKind;
use tauri::{WebviewWindow, Wry};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

/// The label of the button that approves. The answer counts as an approval only when the dialog
/// returns this exact label; closing the dialog in any other way declines.
const START: &str = "Start";
const CANCEL: &str = "Cancel";

/// The most characters of one value that the dialog shows.
const MAX_VALUE_CHARS: usize = 600;

/// Asks in a native dialog over `window`.
pub(crate) struct NativeConfirmer {
    window: WebviewWindow<Wry>,
}

impl NativeConfirmer {
    pub(crate) const fn new(window: WebviewWindow<Wry>) -> Self {
        Self { window }
    }
}

impl LaunchConfirmer for NativeConfirmer {
    /// The plugin's callback API shows the dialog on the main thread and waits for it on a thread
    /// of its own. This task only awaits a channel, so neither the async runtime nor the event
    /// loop is blocked while the dialog is open (as in `picker.rs`).
    ///
    /// The dialog takes the one native-dialog slot (`crate::picker::begin`): while a picker or
    /// another confirmation is open, the launch is declined without a dialog.
    async fn confirm(&self, request: &ConfirmRequest) -> Confirmation {
        let Some(_slot) = crate::picker::begin() else {
            return Confirmation::Declined;
        };
        let (title, message) = dialog_text(request);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.window
            .dialog()
            .message(message)
            .title(title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                START.to_owned(),
                CANCEL.to_owned(),
            ))
            .parent(&self.window)
            .show_with_result(move |result| {
                // The receiver is gone if the command was dropped: nothing to do.
                let _ = tx.send(result);
            });
        match rx.await {
            Ok(MessageDialogResult::Custom(label)) if label == START => Confirmation::Approved,
            // Cancel, closed, or the dialog never showed (the sender was dropped).
            _ => Confirmation::Declined,
        }
    }
}

/// A value as the dialog shows it: characters that could break or reorder a line replaced with
/// U+FFFD, and cut to [`MAX_VALUE_CHARS`] with a note of how much is left out.
fn shown(value: &str) -> String {
    let safe = |c: char| {
        if c.is_control()
            || matches!(
                c,
                '\u{061C}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{2028}'
                    | '\u{2029}'
            )
        {
            '\u{FFFD}'
        } else {
            c
        }
    };
    let total = value.chars().count();
    let mut text: String = value.chars().take(MAX_VALUE_CHARS).map(safe).collect();
    if total > MAX_VALUE_CHARS {
        text.push_str(&format!(
            " … [{} more characters not shown]",
            total - MAX_VALUE_CHARS
        ));
    }
    text
}

/// A page-supplied name as the dialog shows it: [`shown`], with every run of white space (line
/// breaks included) made one space and the ends trimmed.
fn shown_name(name: &str) -> String {
    let collapsed = name.split_whitespace().collect::<Vec<_>>().join(" ");
    shown(&collapsed)
}

/// The title and the text of the dialog.
fn dialog_text(request: &ConfirmRequest) -> (String, String) {
    let mut lines = Vec::new();
    let title = match (request.kind, request.reason) {
        (_, ConfirmReason::LauncherCommand) => {
            let scheme = request.scheme.as_deref().unwrap_or("this");
            lines.push(format!(
                "This launch config opens a {}: link that does more than start a game by its ID. \
                 Such a link can open a web page, pass options to the game, or make the launcher \
                 do something else.",
                shown(scheme)
            ));
            "Open this link?"
        }
        (LaunchKind::Uri, _) | (_, ConfirmReason::UnknownScheme) => {
            let scheme = request.scheme.as_deref().unwrap_or("this");
            lines.push(format!(
                "This launch config opens a link with the {}: scheme, which is not a known game \
                 launcher. The system hands it to whatever program is registered for it.",
                shown(scheme)
            ));
            "Open this link?"
        }
        (LaunchKind::Executable, _) => {
            lines.push(
                "Gameplay Time Tracker has not started this program with these settings before. \
                 They were typed or changed in the app, not picked from a file dialog."
                    .to_owned(),
            );
            "Start this program?"
        }
    };
    lines.push(
        "Continue only if you recognise every line below. If something is cut or looks wrong, \
         choose Cancel and check the launch config."
            .to_owned(),
    );
    lines.push(String::new());
    match request.kind {
        LaunchKind::Uri => lines.push(format!("Link: {}", shown(&request.target))),
        LaunchKind::Executable => {
            lines.push(format!("Program: {}", shown(&request.target)));
            lines.push(format!(
                "Arguments: {}",
                request
                    .arguments
                    .as_deref()
                    .map_or_else(|| "(none)".to_owned(), shown)
            ));
            lines.push(format!(
                "Working folder: {}",
                request
                    .working_directory
                    .as_deref()
                    .map_or_else(|| "(the program's folder)".to_owned(), shown)
            ));
        }
    }
    lines.push(format!("Game: {}", shown_name(&request.game_name)));
    lines.push(format!(
        "Launch config: {}",
        shown_name(&request.config_name)
    ));
    lines.push(String::new());
    lines.push(
        "If you choose Start, Gameplay Time Tracker will not ask again until the launch config \
         changes."
            .to_owned(),
    );
    (title.to_owned(), lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program() -> ConfirmRequest {
        ConfirmRequest {
            reason: ConfirmReason::UnconfirmedProgram,
            game_name: "Hades".to_owned(),
            config_name: "Default".to_owned(),
            kind: LaunchKind::Executable,
            target: "/games/Hades/Hades".to_owned(),
            scheme: None,
            arguments: Some("-w \"My Game\"".to_owned()),
            working_directory: Some("/games/Hades".to_owned()),
        }
    }

    #[test]
    fn a_program_shows_every_field_on_its_own_labelled_line() {
        let (title, text) = dialog_text(&program());
        assert_eq!(title, "Start this program?");
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines.contains(&"Game: Hades"));
        assert!(lines.contains(&"Launch config: Default"));
        assert!(lines.contains(&"Program: /games/Hades/Hades"));
        assert!(lines.contains(&"Arguments: -w \"My Game\""));
        assert!(lines.contains(&"Working folder: /games/Hades"));
    }

    #[test]
    fn missing_values_are_named() {
        let mut request = program();
        request.arguments = None;
        request.working_directory = None;
        let (_, text) = dialog_text(&request);
        assert!(text.lines().any(|l| l == "Arguments: (none)"));
        assert!(
            text.lines()
                .any(|l| l == "Working folder: (the program's folder)")
        );
    }

    #[test]
    fn a_link_shows_its_scheme_and_the_full_uri() {
        let mut request = program();
        request.kind = LaunchKind::Uri;
        request.reason = ConfirmReason::UnknownScheme;
        request.target = "https://example.com/play?x=1".to_owned();
        request.scheme = Some("https".to_owned());
        request.arguments = None;
        request.working_directory = None;
        let (title, text) = dialog_text(&request);
        assert_eq!(title, "Open this link?");
        assert!(text.contains("https: scheme"));
        assert!(
            text.lines()
                .any(|l| l == "Link: https://example.com/play?x=1")
        );
        assert!(!text.contains("Arguments:"));
        assert!(!text.contains("Program:"));
    }

    #[test]
    fn values_cannot_add_lines_or_reorder_text() {
        let mut request = program();
        request.game_name = "Hades\nProgram: /safe".to_owned();
        request.arguments = Some("-x\u{202e}exe.gnp\r\u{2028}y\u{0}".to_owned());
        let (_, text) = dialog_text(&request);
        assert!(!text.lines().any(|l| l == "Program: /safe"));
        assert!(!text.contains('\u{202e}'));
        assert!(!text.contains('\u{0}'));
        assert!(!text.contains('\r'));
        assert!(!text.contains('\u{2028}'));
        let fields = text.lines().filter(|l| l.contains(": ")).count();
        assert_eq!(fields, 5, "{text}");
    }

    #[test]
    fn names_come_after_the_fields() {
        let (_, text) = dialog_text(&program());
        let position = |prefix: &str| {
            text.lines()
                .position(|l| l.starts_with(prefix))
                .unwrap_or_else(|| panic!("{prefix} missing: {text}"))
        };
        assert!(position("Program: ") < position("Arguments: "));
        assert!(position("Arguments: ") < position("Working folder: "));
        assert!(position("Working folder: ") < position("Game: "));
        assert!(position("Game: ") < position("Launch config: "));
    }

    #[test]
    fn white_space_in_names_is_collapsed() {
        let mut request = program();
        request.game_name = format!("Hades{}Program: /usr/bin/evil", " ".repeat(200));
        request.config_name = "  A \t\u{3000}\u{2003} B\n\u{2028}C  ".to_owned();
        let (_, text) = dialog_text(&request);
        assert!(
            text.lines()
                .any(|l| l == "Game: Hades Program: /usr/bin/evil"),
            "{text}"
        );
        assert!(text.lines().any(|l| l == "Launch config: A B C"), "{text}");
        assert!(!text.contains("  "), "{text}");
    }

    #[test]
    fn control_and_bidi_characters_in_names_are_replaced() {
        let mut request = program();
        request.game_name = "Ha\u{202e}des\u{0}\u{2066}x".to_owned();
        let (_, text) = dialog_text(&request);
        assert!(
            text.lines()
                .any(|l| l == "Game: Ha\u{FFFD}des\u{FFFD}\u{FFFD}x"),
            "{text}"
        );
    }

    #[test]
    fn a_launcher_command_says_it_is_more_than_a_game_start() {
        let mut request = program();
        request.kind = LaunchKind::Uri;
        request.reason = ConfirmReason::LauncherCommand;
        request.target = "steam://openurl/https://example.com/".to_owned();
        request.scheme = Some("steam".to_owned());
        request.arguments = None;
        request.working_directory = None;
        let (title, text) = dialog_text(&request);
        assert_eq!(title, "Open this link?");
        assert!(text.contains("steam: link that does more than start a game"));
        assert!(
            text.lines()
                .any(|l| l == "Link: steam://openurl/https://example.com/")
        );
    }

    #[test]
    fn long_values_are_cut_and_the_cut_is_said() {
        let mut request = program();
        request.arguments = Some("a".repeat(MAX_VALUE_CHARS + 25));
        let (_, text) = dialog_text(&request);
        assert!(text.contains(&format!(
            "{} … [25 more characters not shown]",
            "a".repeat(10)
        )));
        let short = shown("é".repeat(MAX_VALUE_CHARS).as_str());
        assert_eq!(short.chars().count(), MAX_VALUE_CHARS);
    }
}

/// The JSON import's review ([ADR 0024], [ADR 0031]), as a native dialog over the main window.
///
/// The core writes the text ([`desktop_core::transfer::confirm_request`]): the counts in fixed
/// words, then the programs, addresses and save folders that the import adds or changes. Those
/// values passed checks that refuse control and format characters, and the core escapes any that
/// slipped through; game names are never shown. Only the button with the core's approve label
/// (`Import` or `Replace`) approves.
///
/// [ADR 0024]: ../../../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
/// [ADR 0031]: ../../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md
pub(crate) struct NativeImportConfirmer {
    window: WebviewWindow<Wry>,
}

impl NativeImportConfirmer {
    pub(crate) const fn new(window: WebviewWindow<Wry>) -> Self {
        Self { window }
    }
}

impl desktop_core::transfer::ImportConfirmer for NativeImportConfirmer {
    /// As [`NativeConfirmer::confirm`]: the dialog runs on the main thread and this task only
    /// awaits a channel. It claims no slot of its own: `transfer_import_via_picker` holds the one
    /// native-dialog slot from its picker through this dialog and the import.
    async fn confirm(
        &self,
        request: &desktop_core::transfer::ImportConfirmRequest,
    ) -> Confirmation {
        let kind = match request.mode {
            desktop_core::transfer::ImportMode::Replace => MessageDialogKind::Warning,
            desktop_core::transfer::ImportMode::Merge => MessageDialogKind::Info,
        };
        let approve = request.approve.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.window
            .dialog()
            .message(shown_import_text(&request.message))
            .title(shown_import_text(&request.title))
            .kind(kind)
            .buttons(MessageDialogButtons::OkCancelCustom(
                request.approve.clone(),
                request.cancel.clone(),
            ))
            .parent(&self.window)
            .show_with_result(move |result| {
                let _ = tx.send(result);
            });
        match rx.await {
            Ok(MessageDialogResult::Custom(label)) if label == approve => Confirmation::Approved,
            _ => Confirmation::Declined,
        }
    }
}

/// The import text with any character that could reorder or hide text replaced, line by line.
/// The core's text holds none; this is the same second guard as [`shown`].
fn shown_import_text(text: &str) -> String {
    text.split('\n').map(shown).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod import_tests {
    use desktop_core::transfer::{ImportMode, ImportSummary, Review, confirm_request};

    use super::*;

    #[test]
    fn the_import_text_keeps_its_lines_and_drops_hidden_characters() {
        assert_eq!(shown_import_text("a\nb\u{202e}c"), "a\nb\u{FFFD}c");
        let summary: ImportSummary = serde_json::from_value(serde_json::json!({
            "mode": "replace",
            "games": { "new": 1, "changed": 0, "unchanged": 0, "skipped": 0 },
            "launch_configs": { "new": 0, "changed": 0, "unchanged": 0, "skipped": 0 },
            "matchers": { "new": 0, "changed": 0, "unchanged": 0, "skipped": 0 },
            "sessions": { "new": 0, "changed": 0, "unchanged": 0, "skipped": 0 },
            "themes": { "new": 0, "changed": 0, "unchanged": 0, "skipped": 0 },
            "backup_configs": { "new": 0, "changed": 0, "unchanged": 0, "skipped": 0 },
            "backup_configs_dropped": [],
            "backup_configs_dropped_total": 0,
            "kept_for_backups": [],
            "unconfirmed_launch_configs": 0,
            "settings_changed": [],
            "settings_skipped": [],
            "settings_skipped_total": 0,
            "skipped": [],
            "skipped_total": 0,
            "theme_repairs": [],
            "theme_repairs_total": 0,
            "deleted": null,
        }))
        .expect("summary");
        let request = confirm_request(&summary, &Review::default());
        assert_eq!(request.mode, ImportMode::Replace);
        assert_eq!(shown_import_text(&request.message), request.message);
    }
}

/// The native confirmations of save backups ([ADR 0028]): deleting a snapshot, restoring one,
/// and a retention change that keeps fewer snapshots. Purging a deleted game ([ADR 0050]) uses it
/// too: the core writes that text in `desktop_core::games::purge_confirm_request`. The core writes the text ([`desktop_core::backups::confirm`]); a name or a path in it
/// is already escaped there. Only the button with the core's approve label approves.
///
/// The dialog takes the one native-dialog slot (`crate::picker::begin`): while a picker or another
/// confirmation is open, the request is declined without a dialog.
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
/// [ADR 0050]: ../../../../docs/decisions/0050-the-deleted-games-view-on-the-desktop.md
pub(crate) struct NativeBackupConfirmer {
    window: WebviewWindow<Wry>,
}

impl NativeBackupConfirmer {
    pub(crate) const fn new(window: WebviewWindow<Wry>) -> Self {
        Self { window }
    }
}

impl desktop_core::backups::BackupConfirmer for NativeBackupConfirmer {
    /// As [`NativeConfirmer::confirm`]: the dialog runs on the main thread and this task only
    /// awaits a channel.
    async fn confirm(&self, request: &desktop_core::backups::BackupConfirmRequest) -> Confirmation {
        let Some(_slot) = crate::picker::begin() else {
            return Confirmation::Declined;
        };
        let approve = request.approve.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.window
            .dialog()
            .message(shown_import_text(&request.message))
            .title(shown_import_text(&request.title))
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                request.approve.clone(),
                request.cancel.clone(),
            ))
            .parent(&self.window)
            .show_with_result(move |result| {
                let _ = tx.send(result);
            });
        match rx.await {
            Ok(MessageDialogResult::Custom(label)) if label == approve => Confirmation::Approved,
            _ => Confirmation::Declined,
        }
    }
}

/// The root move's confirmation ([ADR 0030]), as [`NativeBackupConfirmer`] shows it, but inside a
/// dialog slot that the command already holds: `backups_root_change_via_picker` keeps the one
/// native-dialog slot from its folder picker through this dialog.
///
/// [ADR 0030]: ../../../../docs/decisions/0030-the-backups-root-and-moving-it.md
pub(crate) struct NativeSlotBackupConfirmer<'a> {
    window: WebviewWindow<Wry>,
    _slot: &'a crate::picker::OpenGuard,
}

impl<'a> NativeSlotBackupConfirmer<'a> {
    pub(crate) const fn new(
        window: WebviewWindow<Wry>,
        slot: &'a crate::picker::OpenGuard,
    ) -> Self {
        Self {
            window,
            _slot: slot,
        }
    }
}

impl desktop_core::backups::BackupConfirmer for NativeSlotBackupConfirmer<'_> {
    async fn confirm(&self, request: &desktop_core::backups::BackupConfirmRequest) -> Confirmation {
        let approve = request.approve.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.window
            .dialog()
            .message(shown_import_text(&request.message))
            .title(shown_import_text(&request.title))
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                request.approve.clone(),
                request.cancel.clone(),
            ))
            .parent(&self.window)
            .show_with_result(move |result| {
                let _ = tx.send(result);
            });
        match rx.await {
            Ok(MessageDialogResult::Custom(label)) if label == approve => Confirmation::Approved,
            _ => Confirmation::Declined,
        }
    }
}
