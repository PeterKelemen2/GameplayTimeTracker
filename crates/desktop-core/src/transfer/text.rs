//! The text of the native import review ([ADR 0024] § Confirmation and backup, [ADR 0031] § The
//! import review).
//!
//! The counts come first, in fixed words: no game, config or theme name. The settings that change
//! are named by their registry key (`data.backup_db_on_exit`): each key is looked up in the fixed
//! registry and the registry's own text is shown, so a file can turn off a backup or slow
//! tracking only in plain view. Their values and the skipped keys are not shown.
//!
//! Then the sections of the [`Review`]: the programs, addresses and save folders that the import
//! adds or changes. These are values from the file, each of which passed checks that refuse
//! control characters, line breaks and format characters; the review escapes any that slipped
//! through, and cuts each line to 120 characters. Game names are never shown.
//!
//! [ADR 0024]: ../../../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
//! [ADR 0031]: ../../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md

use super::review::Review;
use super::{ImportCounts, ImportMode, ImportSummary};
use crate::settings;

/// What the shell shows in the native dialog. Only the button labelled [`approve`](Self::approve)
/// approves; closing the dialog in any other way declines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportConfirmRequest {
    pub mode: ImportMode,
    pub title: String,
    pub message: String,
    /// The label of the approve button: `Import` or `Replace`.
    pub approve: String,
    /// The label of the other button.
    pub cancel: String,
}

fn counts_line(label: &str, counts: &ImportCounts, with_changed: bool) -> String {
    let mut parts = vec![format!("{} new", counts.new)];
    if with_changed {
        parts.push(format!("{} changed", counts.changed));
        parts.push(format!("{} unchanged", counts.unchanged));
    }
    parts.push(format!("{} skipped", counts.skipped));
    format!("{label}: {}", parts.join(", "))
}

/// The request for the summary of the first plan and its review.
#[must_use]
pub fn confirm_request(summary: &ImportSummary, review: &Review) -> ImportConfirmRequest {
    let mut lines = Vec::new();
    let (title, approve) = match summary.mode {
        ImportMode::Merge => {
            lines.push(
                "The file is merged into the data of Gameplay Time Tracker. Entries that are \
                 already here are updated from the file."
                    .to_owned(),
            );
            ("Import this file?", "Import")
        }
        ImportMode::Replace => {
            lines.push(
                "ALL games, sessions, launch configs, process matchers and custom themes are \
                 deleted, and the settings in the file are reset. Then the file is imported in \
                 their place."
                    .to_owned(),
            );
            if let Some(deleted) = &summary.deleted {
                lines.push(format!(
                    "Deleted: {} games, {} sessions, {} launch configs, {} process matchers, {} \
                     custom themes",
                    deleted.games,
                    deleted.sessions,
                    deleted.launch_configs,
                    deleted.matchers,
                    deleted.themes
                ));
                if deleted.games_kept_for_backups > 0 {
                    lines.push(format!(
                        "Kept for their save backups: {} games. They are hidden, and keep their \
                         snapshots and backup settings.",
                        deleted.games_kept_for_backups
                    ));
                }
            }
            ("Replace all data with this file?", "Replace")
        }
    };
    lines.push(String::new());
    lines.push(counts_line("Games", &summary.games, true));
    lines.push(counts_line("Launch configs", &summary.launch_configs, true));
    lines.push(counts_line("Process matchers", &summary.matchers, true));
    lines.push(counts_line("Sessions", &summary.sessions, false));
    lines.push(counts_line("Themes", &summary.themes, true));
    lines.push(counts_line(
        "Save backup settings",
        &summary.backup_configs,
        true,
    ));
    if summary.backup_configs_dropped_total > 0 {
        lines.push(format!(
            "Save backup settings left out, because their save folder is not allowed: {}",
            summary.backup_configs_dropped_total
        ));
    }
    // Registry keys only: a key the registry does not know is neither counted nor shown.
    let changed: Vec<&'static str> = summary
        .settings_changed
        .iter()
        .filter_map(|key| settings::find(key).map(|def| def.key))
        .collect();
    lines.push(format!(
        "Settings: {} change, {} skipped",
        changed.len(),
        summary.settings_skipped_total
    ));
    if !changed.is_empty() {
        lines.push(format!("Settings that change: {}", changed.join(", ")));
    }
    lines.extend(review.lines());
    lines.push(String::new());
    if summary.unconfirmed_launch_configs > 0 {
        lines.push(format!(
            "{} launch configs are new or changed. Gameplay Time Tracker asks before it starts \
             each of them for the first time.",
            summary.unconfirmed_launch_configs
        ));
    }
    lines.push(
        "A backup of the database is made first. Continue only if you trust where the file \
         came from."
            .to_owned(),
    );
    ImportConfirmRequest {
        mode: summary.mode,
        title: title.to_owned(),
        message: lines.join("\n"),
        approve: approve.to_owned(),
        cancel: "Cancel".to_owned(),
    }
}
