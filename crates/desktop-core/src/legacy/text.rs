//! The text of the v2 import's native review ([ADR 0031] § The import review, [ADR 0032]).
//!
//! The counts come first, in fixed words; then the sections of the shared [`Review`]: each program
//! of a new game with its arguments, and each save folder that the import adds. No game name is
//! shown: a v2 name has fewer rules than a path, and could pose as a line of a section.
//!
//! [ADR 0031]: ../../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md
//! [ADR 0032]: ../../../../docs/decisions/0032-v2-import-re-run-fills-save-backup-settings.md

use super::{LegacyCounts, SettingsStatus, SgdbKeyOutcome};
use crate::transfer::review::Review;

/// `H h M min` for a playtime in seconds.
fn playtime(seconds: i64) -> String {
    let minutes = seconds.max(0) / 60;
    format!("{} h {} min", minutes / 60, minutes % 60)
}

/// The title and text of the review.
pub(super) fn confirm_text(counts: &LegacyCounts, review: &Review) -> (String, String) {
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
            "Program paths and save folders are not imported on this system: they are Windows \
             paths. The games are still tracked by their program's file name."
                .to_owned(),
        );
    } else if counts.dropped_paths > 0 {
        lines.push(format!(
            "Games without a launch path, because the path or its arguments were refused: {}",
            counts.dropped_paths
        ));
    }
    if counts.backup_configs > 0 {
        lines.push(format!(
            "Save backup settings added: {}. v2's remote save becomes an automatic local \
             snapshot after a session.",
            counts.backup_configs
        ));
    }
    if counts.backup_configs_already_set > 0 {
        lines.push(format!(
            "Games that have save backup settings already, and keep them: {}",
            counts.backup_configs_already_set
        ));
    }
    if counts.backup_configs_dropped > 0 {
        lines.push(format!(
            "Save backup settings left out, because the save folder or a value is refused: {}",
            counts.backup_configs_dropped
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
    lines.extend(review.lines());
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
    use uuid::Uuid;

    use super::*;
    use crate::transfer::review::ReviewEntry;

    fn counts() -> LegacyCounts {
        LegacyCounts {
            games: 12,
            total_seconds: 100 * 3600 + 5 * 60 + 59,
            sessions: 10,
            duplicates: 0,
            skipped: 0,
            dropped_paths: 0,
            launch_configs_supported: true,
            backup_configs: 0,
            backup_configs_already_set: 0,
            backup_configs_dropped: 0,
            settings_status: SettingsStatus::Imported,
            settings: 4,
            themes: 3,
            sgdb_key: SgdbKeyOutcome::None,
        }
    }

    #[test]
    fn the_review_shows_the_counts() {
        let (title, text) = confirm_text(&counts(), &Review::default());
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
        assert!(!text.contains("Save"));
        assert!(!text.contains("Programs"));
    }

    #[test]
    fn the_review_names_what_is_skipped_or_left_out() {
        let mut c = counts();
        c.duplicates = 2;
        c.skipped = 1;
        c.dropped_paths = 3;
        c.backup_configs = 4;
        c.backup_configs_already_set = 5;
        c.backup_configs_dropped = 6;
        c.sgdb_key = SgdbKeyOutcome::KeyExists;
        c.settings_status = SettingsStatus::Unsupported;
        let (_, text) = confirm_text(&c, &Review::default());
        assert!(
            text.contains("already in the library, skipped: 2"),
            "{text}"
        );
        assert!(text.contains("cannot be imported, skipped: 1"));
        assert!(text.contains("arguments were refused: 3"));
        assert!(text.contains("Save backup settings added: 4."));
        assert!(text.contains("automatic local snapshot"));
        assert!(text.contains("have save backup settings already, and keep them: 5"));
        assert!(text.contains("is refused: 6"));
        assert!(text.contains("a key is already saved"));
        assert!(text.contains("settings.json cannot be used"));
    }

    #[test]
    fn the_review_lists_programs_and_save_folders() {
        let mut review = Review::default();
        review.push(ReviewEntry::Program {
            owner: Uuid::from_u128(1),
            target: r"C:\Games\a.exe".to_owned(),
            arguments: Some("-w".to_owned()),
        });
        review.push(ReviewEntry::SaveFolder {
            owner: Uuid::from_u128(1),
            path: r"C:\Users\player\Saved Games\A".to_owned(),
        });
        let (_, text) = confirm_text(&counts(), &review);
        assert!(
            text.contains(
                "Programs that the import adds or changes (1):\n  C:\\Games\\a.exe\n    arguments: -w"
            ),
            "{text}"
        );
        assert!(text.contains(
            "Save folders that the import adds or changes (1):\n  C:\\Users\\player\\Saved Games\\A"
        ));
        assert!(!text.contains("Addresses"));
    }

    #[test]
    fn on_linux_the_review_says_no_paths_are_imported() {
        let mut c = counts();
        c.launch_configs_supported = false;
        let (_, text) = confirm_text(&c, &Review::default());
        assert!(text.contains("Program paths and save folders are not imported on this system"));
    }

    #[test]
    fn playtime_is_hours_and_minutes() {
        assert_eq!(playtime(0), "0 h 0 min");
        assert_eq!(playtime(3599), "0 h 59 min");
        assert_eq!(playtime(360_000_000), "100000 h 0 min");
        assert_eq!(playtime(-5), "0 h 0 min");
    }
}
