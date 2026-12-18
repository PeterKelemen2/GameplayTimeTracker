//! The importer for Gameplay Time Tracker v2.0.0 data (docs/legacy-import.md, [ADR 0009],
//! [ADR 0027]).
//!
//! The import has two steps, so the shell can ask the user in between:
//!
//! 1. **Plan** ([`Legacy::plan_detected`], [`Legacy::plan_picked`]). Reads `data.json` and
//!    `settings.json` from the folder ([`files`]: regular files only, at most 16 MiB each),
//!    checks the v2.0.0 format, and works out what each entry and setting becomes. It writes
//!    nothing. [`LegacyPlan::confirm_text`] is the native import review ([ADR 0031]): the counts,
//!    then the programs and save folders that the import adds.
//! 2. **Apply** ([`Legacy::apply`]). Makes a pre-import database backup ([ADR 0026]), then writes
//!    every game, launch config, matcher, session, backup config, theme and setting in one
//!    transaction, and sets `legacy.imported_at`. The duplicate checks run again inside the
//!    transaction, and a program or save folder that the review did not show is skipped. After the
//!    commit it stores the SGDB key (only if none is stored yet), emits `games-changed`,
//!    `settings-changed` and `theme-changed` as needed, and starts the asset pipeline for the new
//!    games in the background.
//!
//! **Stable IDs.** `game.legacy_key` is `UUIDv5(GTT_LEGACY_NAMESPACE, name)`, where `name` joins
//! the trimmed `gameName`, `TotalPlay` in seconds, `lastPlay` in seconds and `lastPlayDate` as it
//! is in the file (the decoded JSON string; empty when missing) with `\n`. The imported session's
//! id is `UUIDv5(legacy_key, "last-session")`. The same file therefore gives the same ids on any
//! PC, in any time zone.
//!
//! **Save backup settings** ([ADR 0032]). An entry with a `localSavePath` gets a backup config,
//! after the save path check. An entry whose `legacy_key` a game has already (an earlier import,
//! also of a deleted game) creates nothing else: it only gives that game a backup config, and only
//! when the game has none. So the import, run again after M3, fills the save backup settings.
//!
//! **What is never imported**: image files and image paths, the SFTP remote and its password, and
//! on Linux a launch config or a save path. Imported launch configs are never confirmed.
//!
//! **Internal state.** `legacy.imported_at` and `legacy.offer_dismissed_at` live in
//! `application_settings` as epoch milliseconds. They are not in the settings registry, so
//! `settings_get_all` does not return them and `settings_set` refuses them.
//!
//! [ADR 0009]: ../../../docs/decisions/0009-legacy-import-v2-only-with-last-session.md
//! [ADR 0026]: ../../../docs/decisions/0026-database-backup.md
//! [ADR 0027]: ../../../docs/decisions/0027-v2-importer-in-m3.md
//! [ADR 0031]: ../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md
//! [ADR 0032]: ../../../docs/decisions/0032-v2-import-re-run-fills-save-backup-settings.md

mod data;
pub(crate) mod files;
mod platform;
mod settings_file;
mod store;
mod text;

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use uuid::Uuid;

pub use self::data::MAX_TOTAL_SECONDS;
use self::data::{EntryPlan, PlannedGame, Rules};
pub use self::files::MAX_FILE_BYTES;
use self::files::ReadError;
#[cfg(windows)]
pub(crate) use self::platform::known_folder;
pub use self::platform::{STARTUP_SHORTCUT_NAME, V2_FOLDER_NAME};
use self::settings_file::PlannedSettings;
pub use self::settings_file::wpf_to_css;
use crate::assets::Assets;
use crate::backups::save_path::KnownFolders;
use crate::db;
use crate::db_backup::DbBackups;
use crate::error::{CoreError, CoreResult};
use crate::events::{EventBus, GamesChanged, SettingsChanged};
use crate::games::validate::{self, Platform};
use crate::ids::{GameId, LocalUserId, ThemeProfileId};
use crate::model::Timestamp;
use crate::secrets::Secrets;
use crate::sessions::Sessions;
use crate::themes::Themes;
use crate::transfer::ConfigDropReason;
use crate::transfer::review::{self, Review, ReviewEntry};

/// The namespace of every `legacy_key` (legacy-import.md § Stable IDs). Fixed for good: changing it
/// would make an import on another PC count the same playtime twice in the cloud.
pub const GTT_LEGACY_NAMESPACE: Uuid = Uuid::from_u128(0xb24d_2a1e_2787_42de_abcc_7a2d_807c_e25b);

/// The most entries of `data.json` that the importer takes. A v2 library has a few hundred at most.
pub const MAX_ENTRIES: usize = 10_000;

/// The internal key of the time of the last import (epoch milliseconds).
pub const IMPORTED_AT_KEY: &str = "legacy.imported_at";

/// The internal key of the time the user dismissed the library banner (epoch milliseconds).
pub const OFFER_DISMISSED_AT_KEY: &str = "legacy.offer_dismissed_at";

/// The v2.0.0 release, which converts older data.
pub const V2_RELEASE_URL: &str =
    "https://github.com/PeterKelemen2/GameplayTimeTracker/releases/tag/v2.0.0";

/// The message for data that v2.0.0 did not write (legacy-import.md § Supported versions).
pub const UNSUPPORTED_MESSAGE: &str = "This data was not created by Gameplay Time Tracker 2.0.0. \
     Download v2.0.0 from the releases page, open it once so it converts your data, then run the \
     import again.";

/// `game.legacy_key` of an entry: see the module documentation. `name` is the trimmed `gameName`,
/// `date` the `lastPlayDate` string as decoded from the file (empty when missing).
#[must_use]
pub fn legacy_key(name: &str, total_seconds: u128, last_seconds: u128, date: &str) -> Uuid {
    let text = format!("{name}\n{total_seconds}\n{last_seconds}\n{date}");
    Uuid::new_v5(&GTT_LEGACY_NAMESPACE, text.as_bytes())
}

/// The id of the imported last session of the game with this `legacy_key`.
#[must_use]
pub fn session_id(legacy_key: Uuid) -> Uuid {
    Uuid::new_v5(&legacy_key, b"last-session")
}

/// Why the importer cannot use the files at all. Each has an error code `legacy.<name>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum LegacyFailure {
    /// There is no `data.json` in the folder (or, for the detected import, no v2 folder).
    NotFound,
    /// `data.json` is a folder, a link or another file that is not a regular file.
    FileRejected,
    /// `data.json` is larger than 16 MiB, or has more than [`MAX_ENTRIES`] entries.
    TooLarge,
    /// `data.json` is not valid JSON.
    Damaged,
    /// `data.json` is JSON, but not in the v2.0.0 format.
    UnsupportedVersion,
}

impl LegacyFailure {
    /// The last part of the error code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::FileRejected => "file_rejected",
            Self::TooLarge => "too_large",
            Self::Damaged => "damaged",
            Self::UnsupportedVersion => "unsupported_version",
        }
    }

    /// The text for the user. Fixed: never data from the file or a path.
    #[must_use]
    pub fn message(self) -> String {
        match self {
            Self::NotFound => {
                "No Gameplay Time Tracker 2 data was found: the folder has no data.json".to_owned()
            }
            Self::FileRejected => "data.json is not a regular file, so it was not read".to_owned(),
            Self::TooLarge => format!(
                "data.json is too large: at most {} MiB and {MAX_ENTRIES} games can be imported",
                MAX_FILE_BYTES / (1024 * 1024)
            ),
            Self::Damaged => {
                "data.json is damaged: it is not valid JSON. Nothing was imported".to_owned()
            }
            Self::UnsupportedVersion => UNSUPPORTED_MESSAGE.to_owned(),
        }
    }

    /// The error's details: the release page for [`UnsupportedVersion`](Self::UnsupportedVersion).
    #[must_use]
    pub fn details(self) -> Option<serde_json::Value> {
        match self {
            Self::UnsupportedVersion => Some(serde_json::json!({ "release_url": V2_RELEASE_URL })),
            _ => None,
        }
    }
}

impl From<LegacyFailure> for CoreError {
    fn from(failure: LegacyFailure) -> Self {
        Self::Legacy { failure }
    }
}

/// Where the files come from. It decides whether `Start with System` is imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacySource {
    /// `<Documents>\Gameplay Time Tracker\` on Windows, from the Known Folders API.
    DefaultLocation,
    /// A folder the user picked in the native folder picker.
    PickedFolder,
}

/// Why an entry of `data.json` was not imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum LegacySkipReason {
    /// The name is empty, or holds control, bidi or line-separator characters.
    InvalidName,
    /// `TotalPlay` is over 100 000 hours.
    TooMuchPlaytime,
    /// A game with the same `legacy_key` exists (also a deleted one): it was imported before.
    AlreadyImported,
    /// A game already starts the same program (`exePath` matches a launch config).
    SameProgram,
    /// An earlier entry of the file is the same game, or starts the same program.
    DuplicateInFile,
}

/// Why an imported game has no session, and all of `TotalPlay` went into `imported_seconds`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum NoSessionReason {
    /// `lastPlay` is `[0, 0, 0]` or missing.
    NoLastPlay,
    /// `lastPlayDate` is missing or the .NET default `0001-01-01`.
    NoDate,
    /// `lastPlayDate` is not a date as v2 writes one.
    BadDate,
    /// `lastPlay` is longer than `TotalPlay`: the data is inconsistent.
    LongerThanTotal,
    /// The session would be longer than 7 days.
    TooLong,
    /// The session would start before 2000-01-01.
    TooEarly,
    /// The session would end after the import's `now` (a tracked session could then overlap it).
    /// Its time goes into `imported_seconds`.
    InFuture,
    /// A session with its id exists already.
    Exists,
}

/// Why an imported game has no launch config (on Windows; Linux never makes one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum PathIssue {
    /// `exePath` is empty.
    Empty,
    /// `exePath` fails the typed-path checks: not absolute on a drive, a UNC or device path, a `:`
    /// after the drive, not an `.exe`, or a control or format character.
    Invalid,
    /// `arguments` fail the checks of `launch_configs_create` (a line break, for example). The
    /// launch config is dropped rather than imported without them.
    InvalidArguments,
    /// The program was not in the import review: the library changed while the review was open.
    NotReviewed,
}

/// What happened to `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SettingsStatus {
    /// Read and imported (some values may be listed as skipped).
    Imported,
    /// The folder has no `settings.json`.
    Missing,
    /// Not the v2.0.0 format (no `"Theme List"` array, or no object).
    Unsupported,
    /// Not valid JSON.
    Damaged,
    /// Larger than 16 MiB.
    TooLarge,
    /// Not a regular file, or it could not be read.
    Unreadable,
}

/// Why one v2 setting was not imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SettingSkipReason {
    /// The value does not have v2's type, or is out of range.
    InvalidValue,
    /// `Start with System` is a choice about one PC: it is imported from the default location on
    /// Windows only.
    PickedFolder,
}

/// A v2 setting that was not imported. `key` is v2's name for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SkippedSetting {
    pub key: String,
    pub reason: SettingSkipReason,
}

/// Why a v2 theme was not imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ThemeSkipReason {
    /// No `"Theme Name"`, or one that is not a valid theme name.
    InvalidName,
    /// No `"Colors"` object.
    NoColors,
    /// A theme with that name exists (an earlier import, or the user's own).
    NameTaken,
    /// The theme limit is reached.
    TooMany,
}

/// A v2 theme that was not imported. The name is shown only when it is a valid theme name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SkippedTheme {
    pub index: u32,
    pub name: Option<String>,
    pub reason: ThemeSkipReason,
}

/// What happened to the SGDB API key of `settings.json`. The key itself is never shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SgdbKeyOutcome {
    /// The file has no key (or the settings were skipped).
    None,
    /// Stored in the credential store.
    Imported,
    /// Not imported: a key is stored already, and it is kept.
    KeyExists,
    /// Not imported: it fails the format check of `secrets_sgdb_key_set`.
    Refused,
    /// Not imported: the credential store failed.
    Failed,
}

/// What happened to v2's Startup shortcut after the import (Windows only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutOutcome {
    /// There is none (or not on Windows).
    None,
    /// The user chose Delete, and it was deleted.
    Deleted,
    /// The user chose Keep.
    Kept,
    /// The user chose Delete, and the delete failed.
    Failed,
}

/// An entry that was not imported. The name is shown only when it is a valid game name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct LegacySkippedEntry {
    /// The entry's place in `data.json`, from 0.
    pub index: u32,
    pub name: Option<String>,
    pub reason: LegacySkipReason,
}

/// A game the import created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ImportedGame {
    pub id: GameId,
    pub name: String,
    /// `TotalPlay`: the game's total after the import.
    pub total_seconds: i64,
    /// Whether its last session was imported as a session.
    pub session: bool,
    pub no_session: Option<NoSessionReason>,
    /// Whether it got a launch config.
    pub launch_config: bool,
    /// Why it got none, on Windows.
    pub path_issue: Option<PathIssue>,
    /// Whether it got an `exe_name` matcher, so the tracker can count its playtime.
    pub matcher: bool,
}

/// A save backup config of v2 that was not imported. The game (new or already there) is
/// imported without it. The name is shown only when it is a valid game name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct LegacyDroppedConfig {
    /// The entry's place in `data.json`, from 0.
    pub index: u32,
    pub name: Option<String>,
    pub reason: ConfigDropReason,
}

/// What the import did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct LegacySummary {
    pub games: Vec<ImportedGame>,
    pub skipped: Vec<LegacySkippedEntry>,
    /// `false` on Linux: v2's paths are Windows paths, so no launch config was made.
    pub launch_configs_supported: bool,
    /// Save backup configs added: to new games, and to games of an earlier import that had none.
    /// `isRemoteSaveEnabled` became a local auto snapshot.
    pub backup_configs_added: u32,
    /// Games of an earlier import that have a backup config already: they keep their own.
    pub backup_configs_already_set: u32,
    /// Save backup configs that were dropped, each with its reason.
    pub backup_configs_dropped: Vec<LegacyDroppedConfig>,
    pub settings_status: SettingsStatus,
    /// The new keys of the settings that were written.
    pub settings_imported: Vec<String>,
    pub settings_skipped: Vec<SkippedSetting>,
    pub themes_imported: Vec<String>,
    pub themes_skipped: Vec<SkippedTheme>,
    /// v2 colors that were not valid and took the built-in value.
    pub theme_colors_repaired: u32,
    /// The theme `"Current Theme"` pinned, if it was imported.
    pub pinned_theme: Option<ThemeProfileId>,
    pub sgdb_key: SgdbKeyOutcome,
    /// `settings.json` holds an SFTP password. It was not imported, and stays in that file.
    pub remote_password_left_behind: bool,
}

/// The numbers the native confirmation shows before anything is written. No name or path from
/// the file is in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct LegacyCounts {
    /// Games that will be created.
    pub games: u32,
    /// Their playtime together, in seconds.
    pub total_seconds: i64,
    /// Last sessions that will be imported as sessions.
    pub sessions: u32,
    /// Entries skipped because the game exists already.
    pub duplicates: u32,
    /// Entries skipped for another reason.
    pub skipped: u32,
    /// Games that will have no launch config because their path or arguments fail the checks.
    pub dropped_paths: u32,
    pub launch_configs_supported: bool,
    /// Save backup configs that will be added (to new games, and to imported games that have
    /// none).
    pub backup_configs: u32,
    /// Imported games that have a backup config already, and keep it.
    pub backup_configs_already_set: u32,
    /// Save backup configs that will be dropped: their save path or a value fails the checks.
    pub backup_configs_dropped: u32,
    pub settings_status: SettingsStatus,
    /// Settings that will be written.
    pub settings: u32,
    /// Themes in the file that may be imported.
    pub themes: u32,
    /// What will happen to the SGDB key (`imported` when it will be stored).
    pub sgdb_key: SgdbKeyOutcome,
}

/// What `legacy_detect` found at the default location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct LegacyDetection {
    /// `data.json` is in the v2.0.0 format. When `false`, the counts are 0 and an import shows
    /// why. When `show_offer` is `false`, the files were not read: this, the counts and
    /// `has_settings` are then `false` and 0.
    pub supported: bool,
    /// The games and their playtime, as far as `data.json` tells: before the duplicate check.
    pub games: u32,
    pub total_seconds: i64,
    /// `settings.json` is there too.
    pub has_settings: bool,
    pub imported_at: Option<Timestamp>,
    pub offer_dismissed_at: Option<Timestamp>,
    /// The library shows the banner: the files are there, no import ran and the offer was not
    /// dismissed.
    pub show_offer: bool,
}

/// The result of an import command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "outcome", rename_all = "snake_case")]
// Returned once per import, straight to IPC: the size does not matter.
#[allow(clippy::large_enum_variant)]
pub enum LegacyImportOutcome {
    /// The user confirmed, and the import ran.
    Imported {
        summary: LegacySummary,
        startup_shortcut: ShortcutOutcome,
    },
    /// The user declined the native confirmation: nothing was written.
    Declined,
}

/// What the importer will do. Made by [`Legacy::plan_detected`] or [`Legacy::plan_picked`],
/// used by [`Legacy::apply`].
pub struct LegacyPlan {
    source: LegacySource,
    launch_configs_supported: bool,
    games: Vec<PlannedGame>,
    skipped: Vec<LegacySkippedEntry>,
    settings_status: SettingsStatus,
    settings: Option<PlannedSettings>,
    counts: LegacyCounts,
    /// The programs and save folders the import adds: the review, and the set the write checks.
    review: Review,
}

impl fmt::Debug for LegacyPlan {
    /// Counts only: the plan holds the SGDB key.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LegacyPlan")
            .field("source", &self.source)
            .field("counts", &self.counts)
            .finish_non_exhaustive()
    }
}

impl LegacyPlan {
    /// The numbers for the native confirmation.
    #[must_use]
    pub const fn counts(&self) -> &LegacyCounts {
        &self.counts
    }

    /// Where the files came from.
    #[must_use]
    pub const fn source(&self) -> LegacySource {
        self.source
    }

    /// The title and text of the native import review ([ADR 0031]).
    ///
    /// [ADR 0031]: ../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md
    #[must_use]
    pub fn confirm_text(&self) -> (String, String) {
        text::confirm_text(&self.counts, &self.review)
    }
}

/// The v2 folder at the default location: `<Documents>\Gameplay Time Tracker\` on Windows,
/// `None` elsewhere.
#[must_use]
pub fn default_folder() -> Option<PathBuf> {
    platform::documents_folder().map(|documents| platform::v2_folder_in(&documents))
}

/// v2's Startup shortcut, if it is there as a regular file (Windows only; `None` elsewhere). The
/// path comes from the Known Folders API, never from the page.
#[must_use]
pub fn old_startup_shortcut() -> Option<PathBuf> {
    platform::startup_folder().and_then(|folder| platform::startup_shortcut_in(&folder))
}

/// Deletes v2's Startup shortcut that [`old_startup_shortcut`] returned, after checking again that
/// it is a regular file of exactly that name. Never follows a link.
///
/// # Errors
///
/// `validation.invalid` if the path is not such a file any more, `internal.io` if the delete fails.
pub async fn delete_old_startup_shortcut(path: PathBuf) -> CoreResult<()> {
    blocking(move || platform::delete_shortcut(&path)).await?;
    tracing::info!("deleted the Startup shortcut of Gameplay Time Tracker 2");
    Ok(())
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> CoreResult<T> + Send + 'static,
) -> CoreResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| CoreError::Internal {
            detail: e.to_string(),
        })?
}

/// The two files, as read.
struct ReadFiles {
    data: Vec<u8>,
    settings: Result<Vec<u8>, ReadError>,
}

/// Reads both files from `folder`. `data.json` must be there.
fn read_files(folder: &Path) -> CoreResult<ReadFiles> {
    let data =
        files::read_capped_in(folder, "data.json", MAX_FILE_BYTES).map_err(
            |error| match error {
                ReadError::Missing => LegacyFailure::NotFound.into(),
                ReadError::NotRegular => LegacyFailure::FileRejected.into(),
                ReadError::TooLarge => LegacyFailure::TooLarge.into(),
                ReadError::Io(error) => CoreError::Io(error),
            },
        )?;
    let settings = files::read_capped_in(folder, "settings.json", MAX_FILE_BYTES);
    Ok(ReadFiles { data, settings })
}

/// The importer service (`legacy_*`). Cheap to clone.
#[derive(Clone)]
pub struct Legacy {
    pool: SqlitePool,
    local_user_id: LocalUserId,
    events: EventBus,
    sessions: Sessions,
    themes: Themes,
    secrets: Secrets,
    db_backups: DbBackups,
    assets: Assets,
    /// GTT's data folder, for the save path check.
    data_folder: PathBuf,
}

impl fmt::Debug for Legacy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Legacy").finish_non_exhaustive()
    }
}

impl Legacy {
    /// One handle per service it uses, as [`crate::Core`] builds them.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        pool: SqlitePool,
        local_user_id: LocalUserId,
        events: EventBus,
        sessions: Sessions,
        themes: Themes,
        secrets: Secrets,
        db_backups: DbBackups,
        assets: Assets,
        data_folder: PathBuf,
    ) -> Self {
        Self {
            pool,
            local_user_id,
            events,
            sessions,
            themes,
            secrets,
            db_backups,
            assets,
            data_folder,
        }
    }

    /// What is at the default location (`legacy_detect`): `None` on Linux, or when the folder has
    /// no `data.json`. Writes nothing.
    ///
    /// The internal keys are read first. After an import or a dismissal the offer never shows, so
    /// the files are not read at all (the library calls this on every load): the detection then
    /// has `show_offer: false`, `supported: false`, no counts and `has_settings: false`.
    ///
    /// # Errors
    ///
    /// `internal.database` if the internal state cannot be read.
    pub async fn detect(&self) -> CoreResult<Option<LegacyDetection>> {
        match default_folder() {
            Some(folder) => self.detect_in(folder).await,
            None => Ok(None),
        }
    }

    /// [`detect`](Self::detect) in any folder, for tests.
    pub(crate) async fn detect_in(&self, folder: PathBuf) -> CoreResult<Option<LegacyDetection>> {
        let (imported_at, offer_dismissed_at) = {
            let mut conn = self.pool.acquire().await?;
            (
                store::read_time(&mut conn, IMPORTED_AT_KEY).await?,
                store::read_time(&mut conn, OFFER_DISMISSED_AT_KEY).await?,
            )
        };
        if imported_at.is_some() || offer_dismissed_at.is_some() {
            return Ok(Some(LegacyDetection {
                supported: false,
                games: 0,
                total_seconds: 0,
                has_settings: false,
                imported_at,
                offer_dismissed_at,
                show_offer: false,
            }));
        }
        let read = blocking(move || {
            let data = files::read_capped_in(&folder, "data.json", MAX_FILE_BYTES);
            let has_settings = matches!(
                std::fs::symlink_metadata(folder.join("settings.json")),
                Ok(metadata) if files::is_plain_file(&metadata)
            );
            Ok((data, has_settings))
        })
        .await?;
        let (data, has_settings) = read;
        let data = match data {
            Ok(bytes) => Some(bytes),
            Err(ReadError::Missing) => return Ok(None),
            Err(ReadError::Io(error)) => {
                tracing::debug!(%error, "cannot read the v2 data.json");
                None
            }
            Err(_) => None,
        };
        let zone = TimeZone::system();
        let rules = Rules {
            platform: Platform::NATIVE,
            zone: &zone,
            now: self.sessions.wall_now(),
        };
        let parsed = data.as_deref().map(data::parse);
        let supported = matches!(parsed, Some(Ok(_)));
        let found = parsed.and_then(Result::ok);
        let (games, total_seconds) = found.map_or((0, 0), |entries| {
            entries
                .iter()
                .enumerate()
                .filter_map(
                    |(i, entry)| match data::plan_entry(index(i), entry, rules) {
                        EntryPlan::Game(game) => Some(game.total_seconds),
                        EntryPlan::Skipped { .. } => None,
                    },
                )
                .fold((0_u32, 0_i64), |(n, sum), s| (n + 1, sum.saturating_add(s)))
        });
        Ok(Some(LegacyDetection {
            supported,
            games,
            total_seconds,
            has_settings,
            imported_at,
            offer_dismissed_at,
            show_offer: true,
        }))
    }

    /// **Not now** on the library banner (`legacy_offer_dismiss`): records
    /// `legacy.offer_dismissed_at`, so the banner does not come back.
    ///
    /// # Errors
    ///
    /// `internal.database`.
    pub async fn dismiss_offer(&self) -> CoreResult<()> {
        let mut conn = self.pool.acquire().await?;
        store::write_time(&mut conn, OFFER_DISMISSED_AT_KEY, db::now()).await?;
        tracing::info!("the v2 import offer was dismissed");
        Ok(())
    }

    /// Plans the import from the default location (`legacy_import_detected`).
    ///
    /// # Errors
    ///
    /// `legacy.not_found` on Linux or when there is no `data.json`; otherwise as
    /// [`plan_picked`](Self::plan_picked).
    pub async fn plan_detected(&self) -> CoreResult<LegacyPlan> {
        let folder = default_folder().ok_or(CoreError::Legacy {
            failure: LegacyFailure::NotFound,
        })?;
        let known = review::known_folders_from_os().await?;
        self.plan_with(
            folder,
            LegacySource::DefaultLocation,
            &TimeZone::system(),
            self.sessions.wall_now(),
            known,
        )
        .await
    }

    /// Plans the import from a folder the user picked in the native folder picker
    /// (`legacy_import_via_picker`). The folder's path is checked as text first: on Windows a
    /// network (UNC) or device path is refused. Then a folder that is itself a link (a symbolic
    /// link, or on Windows a junction or another reparse point) is refused: it could point at a
    /// network share.
    ///
    /// # Errors
    ///
    /// - `validation.invalid` (field `folder`) for a path that fails the text checks, or a folder
    ///   that is a link
    /// - `legacy.not_found`, `legacy.file_rejected`, `legacy.too_large`, `legacy.damaged` or
    ///   `legacy.unsupported_version` for `data.json`
    /// - `internal.io`, `internal.database`
    pub async fn plan_picked(&self, folder: &Path) -> CoreResult<LegacyPlan> {
        let text = folder
            .to_str()
            .ok_or_else(|| CoreError::invalid_field("folder", "The path is not valid Unicode"))?;
        validate::absolute_path("folder", text)?;
        let picked = folder.to_owned();
        let linked = blocking(move || {
            Ok(std::fs::symlink_metadata(&picked).is_ok_and(|metadata| files::is_link(&metadata)))
        })
        .await?;
        if linked {
            return Err(CoreError::invalid_field(
                "folder",
                "The folder is a link: pick the folder it points to",
            ));
        }
        let known = review::known_folders_from_os().await?;
        self.plan_with(
            folder.to_owned(),
            LegacySource::PickedFolder,
            &TimeZone::system(),
            self.sessions.wall_now(),
            known,
        )
        .await
    }

    /// The plan with every outside input given: the zone of a date without an offset, now, and
    /// the known folders of the save path check, whose platform also decides about launch
    /// configs and save paths.
    pub(crate) async fn plan_with(
        &self,
        folder: PathBuf,
        source: LegacySource,
        zone: &TimeZone,
        now: Timestamp,
        known: KnownFolders,
    ) -> CoreResult<LegacyPlan> {
        tracing::debug!(folder = %folder.display(), "planning a v2 import");
        let platform = known.platform;
        let context = {
            let mut conn = self.pool.acquire().await?;
            review::save_path_context(&mut conn, &self.data_folder, known).await?
        };
        let files = blocking(move || read_files(&folder)).await?;
        let entries = data::parse(&files.data)?;
        let rules = Rules {
            platform,
            zone,
            now,
        };
        let mut games = Vec::new();
        let mut skipped = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            match data::plan_entry(index(i), entry, rules) {
                EntryPlan::Game(mut game) => {
                    game.backup = data::plan_backup(entry, &context);
                    games.push(*game);
                }
                EntryPlan::Skipped {
                    index,
                    name,
                    reason,
                } => skipped.push(LegacySkippedEntry {
                    index,
                    name,
                    reason,
                }),
            }
        }
        let (settings_status, settings) = match &files.settings {
            Ok(bytes) => settings_file::plan(bytes, source),
            Err(ReadError::Missing) => (SettingsStatus::Missing, None),
            Err(ReadError::TooLarge) => (SettingsStatus::TooLarge, None),
            Err(ReadError::NotRegular) => (SettingsStatus::Unreadable, None),
            Err(ReadError::Io(error)) => {
                tracing::debug!(%error, "cannot read the v2 settings.json");
                (SettingsStatus::Unreadable, None)
            }
        };
        let mut plan = LegacyPlan {
            source,
            launch_configs_supported: platform == Platform::Windows,
            games,
            skipped,
            settings_status,
            settings,
            counts: LegacyCounts {
                games: 0,
                total_seconds: 0,
                sessions: 0,
                duplicates: 0,
                skipped: 0,
                dropped_paths: 0,
                launch_configs_supported: platform == Platform::Windows,
                backup_configs: 0,
                backup_configs_already_set: 0,
                backup_configs_dropped: 0,
                settings_status,
                settings: 0,
                themes: 0,
                sgdb_key: SgdbKeyOutcome::None,
            },
            review: Review::default(),
        };
        let (counts, review) = self.preview(&plan).await?;
        plan.counts = counts;
        plan.review = review;
        Ok(plan)
    }

    /// The counts and the review of `plan` against the database as it is now. Reads only.
    async fn preview(&self, plan: &LegacyPlan) -> CoreResult<(LegacyCounts, Review)> {
        let mut conn = self.pool.acquire().await?;
        let mut duplicates = Duplicates::default();
        let mut counts = plan.counts;
        let mut review = Review::default();
        counts.skipped = count(plan.skipped.len());
        for game in &plan.games {
            let reason = duplicates.reason(&mut conn, game).await?;
            let backup = match reason {
                Some(LegacySkipReason::AlreadyImported) => {
                    match store::game_by_legacy_key(&mut conn, game.legacy_key).await? {
                        Some(existing) => {
                            store::backup_action(&mut conn, game, Some(existing)).await?
                        }
                        None => BackupAction::None,
                    }
                }
                Some(_) => BackupAction::None,
                None => {
                    if let Some(entry) = program_entry(game) {
                        review.push(entry);
                    }
                    store::backup_action(&mut conn, game, None).await?
                }
            };
            match backup {
                BackupAction::None => {}
                BackupAction::AlreadySet => counts.backup_configs_already_set += 1,
                BackupAction::Dropped(_) => counts.backup_configs_dropped += 1,
                BackupAction::Add(backup) => {
                    counts.backup_configs += 1;
                    review.push(save_folder_entry(game, backup));
                }
            }
            if reason.is_some() {
                counts.duplicates += 1;
                continue;
            }
            counts.games += 1;
            counts.total_seconds = counts.total_seconds.saturating_add(game.total_seconds);
            counts.sessions += u32::from(game.session.is_some());
            counts.dropped_paths += u32::from(game.path_issue.is_some());
        }
        drop(conn);
        if let Some(settings) = &plan.settings {
            counts.settings = count(settings.values.len());
            counts.themes = count(settings.themes.len());
            counts.sgdb_key = match &settings.sgdb_key {
                None => SgdbKeyOutcome::None,
                Some(Err(())) => SgdbKeyOutcome::Refused,
                Some(Ok(_)) => match self.secrets.sgdb_api_key().await {
                    Ok(Some(_)) => SgdbKeyOutcome::KeyExists,
                    Ok(None) => SgdbKeyOutcome::Imported,
                    Err(_) => SgdbKeyOutcome::Failed,
                },
            };
        }
        Ok((counts, review))
    }

    /// Runs the import (after the user confirmed): see the module documentation. Starts the asset
    /// pipeline for the new games in the background.
    ///
    /// # Errors
    ///
    /// - `transfer.backup_failed` if the pre-import backup fails: nothing is written
    /// - `internal.database` if the transaction fails: nothing is written
    pub async fn apply(&self, plan: LegacyPlan) -> CoreResult<LegacySummary> {
        let summary = self.apply_at(plan, db::now()).await?;
        let ids: Vec<GameId> = summary.games.iter().map(|game| game.id).collect();
        if !ids.is_empty() {
            let legacy = self.clone();
            tokio::spawn(async move { legacy.populate_images(&ids).await });
        }
        Ok(summary)
    }

    /// [`apply`](Self::apply) at `now`, without the asset pipeline.
    pub(crate) async fn apply_at(
        &self,
        plan: LegacyPlan,
        now: Timestamp,
    ) -> CoreResult<LegacySummary> {
        self.db_backups.pre_import().await?;
        let LegacyPlan {
            launch_configs_supported,
            games,
            skipped,
            settings_status,
            settings,
            review,
            ..
        } = plan;
        let (settings, sgdb_key) = match settings {
            Some(mut settings) => {
                let key = settings.sgdb_key.take();
                (Some(settings), key)
            }
            None => (None, None),
        };
        let user = self.local_user_id;
        let written = crate::games::write_tx(&self.pool, async |conn| {
            store::write(conn, user, &games, settings.as_ref(), &review, now).await
        })
        .await?;

        let sgdb_key = self.store_sgdb_key(sgdb_key).await;
        let mut summary_skipped = skipped;
        summary_skipped.extend(written.skipped);
        summary_skipped.sort_by_key(|entry| entry.index);
        let summary = LegacySummary {
            backup_configs_added: count(written.backup_configs.len()),
            backup_configs_already_set: written.backup_configs_already_set,
            backup_configs_dropped: written.backup_configs_dropped,
            games: written.games,
            skipped: summary_skipped,
            launch_configs_supported,
            settings_status,
            settings_imported: written.settings_imported,
            settings_skipped: settings
                .as_ref()
                .map(|s| s.skipped.clone())
                .unwrap_or_default(),
            themes_imported: written.themes_imported,
            themes_skipped: written.themes_skipped,
            theme_colors_repaired: written.theme_colors_repaired,
            pinned_theme: written.pinned_theme,
            sgdb_key,
            remote_password_left_behind: settings.as_ref().is_some_and(|s| s.remote_password_left),
        };
        tracing::info!(
            games = summary.games.len(),
            skipped = summary.skipped.len(),
            themes = summary.themes_imported.len(),
            settings = summary.settings_imported.len(),
            "imported Gameplay Time Tracker 2 data"
        );
        self.events.outbox_written();
        if !summary.games.is_empty() {
            self.events.emit(GamesChanged {
                game_ids: summary.games.iter().map(|game| game.id).collect(),
            });
        }
        if !summary.settings_imported.is_empty() {
            self.events.emit(SettingsChanged {
                keys: summary.settings_imported.clone(),
            });
        }
        for game_id in &written.backup_configs {
            self.events
                .emit(crate::events::BackupsChanged { game_id: *game_id });
        }
        if written.pin_changed {
            self.themes.emit_changed().await;
        }
        Ok(summary)
    }

    /// Stores the SGDB key of `settings.json` if it passed the format check and no key is stored
    /// yet. Never logs the key.
    async fn store_sgdb_key(
        &self,
        key: Option<Result<crate::secrets::SecretKey, ()>>,
    ) -> SgdbKeyOutcome {
        let key = match key {
            None => return SgdbKeyOutcome::None,
            Some(Err(())) => return SgdbKeyOutcome::Refused,
            Some(Ok(key)) => key,
        };
        match self.secrets.sgdb_api_key().await {
            Ok(Some(_)) => return SgdbKeyOutcome::KeyExists,
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(code = %error.code(), "cannot read the stored SGDB key; the v2 key was not imported");
                return SgdbKeyOutcome::Failed;
            }
        }
        match self
            .secrets
            .set(crate::secrets::SecretName::SgdbApiKey, key)
            .await
        {
            Ok(_) => SgdbKeyOutcome::Imported,
            Err(error) => {
                tracing::warn!(code = %error.code(), "cannot store the v2 SGDB key");
                SgdbKeyOutcome::Failed
            }
        }
    }

    /// The asset pipeline for new games, one after the other: SGDB when a key is stored, and the
    /// default images otherwise. An unconfirmed launch config's program is never read for an icon,
    /// and no v2 image path is used. Failures are logged only.
    pub(crate) async fn populate_images(&self, ids: &[GameId]) {
        for id in ids {
            match self.assets.populate_new_game(*id, None).await {
                Ok(outcome) => tracing::debug!(game_id = %id, ?outcome, "imported game populated"),
                Err(error) => {
                    tracing::debug!(code = %error.code(), "no images for an imported game")
                }
            }
        }
    }
}

/// What the import does with an entry's backup config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackupAction<'a> {
    /// The entry has no save path, or it is skipped for a reason other than its `legacy_key`.
    None,
    /// The game exists and has a config: it keeps its own.
    AlreadySet,
    /// The config is dropped.
    Dropped(ConfigDropReason),
    /// The config is added.
    Add(&'a data::PlannedBackup),
}

/// The review entry of a new game's launch config, if it has one. The owner is the entry's
/// `legacy_key`, the same in both passes.
fn program_entry(game: &PlannedGame) -> Option<ReviewEntry> {
    game.launch_config
        .as_ref()
        .map(|config| ReviewEntry::Program {
            owner: game.legacy_key,
            target: config.target.clone(),
            arguments: config.launch_arguments.clone(),
        })
}

/// The review entry of an entry's save folder.
fn save_folder_entry(game: &PlannedGame, backup: &data::PlannedBackup) -> ReviewEntry {
    ReviewEntry::SaveFolder {
        owner: game.legacy_key,
        path: backup.save_path.clone(),
    }
}

fn index(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The duplicate checks of legacy-import.md § Stable IDs, over one import: the database, and the
/// entries before this one.
#[derive(Debug, Default)]
struct Duplicates {
    keys: HashSet<Uuid>,
    targets: HashSet<String>,
}

impl Duplicates {
    /// Why `game` must be skipped as a duplicate, or `None`.
    async fn reason(
        &mut self,
        conn: &mut sqlx::SqliteConnection,
        game: &PlannedGame,
    ) -> CoreResult<Option<LegacySkipReason>> {
        if !self.keys.insert(game.legacy_key) {
            return Ok(Some(LegacySkipReason::DuplicateInFile));
        }
        if store::legacy_key_exists(conn, game.legacy_key).await? {
            return Ok(Some(LegacySkipReason::AlreadyImported));
        }
        if let Some(target) = &game.target_key {
            if !self.targets.insert(target.clone()) {
                return Ok(Some(LegacySkipReason::DuplicateInFile));
            }
            if store::target_exists(conn, target).await? {
                return Ok(Some(LegacySkipReason::SameProgram));
            }
        }
        Ok(None)
    }
}
