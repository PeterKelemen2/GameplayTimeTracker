//! The native confirmations of save backups ([ADR 0028] § Deleting a snapshot, § Restore).
//!
//! The core writes the text in pure functions; the shell shows it in a native dialog, modal to
//! the main window, and returns the answer through a [`BackupConfirmer`]. The page never sees or
//! answers the dialog. Only the button labelled [`BackupConfirmRequest::approve`] approves.
//!
//! Every value is on its own labelled line, and the game's name comes last. A control or Unicode
//! format character in a value is shown as a `\u{…}` escape, so a value cannot start a line of
//! its own or reorder the text.
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md

use std::future::Future;

use jiff::tz::TimeZone;

use super::SnapshotTrigger;
use crate::games::validate;
use crate::launcher::Confirmation;
use crate::model::Timestamp;

/// What the shell shows in the native dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupConfirmRequest {
    pub title: String,
    pub message: String,
    /// The label of the approve button.
    pub approve: String,
    /// The label of the other button.
    pub cancel: String,
}

/// Asks the user to approve a backup operation. The shell implements it with a native dialog
/// opened from Rust ([ADR 0014]).
///
/// [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
pub trait BackupConfirmer: Sync {
    /// Shows the request and waits for the answer without blocking the async runtime. A dialog
    /// that closes without an answer, or that cannot open, is [`Confirmation::Declined`].
    fn confirm(&self, request: &BackupConfirmRequest) -> impl Future<Output = Confirmation> + Send;
}

/// `text` with every control character, Unicode format character and line or paragraph
/// separator written as a `\u{…}` escape. For file paths, which can hold any character.
#[must_use]
pub fn escape_hidden(text: &str) -> String {
    escape_with(text, validate::is_hidden)
}

fn escape_with(text: &str, hidden: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if hidden(c) {
            out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// A game's name as a dialog shows it: every run of white space made one space, and the
/// characters that a name refuses escaped (names keep the format characters that emoji use).
pub(crate) fn shown_name(name: &str) -> String {
    let collapsed = name.split_whitespace().collect::<Vec<_>>().join(" ");
    escape_with(&collapsed, validate::is_hidden_in_name)
}

/// The local time of `at` as `2026-12-17 21:05`.
pub(crate) fn local_time(at: Timestamp, zone: &TimeZone) -> String {
    jiff::Timestamp::from_millisecond(at).map_or_else(
        |_| "(unknown time)".to_owned(),
        |time| {
            let local = zone.to_datetime(time);
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                local.year(),
                local.month(),
                local.day(),
                local.hour(),
                local.minute()
            )
        },
    )
}

/// How a dialog names a trigger.
pub(crate) const fn trigger_label(trigger: SnapshotTrigger) -> &'static str {
    match trigger {
        SnapshotTrigger::Auto => "Automatic, after a session",
        SnapshotTrigger::Manual => "Manual",
        SnapshotTrigger::PreRestore => "Before a restore",
    }
}

/// What the delete confirmation shows of a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotDeleteInfo {
    pub game_name: String,
    pub trigger: SnapshotTrigger,
    pub created_at: Timestamp,
    pub file_count: i64,
}

/// The confirmation of `backups_snapshot_delete` ([ADR 0028] § Deleting a snapshot). The
/// approve button is **Delete**.
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
#[must_use]
pub fn delete_confirm_request(info: &SnapshotDeleteInfo, zone: &TimeZone) -> BackupConfirmRequest {
    let lines = [
        "This snapshot of the game's saves is deleted. It cannot be restored afterwards. The \
         files in the save folder are not touched."
            .to_owned(),
        String::new(),
        format!("Taken: {}", local_time(info.created_at, zone)),
        format!("Trigger: {}", trigger_label(info.trigger)),
        format!("Files: {}", info.file_count),
        format!("Game: {}", shown_name(&info.game_name)),
    ];
    BackupConfirmRequest {
        title: "Delete this snapshot?".to_owned(),
        message: lines.join("\n"),
        approve: "Delete".to_owned(),
        cancel: "Cancel".to_owned(),
    }
}
