//! The import review ([ADR 0031] § The import review): the programs, addresses and save folders
//! that an import would add or change, the text of the review's sections, and the reviewed set
//! that the second plan checks against. Both imports use it: the JSON import and the v2 import.
//!
//! **The reviewed set.** The first plan, in a read transaction, collects every entry the review
//! lists, also those behind "and N more". The second plan, inside the write transaction, gets that
//! set and skips any program, address or save path it would add or change that is not in it, so
//! the import never writes one that the user did not see. An entry is the owner (the launch
//! config's ID, the game's ID, or a v2 entry's `legacy_key`) with its value: the same value for
//! another owner is not reviewed.
//!
//! **The text.** Every value here passed checks that refuse control characters, line breaks and
//! Unicode format characters (the typed-path checks, the URI checks, the argument checks). The
//! text is still escaped with [`escape_hidden`], so that a value that slipped through could not
//! start a line of its own or reorder the text.
//!
//! [ADR 0031]: ../../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::backups::confirm::escape_hidden;
use crate::backups::known;
use crate::backups::save_path::{
    self, KnownFolders, SavePathContext, SavePathError, SavePathReason,
};
use crate::error::CoreResult;
use crate::games::validate;
#[cfg(test)]
use crate::games::validate::Platform;

/// The most entries each section of the review lists.
pub const MAX_REVIEW_ENTRIES: usize = 15;
/// The longest line of the review, in characters.
pub const MAX_REVIEW_LINE_CHARS: usize = 120;

/// Why a save backup config of an import was dropped. The game imports without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ConfigDropReason {
    /// The save path fails the typed-path checks of ADR 0014: not absolute, no drive on Windows,
    /// a network (UNC) or device path, a `..` segment, a control or format character.
    InvalidPath,
    /// The save path check: a file-system or drive root.
    Root,
    /// The save path check: the home folder, or a folder that contains it.
    Home,
    /// The save path check: a well-known user folder itself.
    UserFolder,
    /// The save path check: an OS folder or a folder inside it.
    SystemFolder,
    /// The save path check: a shared top-level folder itself.
    SharedFolder,
    /// The save path check: a Wine prefix's user folders.
    WinePrefix,
    /// The save path check: GTT's data folder or the backups root.
    GttData,
    /// v2 import on Linux: v2's save paths are Windows paths.
    WindowsPath,
    /// v2 import: `isRemoteSaveEnabled`, `remoteSaveAfterMinutes` or `retainSaveForDays` has the
    /// wrong JSON type.
    InvalidValue,
    /// The save path was not in the import review: the data changed while the review was open.
    NotReviewed,
}

impl From<SavePathReason> for ConfigDropReason {
    fn from(reason: SavePathReason) -> Self {
        match reason {
            SavePathReason::Root => Self::Root,
            SavePathReason::Home => Self::Home,
            SavePathReason::UserFolder => Self::UserFolder,
            SavePathReason::SystemFolder => Self::SystemFolder,
            SavePathReason::SharedFolder => Self::SharedFolder,
            SavePathReason::WinePrefix => Self::WinePrefix,
            SavePathReason::GttData => Self::GttData,
        }
    }
}

/// The typed-path checks of [ADR 0014] and the save path check of [ADR 0028] on a save path
/// from an import, with the rules of `context.known.platform`. When `context` has a resolved form
/// (the rules of this machine) and the folder exists, the check runs on its resolved form too, so
/// a link in a parent cannot hide the home folder or a known folder. A folder that does not exist
/// is checked as text only. Blocking when the context has a resolved form.
///
/// [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
pub(crate) fn check_imported_save_path(
    path: &str,
    context: &SavePathContext,
) -> Result<(), ConfigDropReason> {
    validate::absolute_path_on(
        "save_path",
        path,
        validate::MAX_TEXT_CHARS,
        context.known.platform,
    )
    .map_err(|_| ConfigDropReason::InvalidPath)?;
    save_path::check_save_path_on_disk(path, context).map_err(|error| match error {
        SavePathError::Invalid => ConfigDropReason::InvalidPath,
        SavePathError::Rejected(reason) => reason.into(),
    })
}

/// The context of the save path check for an import: the known folders (from the OS, or given by
/// a test), GTT's data folder and the backups root in use, with their resolved form when the
/// rules are this machine's.
pub(crate) async fn save_path_context(
    conn: &mut SqliteConnection,
    data_folder: &std::path::Path,
    known: KnownFolders,
) -> CoreResult<SavePathContext> {
    let root = crate::backups::root::read(conn, data_folder).await?;
    let context = SavePathContext::new(
        known,
        data_folder.to_string_lossy().into_owned(),
        root.path.to_string_lossy().into_owned(),
    );
    tokio::task::spawn_blocking(move || context.with_resolved())
        .await
        .map_err(|e| crate::error::CoreError::Internal {
            detail: e.to_string(),
        })
}

/// The known folders of this machine, read on a blocking thread.
pub(crate) async fn known_folders_from_os() -> CoreResult<KnownFolders> {
    tokio::task::spawn_blocking(known::from_os)
        .await
        .map_err(|e| crate::error::CoreError::Internal {
            detail: e.to_string(),
        })
}

/// The known folders the tests use, whatever the machine: a user `player` with the rules of
/// `platform`.
#[cfg(test)]
pub(crate) fn test_known_folders(platform: Platform) -> KnownFolders {
    match platform {
        Platform::Unix => KnownFolders {
            platform,
            home: Some("/home/player".to_owned()),
            user_folders: vec!["/home/player/Documents".to_owned()],
            windows_folder: None,
            shared_folders: Vec::new(),
        },
        Platform::Windows => KnownFolders {
            platform,
            home: Some(r"C:\Users\player".to_owned()),
            user_folders: vec![r"C:\Users\player\Documents".to_owned()],
            windows_folder: Some(r"C:\Windows".to_owned()),
            shared_folders: vec![r"C:\Program Files".to_owned()],
        },
    }
}

/// One entry of the review.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ReviewEntry {
    /// An executable launch config: its target and arguments.
    Program {
        owner: Uuid,
        target: String,
        arguments: Option<String>,
    },
    /// A URI launch config.
    Address { owner: Uuid, uri: String },
    /// A save backup config's save path.
    SaveFolder { owner: Uuid, path: String },
}

/// The entries an import adds or changes that the review lists, in the order they were found,
/// and the set of them (also those that the text leaves out behind "and N more").
#[derive(Debug, Clone, Default)]
pub struct Review {
    entries: Vec<ReviewEntry>,
    set: HashSet<ReviewEntry>,
}

impl Review {
    /// Adds an entry; one that is there already is not added twice.
    pub(crate) fn push(&mut self, entry: ReviewEntry) {
        if self.set.insert(entry.clone()) {
            self.entries.push(entry);
        }
    }

    /// Whether the review had this entry.
    pub(crate) fn contains(&self, entry: &ReviewEntry) -> bool {
        self.set.contains(entry)
    }

    /// Whether the review lists nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The lines of the review's sections, each section after an empty line. Empty when there
    /// is no entry.
    pub(crate) fn lines(&self) -> Vec<String> {
        let mut programs = Vec::new();
        let mut addresses = Vec::new();
        let mut folders = Vec::new();
        for entry in &self.entries {
            match entry {
                // The arguments on a line of their own, each value cut on its own, so a long
                // target never hides the arguments (or the reverse).
                ReviewEntry::Program {
                    target, arguments, ..
                } => programs.push(match arguments {
                    Some(arguments) => vec![
                        format!("  {}", review_line(target)),
                        format!("    arguments: {}", review_line(arguments)),
                    ],
                    None => vec![format!("  {}", review_line(target))],
                }),
                ReviewEntry::Address { uri, .. } => {
                    let scheme = uri.split_once(':').map_or("", |(scheme, _)| scheme);
                    addresses.push(vec![format!(
                        "  {}",
                        review_line(&format!("{}: {uri}", scheme.to_ascii_lowercase()))
                    )]);
                }
                ReviewEntry::SaveFolder { path, .. } => {
                    folders.push(vec![format!("  {}", review_line(path))]);
                }
            }
        }
        let mut lines = Vec::new();
        section(
            &mut lines,
            "Programs that the import adds or changes",
            &programs,
        );
        section(
            &mut lines,
            "Addresses (URIs) that the import adds or changes",
            &addresses,
        );
        section(
            &mut lines,
            "Save folders that the import adds or changes",
            &folders,
        );
        lines
    }
}

/// Appends one section: an empty line, the heading with the count, at most
/// [`MAX_REVIEW_ENTRIES`] entries (each one line, or two for a program with arguments), then
/// "and N more". Nothing for no entries.
fn section(lines: &mut Vec<String>, heading: &str, entries: &[Vec<String>]) {
    if entries.is_empty() {
        return;
    }
    lines.push(String::new());
    lines.push(format!("{heading} ({}):", entries.len()));
    for entry in entries.iter().take(MAX_REVIEW_ENTRIES) {
        lines.extend(entry.iter().cloned());
    }
    if entries.len() > MAX_REVIEW_ENTRIES {
        lines.push(format!("  and {} more", entries.len() - MAX_REVIEW_ENTRIES));
    }
}

/// A value as the review shows it: cut in the middle to [`MAX_REVIEW_LINE_CHARS`], and any
/// hidden character escaped. The values passed checks that refuse those characters, so an escape
/// here means a check let one through: it is logged.
pub(crate) fn review_line(value: &str) -> String {
    if value.chars().any(validate::is_hidden) {
        tracing::warn!("a value of the import review has a hidden character; it is escaped");
    }
    escape_hidden(&cut_middle(value, MAX_REVIEW_LINE_CHARS))
}

/// `text` cut in the middle to at most `max` characters, with `…` where text is left out, so the
/// start (a drive or a scheme) and the end (a file name) stay.
pub(crate) fn cut_middle(text: &str, max: usize) -> String {
    let total = text.chars().count();
    if total <= max {
        return text.to_owned();
    }
    let keep = max.saturating_sub(1);
    let head = keep / 2;
    let tail = keep - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(total - tail).collect();
    format!("{start}…{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(n: u128, target: &str, arguments: Option<&str>) -> ReviewEntry {
        ReviewEntry::Program {
            owner: Uuid::from_u128(n),
            target: target.to_owned(),
            arguments: arguments.map(str::to_owned),
        }
    }

    #[test]
    fn an_empty_review_has_no_section() {
        assert!(Review::default().lines().is_empty());
    }

    #[test]
    fn sections_come_in_order_and_empty_ones_are_left_out() {
        let mut review = Review::default();
        review.push(ReviewEntry::SaveFolder {
            owner: Uuid::from_u128(1),
            path: "/games/saves".to_owned(),
        });
        review.push(program(2, "/games/a", Some("-w")));
        review.push(ReviewEntry::Address {
            owner: Uuid::from_u128(3),
            uri: "Steam://rungameid/1".to_owned(),
        });
        let text = review.lines().join("\n");
        assert_eq!(
            text,
            "\nPrograms that the import adds or changes (1):\n  /games/a\n    arguments: -w\n\
             \nAddresses (URIs) that the import adds or changes (1):\n  steam: Steam://rungameid/1\n\
             \nSave folders that the import adds or changes (1):\n  /games/saves"
        );
        let mut only_folders = Review::default();
        only_folders.push(ReviewEntry::SaveFolder {
            owner: Uuid::from_u128(1),
            path: "/games/saves".to_owned(),
        });
        let text = only_folders.lines().join("\n");
        assert!(!text.contains("Programs"));
        assert!(!text.contains("Addresses"));
    }

    #[test]
    fn each_section_shows_at_most_15_then_how_many_more() {
        let mut review = Review::default();
        for n in 0..40 {
            review.push(program(n, &format!("/games/{n}"), None));
        }
        for n in 0..15 {
            review.push(ReviewEntry::SaveFolder {
                owner: Uuid::from_u128(n),
                path: format!("/saves/{n}"),
            });
        }
        let lines = review.lines();
        let programs = lines.iter().filter(|l| l.starts_with("  /games/")).count();
        assert_eq!(programs, MAX_REVIEW_ENTRIES);
        assert!(lines.contains(&"  and 25 more".to_owned()), "{lines:?}");
        assert!(lines.contains(&"  /games/14".to_owned()));
        assert!(!lines.contains(&"  /games/15".to_owned()));
        // Exactly 15: no "and 0 more".
        assert_eq!(lines.iter().filter(|l| l.contains("more")).count(), 1);
        // The full set is kept behind "and N more".
        assert!(review.contains(&program(39, "/games/39", None)));
        assert!(!review.contains(&program(39, "/games/38", None)));
        assert!(!review.contains(&program(40, "/games/39", None)));
    }

    #[test]
    fn a_long_value_is_cut_in_the_middle() {
        let long = format!("C:\\{}\\game.exe", "a".repeat(300));
        let line = review_line(&long);
        assert_eq!(line.chars().count(), MAX_REVIEW_LINE_CHARS);
        assert!(line.starts_with("C:\\aaa"));
        assert!(line.ends_with("a\\game.exe"));
        assert_eq!(line.matches('…').count(), 1);
        let short = "C:\\Games\\game.exe";
        assert_eq!(review_line(short), short);
        let exact = "é".repeat(MAX_REVIEW_LINE_CHARS);
        assert_eq!(review_line(&exact), exact);
        assert_eq!(cut_middle("abcdef", 5), "ab…ef");
    }

    #[test]
    fn a_program_shows_its_arguments_on_a_line_of_their_own_and_cuts_each_alone() {
        let target = format!("C:\\Games\\{}\\game.exe", "t".repeat(300));
        let arguments = format!("-first {} -last", "a".repeat(300));
        let mut review = Review::default();
        review.push(program(1, &target, Some(&arguments)));
        let lines = review.lines();
        assert_eq!(lines.len(), 4, "{lines:?}");
        let (shown_target, shown_arguments) = (&lines[2], &lines[3]);
        assert!(shown_target.starts_with("  C:\\Games\\ttt"));
        assert!(shown_target.ends_with("t\\game.exe"), "{shown_target}");
        assert_eq!(shown_target.chars().count(), 2 + MAX_REVIEW_LINE_CHARS);
        assert!(shown_arguments.starts_with("    arguments: -first aaa"));
        assert!(shown_arguments.ends_with("a -last"), "{shown_arguments}");
        assert_eq!(
            shown_arguments.chars().count(),
            "    arguments: ".len() + MAX_REVIEW_LINE_CHARS
        );
        // A program without arguments has no arguments line.
        let mut review = Review::default();
        review.push(program(1, "/games/a", None));
        assert_eq!(
            review.lines(),
            [
                "",
                "Programs that the import adds or changes (1):",
                "  /games/a"
            ]
        );
    }

    #[test]
    fn hidden_characters_are_escaped_anyway() {
        for hidden in [
            '\n', '\r', '\u{202e}', '\u{200b}', '\u{2028}', '\u{0}', '\u{feff}',
        ] {
            let line = review_line(&format!("/games/a{hidden}b"));
            assert!(!line.contains(hidden), "{hidden:?}: {line}");
            assert!(line.contains("\\u{"), "{line}");
        }
        let mut review = Review::default();
        review.push(program(1, "/games/a\nPrograms: none", None));
        let lines = review.lines();
        assert_eq!(lines.len(), 3, "{lines:?}");
    }
}
