//! Reading and checking an export file, before the database is looked at ([ADR 0024] § Limits and
//! validation).
//!
//! 1. The reader takes at most [`MAX_FILE_BYTES`] + 1 bytes from a regular file, so a huge file
//!    or an endless stream costs no more than that, and is refused before anything is parsed.
//! 2. A first pass reads only `format` and `version`. A newer version is refused with
//!    `transfer.unsupported_version`. Version 1 is read as version 2 with an empty
//!    `backup_configs` ([ADR 0031]).
//! 3. The version's reader checks the top level and the counts, then each entry: unknown fields
//!    are refused, and every value gets the check of the IPC command that would create it. Each
//!    entry stays a slice of the file until it is parsed, and an array stops at its cap + 1, so
//!    the counts bound memory as well ([`format::Entries`], [`format::Settings`]).
//!
//! Every failure is `transfer.invalid_file`, and its details name the array, the index and the
//! field, never the value. Session bounds, references and caps need the database: the plan
//! checks them.
//!
//! A backup config gets the checks of `backups_config_update`; a value out of range refuses the
//! file. Its save path gets the typed-path checks and the save path check, on the text only: a
//! path that fails drops the config, which is listed, and the file is still imported.
//!
//! [ADR 0024]: ../../../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
//! [ADR 0031]: ../../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::value::RawValue;
use uuid::Uuid;

use super::format::{
    self, BackupConfigV2, FORMAT, GameV1, Header, LaunchConfigV1, MAX_BACKUP_CONFIGS, ProcessV1,
    RawFile, Record, SessionV1, TOP_FIELDS, ThemeV1, VERSION,
};
use super::review::{ConfigDropReason, check_imported_save_path};
use crate::backups::save_path::SavePathContext;
use crate::backups::{BackupConfig, BackupConfigPatch};
use crate::error::{CoreError, CoreResult};
use crate::games::validate::{self, Platform};
use crate::ids::{GameId, LaunchConfigId, MatcherId, SessionId, ThemeProfileId};
use crate::model::{LaunchKind, MatcherKind, SessionSource, Timestamp, Visibility};
use crate::settings::{self, STARTUP_LAUNCH_ON_LOGIN, SettingDef};
use crate::themes::{self, ThemeIssue};

/// The largest file the import reads: 32 MiB.
pub const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// The most games in one file.
pub const MAX_GAMES: usize = 5_000;
/// The most themes in one file.
pub const MAX_THEMES: usize = 200;
/// The most sessions in one file.
pub const MAX_SESSIONS: usize = 1_000_000;
/// The most launch configs in one file: every game at its own cap.
pub(crate) const MAX_LAUNCH_CONFIGS: usize = MAX_GAMES * 16;
/// The most matchers in one file: every game at its own cap.
pub(crate) const MAX_PROCESSES: usize = MAX_GAMES * 32;
/// The most setting keys in one file. The registry has a dozen; a newer GTT has a few more.
pub(crate) const MAX_SETTING_KEYS: usize = 1_000;
/// The longest JSON text of a registry setting's value. Every registry value is a boolean, a
/// whole number or a short choice; a longer value, an array or an object is refused before a
/// value is built from it.
const MAX_SETTING_VALUE_BYTES: usize = 256;
/// The largest `imported_seconds`: 100 000 hours, the cloud's limit (sync.md § Sessions).
pub const MAX_IMPORTED_SECONDS: i64 = 360_000_000;
/// The latest timestamp a file may hold outside the sessions: 9999-12-31T23:59:59.999Z.
const MAX_TIMESTAMP: Timestamp = 253_402_300_799_999;
/// How many characters of an unknown key an error or the summary repeats.
const MAX_KEY_CHARS: usize = 64;

/// Where in the file a value failed: the array (or top-level field), the index and the field.
#[derive(Debug, Clone, Copy)]
pub(super) struct At<'a> {
    array: &'static str,
    index: Option<usize>,
    field: Option<&'a str>,
}

impl<'a> At<'a> {
    pub(super) const fn top(field: &'static str) -> Self {
        Self {
            array: field,
            index: None,
            field: None,
        }
    }

    pub(super) const fn entry(array: &'static str, index: usize) -> Self {
        Self {
            array,
            index: Some(index),
            field: None,
        }
    }

    pub(super) const fn field(self, field: &'a str) -> Self {
        Self {
            field: Some(field),
            ..self
        }
    }
}

/// `transfer.invalid_file` for the whole file.
fn invalid_file(message: &str) -> CoreError {
    CoreError::TransferInvalid {
        message: message.to_owned(),
        details: None,
    }
}

/// `transfer.invalid_file` at a place in the file. `reason` is a fixed text, never a value.
pub(super) fn invalid_at(at: At<'_>, reason: &str) -> CoreError {
    let field = at.field.map(safe_key);
    let mut place = at.array.to_owned();
    if let Some(index) = at.index {
        place.push_str(&format!("[{index}]"));
    }
    if let Some(field) = &field {
        place.push('.');
        place.push_str(field);
    }
    CoreError::TransferInvalid {
        message: format!("The file cannot be imported: {place} {reason}"),
        details: Some(serde_json::json!({
            "array": at.array,
            "index": at.index,
            "field": field,
        })),
    }
}

/// A key from the file, safe to show: characters other than ASCII letters, digits, `_`, `.` and
/// `-` become `?`, cut to [`MAX_KEY_CHARS`].
pub(crate) fn safe_key(key: &str) -> String {
    key.chars()
        .take(MAX_KEY_CHARS)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// Reads at most `max` + 1 bytes from `reader`, and refuses more than `max` with
/// `transfer.too_large`. The length of the stream need not be known.
///
/// # Errors
///
/// `transfer.too_large`, or `internal.io` if reading fails.
pub fn read_limited(reader: impl Read, max: u64) -> CoreResult<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(CoreError::TransferTooLarge {
            max_mib: max / (1024 * 1024),
        });
    }
    Ok(bytes)
}

/// Reads an export file the user picked. Blocking.
///
/// The path gets the typed-path text checks first ([ADR 0014]): absolute, and on Windows no UNC
/// or device path, so GTT never connects to a host to look at it. Then anything that is not a
/// plain regular file is refused before it is opened: a link or (on Windows) a reparse point,
/// which could point at a network share, and a FIFO or a device, which would block or never end.
/// The file is opened without following a link and without blocking (the helpers of the v2
/// importer), checked again on the handle, and at most [`MAX_FILE_BYTES`] + 1 bytes are read.
///
/// # Errors
///
/// `transfer.invalid_file` (field `file`) for a path that fails the text checks or for something
/// that is not a plain regular file, `transfer.too_large`, or `internal.io`.
///
/// [ADR 0014]: ../../../../docs/decisions/0014-file-paths-from-native-pickers.md
pub(crate) fn read_file(path: &Path) -> CoreResult<Vec<u8>> {
    use crate::legacy::files::{
        is_link_error, is_plain_file, is_plain_file_handle, open_no_follow,
    };

    let not_a_file = || CoreError::TransferInvalid {
        message: "The chosen item is not a regular file".to_owned(),
        details: Some(serde_json::json!({ "array": null, "index": null, "field": "file" })),
    };
    checked_path(path, Platform::NATIVE)?;
    if !is_plain_file(&std::fs::symlink_metadata(path)?) {
        return Err(not_a_file());
    }
    let file = match open_no_follow(path) {
        Ok(file) => file,
        Err(error) if is_link_error(&error) => return Err(not_a_file()),
        Err(error) => return Err(error.into()),
    };
    if !is_plain_file_handle(&file)? {
        return Err(not_a_file());
    }
    let metadata = file.metadata()?;
    if metadata.len() > MAX_FILE_BYTES {
        return Err(CoreError::TransferTooLarge {
            max_mib: MAX_FILE_BYTES / (1024 * 1024),
        });
    }
    read_limited(file, MAX_FILE_BYTES)
}

/// The typed-path text checks on a picked path, as `platform` has them: `transfer.invalid_file`
/// (field `file`) without the path. A path that is not Unicode is checked as its lossy text,
/// which keeps its start (a UNC or device prefix).
pub(super) fn checked_path(path: &Path, platform: Platform) -> CoreResult<()> {
    let text = path.to_string_lossy();
    validate::absolute_path_on("file", &text, validate::MAX_TEXT_CHARS, platform).map_err(|_| {
        CoreError::TransferInvalid {
            message: "The chosen file is not on a local drive, or its path is not allowed"
                .to_owned(),
            details: Some(serde_json::json!({ "array": null, "index": null, "field": "file" })),
        }
    })
}

/// A game of the file, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckedGame {
    pub(crate) index: usize,
    pub(crate) id: GameId,
    pub(crate) name: String,
    pub(crate) sgdb_id: Option<i64>,
    pub(crate) imported_seconds: i64,
    pub(crate) legacy_key: Option<Uuid>,
    pub(crate) is_deleted: bool,
    pub(crate) created_at: Timestamp,
    pub(crate) updated_at: Option<Timestamp>,
}

/// A launch config of the file, checked: the values as `launch_configs_create` would store them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckedConfig {
    pub(crate) index: usize,
    pub(crate) id: LaunchConfigId,
    pub(crate) game_id: GameId,
    pub(crate) name: String,
    pub(crate) kind: LaunchKind,
    pub(crate) target: String,
    pub(crate) launch_arguments: Option<String>,
    pub(crate) working_directory: Option<String>,
    pub(crate) is_default: bool,
    pub(crate) created_at: Timestamp,
    pub(crate) updated_at: Option<Timestamp>,
}

/// A process matcher of the file, checked: the value trimmed, as `processes_create` stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckedMatcher {
    pub(crate) index: usize,
    pub(crate) id: MatcherId,
    pub(crate) game_id: GameId,
    pub(crate) kind: MatcherKind,
    pub(crate) value: String,
}

/// A session of the file. Its bounds are checked by the plan, which knows `now`: a session out of
/// bounds is skipped, not refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckedSession {
    pub(crate) index: usize,
    pub(crate) id: SessionId,
    pub(crate) game_id: GameId,
    pub(crate) started_at: Timestamp,
    pub(crate) ended_at: Timestamp,
    pub(crate) source: SessionSource,
    pub(crate) visibility: Visibility,
    pub(crate) created_at: Timestamp,
    pub(crate) updated_at: Option<Timestamp>,
}

/// A theme of the file, checked: the document validated and normalised, as `themes_create`
/// stores it, with what the validator repaired.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CheckedTheme {
    pub(crate) index: usize,
    pub(crate) id: ThemeProfileId,
    pub(crate) name: String,
    pub(crate) document: Value,
    pub(crate) issues: Vec<ThemeIssue>,
    pub(crate) created_at: Timestamp,
    pub(crate) updated_at: Option<Timestamp>,
}

/// A backup config of the file, checked: the values as `backups_config_update` would store
/// them, with a save path that passed the save path check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckedBackupConfig {
    pub(crate) index: usize,
    pub(crate) config: BackupConfig,
}

/// A backup config of the file that was dropped: its save path failed. The game imports without
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DroppedBackupConfig {
    pub(crate) index: usize,
    pub(crate) game_id: GameId,
    pub(crate) reason: ConfigDropReason,
}

/// A file that passed every check that needs no database.
#[derive(Debug, Clone, Default)]
pub(crate) struct Checked {
    pub(crate) games: Vec<CheckedGame>,
    pub(crate) configs: Vec<CheckedConfig>,
    pub(crate) matchers: Vec<CheckedMatcher>,
    pub(crate) sessions: Vec<CheckedSession>,
    pub(crate) backup_configs: Vec<CheckedBackupConfig>,
    pub(crate) dropped_backup_configs: Vec<DroppedBackupConfig>,
    pub(crate) themes: Vec<CheckedTheme>,
    /// Registry settings to set, in file order.
    pub(crate) settings: Vec<(&'static SettingDef, Value)>,
    /// Keys that are skipped: unknown to this version, internal, or `startup.launch_on_login`.
    /// Made safe with [`safe_key`].
    pub(crate) skipped_settings: Vec<String>,
}

/// Checks the bytes of an export file: see the module docs. `context` is the context of the
/// save path check.
///
/// # Errors
///
/// `transfer.invalid_file` or `transfer.unsupported_version`.
pub(crate) fn check(bytes: &[u8], context: &SavePathContext) -> CoreResult<Checked> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| invalid_file("The file is not a GTT export: it is not UTF-8 text"))?;
    match version_gate(text, VERSION)? {
        // Version 1 is version 2 with an empty `backup_configs`: its reader caps it at 0.
        1 => check_file::<0>(text, 1, context),
        _ => check_file::<MAX_BACKUP_CONFIGS>(text, 2, context),
    }
}

/// The first look at a file: its `format` and its `version`. Returns the version, or refuses a
/// version newer than `supported` with `transfer.unsupported_version` before anything else of
/// the file is read. A build reads every version up to its own.
///
/// # Errors
///
/// `transfer.invalid_file` or `transfer.unsupported_version`.
pub(crate) fn version_gate(text: &str, supported: u64) -> CoreResult<u64> {
    let header: Header = serde_json::from_str(text).map_err(|_| {
        invalid_file("The file is not a GTT export: it is not a complete JSON object")
    })?;
    if header.format.as_ref().and_then(Value::as_str) != Some(FORMAT) {
        return Err(invalid_at(
            At::top("format"),
            "is missing or wrong: this is not a GTT export file",
        ));
    }
    let version = header
        .version
        .as_ref()
        .and_then(Value::as_u64)
        .filter(|v| *v > 0)
        .ok_or_else(|| invalid_at(At::top("version"), "is missing or not a version number"))?;
    if version > supported {
        return Err(CoreError::TransferUnsupportedVersion {
            found: version,
            supported,
        });
    }
    Ok(version)
}

/// Parses each entry of an array as its record, with the location of the first failure.
fn entries<T: Record + DeserializeOwned>(
    array: &'static str,
    raw: &[&RawValue],
) -> CoreResult<Vec<T>> {
    raw.iter()
        .enumerate()
        .map(|(index, raw)| {
            serde_json::from_str::<T>(raw.get())
                .map_err(|_| locate::<T>(At::entry(array, index), raw))
        })
        .collect()
}

/// The error for an entry that did not parse: the first unknown, missing or ill-typed field.
fn locate<T: Record>(at: At<'_>, raw: &RawValue) -> CoreError {
    let Ok(map) = serde_json::from_str::<BTreeMap<String, &RawValue>>(raw.get()) else {
        return invalid_at(at, "is not an object");
    };
    if let Some(unknown) = map.keys().find(|k| !T::FIELDS.contains(&k.as_str())) {
        return invalid_at(at.field(unknown), "is not a field of this format version");
    }
    for field in T::FIELDS {
        match map.get(*field) {
            None if !T::field_parses(field, "null") => {
                return invalid_at(at.field(field), "is missing");
            }
            Some(value) if !T::field_parses(field, value.get()) => {
                return invalid_at(at.field(field), "has the wrong type or form");
            }
            _ => {}
        }
    }
    invalid_at(at, "is not valid (a field may appear twice)")
}

/// The error for a top level of a file of `version` that did not parse.
fn locate_top(text: &str, version: u64) -> CoreError {
    let Ok(map) = serde_json::from_str::<BTreeMap<String, &RawValue>>(text) else {
        return invalid_file("The file is not a GTT export: it is not a complete JSON object");
    };
    if let Some(unknown) = map.keys().find(|k| !TOP_FIELDS.contains(&k.as_str())) {
        return invalid_at(
            At {
                array: "file",
                index: None,
                field: Some(unknown),
            },
            "is not a field of this format version",
        );
    }
    for field in TOP_FIELDS {
        match map.get(*field) {
            None => return invalid_at(At::top(field), "is missing"),
            Some(value) if over_cap(field, value, version) => return too_many(field, version),
            Some(value) if !format::top_field_parses(field, value.get()) => {
                return invalid_at(At::top(field), "has the wrong type or form");
            }
            _ => {}
        }
    }
    invalid_file("The file is not a valid GTT export: a field may appear twice")
}

fn timestamp(at: At<'_>, value: Timestamp) -> CoreResult<()> {
    if (0..=MAX_TIMESTAMP).contains(&value) {
        Ok(())
    } else {
        Err(invalid_at(at, "is not a time between 1970 and 9999"))
    }
}

fn optional_timestamp(at: At<'_>, value: Option<Timestamp>) -> CoreResult<()> {
    value.map_or(Ok(()), |value| timestamp(at, value))
}

/// The most entries of a top-level array or of `settings`, in a file of `version`.
const fn cap(field: &str, version: u64) -> Option<usize> {
    Some(match field.as_bytes() {
        b"games" => MAX_GAMES,
        b"launch_configs" => MAX_LAUNCH_CONFIGS,
        b"processes" => MAX_PROCESSES,
        b"sessions" => MAX_SESSIONS,
        b"backup_configs" if version == 1 => 0,
        b"backup_configs" => MAX_BACKUP_CONFIGS,
        b"themes" => MAX_THEMES,
        b"settings" => MAX_SETTING_KEYS,
        _ => return None,
    })
}

/// Whether the top-level field has more entries than its cap. Counted without keeping any.
fn over_cap(field: &str, raw: &RawValue, version: u64) -> bool {
    cap(field, version).is_some_and(|max| format::has_more_than(raw.get().as_bytes(), max))
}

/// The error for a top-level field over its cap.
fn too_many(field: &'static str, version: u64) -> CoreError {
    match cap(field, version) {
        Some(0) => invalid_at(
            At::top(field),
            "must be empty in version 1: the file needs a newer GTT",
        ),
        max => invalid_at(
            At::top(field),
            &format!("has more than {} entries", max.unwrap_or_default()),
        ),
    }
}

/// Refuses an ID that an earlier entry of the same array has.
fn unique<T: std::hash::Hash + Eq>(seen: &mut HashSet<T>, id: T, at: At<'_>) -> CoreResult<()> {
    if seen.insert(id) {
        Ok(())
    } else {
        Err(invalid_at(at.field("id"), "is the ID of an earlier entry"))
    }
}

/// Runs a check of the IPC commands, and turns its `validation.invalid` into an error at `at`.
/// The check's own message is not repeated: some of them hold a part of the value.
fn checked<T>(at: At<'_>, result: CoreResult<T>) -> CoreResult<T> {
    result.map_err(|_| invalid_at(at, "is not allowed"))
}

/// Reads a file of `version` (1 or 2), whose `backup_configs` has at most `BACKUP_MAX` entries.
fn check_file<const BACKUP_MAX: usize>(
    text: &str,
    version: u64,
    context: &SavePathContext,
) -> CoreResult<Checked> {
    let raw: RawFile<'_, BACKUP_MAX> =
        serde_json::from_str(text).map_err(|_| locate_top(text, version))?;
    if raw.format != FORMAT || raw.version != version {
        return Err(invalid_file("The file is not a GTT export of this version"));
    }
    // Informational only: never branched on.
    tracing::debug!(app_version = %safe_key(&raw.app_version), "reading an export file");
    timestamp(At::top("exported_at"), raw.exported_at)?;
    // The caps and the empty `backup_configs` of version 1 are checked while the top level is
    // read: a file over a cap fails there, and `locate_top` names the field.
    let (backup_configs, dropped_backup_configs) =
        check_backup_configs(entries("backup_configs", &raw.backup_configs.0)?, context)?;
    Ok(Checked {
        games: check_games(entries("games", &raw.games.0)?)?,
        configs: check_configs(entries("launch_configs", &raw.launch_configs.0)?)?,
        matchers: check_matchers(entries("processes", &raw.processes.0)?)?,
        sessions: check_sessions(entries("sessions", &raw.sessions.0)?)?,
        backup_configs,
        dropped_backup_configs,
        themes: check_themes(entries("themes", &raw.themes.0)?)?,
        ..check_settings(raw.settings)?
    })
}

/// Checks the backup configs: at most one for each game, every value as `backups_config_update`
/// checks it (each field alone, so that an error names it), and the save path. A config whose save
/// path fails is dropped and returned on its own.
fn check_backup_configs(
    configs: Vec<BackupConfigV2>,
    context: &SavePathContext,
) -> CoreResult<(Vec<CheckedBackupConfig>, Vec<DroppedBackupConfig>)> {
    let mut games = HashSet::new();
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for (index, entry) in configs.into_iter().enumerate() {
        let at = At::entry("backup_configs", index);
        let game_id = GameId::from_uuid(entry.game_id.0);
        if !games.insert(game_id) {
            return Err(invalid_at(
                at.field("game_id"),
                "names a game that an earlier backup config has",
            ));
        }
        timestamp(at.field("created_at"), entry.created_at)?;
        optional_timestamp(at.field("updated_at"), entry.updated_at)?;
        let mut config = BackupConfig::new(game_id, entry.save_path, entry.created_at);
        config.updated_at = entry.updated_at;
        let fields: [(&str, BackupConfigPatch); 10] = [
            (
                "include_globs",
                BackupConfigPatch {
                    include_globs: Some(entry.include_globs.map(|g| g.0)),
                    ..BackupConfigPatch::default()
                },
            ),
            (
                "exclude_globs",
                BackupConfigPatch {
                    exclude_globs: Some(entry.exclude_globs.map(|g| g.0)),
                    ..BackupConfigPatch::default()
                },
            ),
            (
                "auto_enabled",
                BackupConfigPatch {
                    auto_enabled: Some(entry.auto_enabled),
                    ..BackupConfigPatch::default()
                },
            ),
            (
                "min_session_minutes",
                BackupConfigPatch {
                    min_session_minutes: Some(entry.min_session_minutes),
                    ..BackupConfigPatch::default()
                },
            ),
            (
                "auto_keep_last",
                BackupConfigPatch {
                    auto_keep_last: Some(entry.auto_keep_last),
                    ..BackupConfigPatch::default()
                },
            ),
            (
                "auto_keep_days",
                BackupConfigPatch {
                    auto_keep_days: Some(entry.auto_keep_days),
                    ..BackupConfigPatch::default()
                },
            ),
            (
                "auto_keep_rule",
                BackupConfigPatch {
                    auto_keep_rule: Some(entry.auto_keep_rule),
                    ..BackupConfigPatch::default()
                },
            ),
            (
                "manual_keep_last",
                BackupConfigPatch {
                    manual_keep_last: Some(entry.manual_keep_last),
                    ..BackupConfigPatch::default()
                },
            ),
            (
                "manual_keep_days",
                BackupConfigPatch {
                    manual_keep_days: Some(entry.manual_keep_days),
                    ..BackupConfigPatch::default()
                },
            ),
            (
                "manual_keep_rule",
                BackupConfigPatch {
                    manual_keep_rule: Some(entry.manual_keep_rule),
                    ..BackupConfigPatch::default()
                },
            ),
        ];
        for (field, patch) in fields {
            checked(at.field(field), config.apply(patch, Platform::NATIVE))?;
        }
        match check_imported_save_path(&config.save_path, context) {
            Ok(()) => kept.push(CheckedBackupConfig { index, config }),
            Err(reason) => dropped.push(DroppedBackupConfig {
                index,
                game_id,
                reason,
            }),
        }
    }
    Ok((kept, dropped))
}

fn check_games(games: Vec<GameV1>) -> CoreResult<Vec<CheckedGame>> {
    let mut ids = HashSet::new();
    let mut sgdb_ids = HashSet::new();
    let mut legacy_keys = HashSet::new();
    games
        .into_iter()
        .enumerate()
        .map(|(index, game)| {
            let at = At::entry("games", index);
            unique(&mut ids, game.id, at)?;
            let name = checked(
                at.field("name"),
                validate::name("name", &game.name, validate::MAX_GAME_NAME_CHARS),
            )?;
            if let Some(sgdb_id) = game.sgdb_id {
                if sgdb_id <= 0 {
                    return Err(invalid_at(
                        at.field("sgdb_id"),
                        "is not a SteamGridDB game ID",
                    ));
                }
                if !sgdb_ids.insert(sgdb_id) {
                    return Err(invalid_at(
                        at.field("sgdb_id"),
                        "is the SteamGridDB ID of an earlier game",
                    ));
                }
            }
            if !(0..=MAX_IMPORTED_SECONDS).contains(&game.imported_seconds) {
                return Err(invalid_at(
                    at.field("imported_seconds"),
                    "is not from 0 to 360000000 seconds",
                ));
            }
            if let Some(key) = game.legacy_key
                && !legacy_keys.insert(key)
            {
                return Err(invalid_at(
                    at.field("legacy_key"),
                    "is the legacy key of an earlier game",
                ));
            }
            timestamp(at.field("created_at"), game.created_at)?;
            optional_timestamp(at.field("updated_at"), game.updated_at)?;
            Ok(CheckedGame {
                index,
                id: GameId::from_uuid(game.id.0),
                name,
                sgdb_id: game.sgdb_id,
                imported_seconds: game.imported_seconds,
                legacy_key: game.legacy_key.map(|k| k.0),
                is_deleted: game.is_deleted,
                created_at: game.created_at,
                updated_at: game.updated_at,
            })
        })
        .collect()
}

fn check_configs(configs: Vec<LaunchConfigV1>) -> CoreResult<Vec<CheckedConfig>> {
    let mut ids = HashSet::new();
    let mut defaults = HashSet::new();
    configs
        .into_iter()
        .enumerate()
        .map(|(index, config)| {
            let at = At::entry("launch_configs", index);
            unique(&mut ids, config.id, at)?;
            let game_id = GameId::from_uuid(config.game_id.0);
            let name = checked(
                at.field("name"),
                validate::name("name", &config.name, validate::MAX_CONFIG_NAME_CHARS),
            )?;
            let target = checked(
                at.field("target"),
                validate::launch_target(config.kind, &config.target),
            )?;
            let launch_arguments = checked(
                at.field("launch_arguments"),
                validate::arguments(config.launch_arguments.as_deref()),
            )?;
            let working_directory = checked(
                at.field("working_directory"),
                validate::optional_path("working_directory", config.working_directory.as_deref()),
            )?;
            if config.is_default && !defaults.insert(game_id) {
                return Err(invalid_at(
                    at.field("is_default"),
                    "makes a second default launch config for its game",
                ));
            }
            timestamp(at.field("created_at"), config.created_at)?;
            optional_timestamp(at.field("updated_at"), config.updated_at)?;
            Ok(CheckedConfig {
                index,
                id: LaunchConfigId::from_uuid(config.id.0),
                game_id,
                name,
                kind: config.kind,
                target,
                launch_arguments,
                working_directory,
                is_default: config.is_default,
                created_at: config.created_at,
                updated_at: config.updated_at,
            })
        })
        .collect()
}

fn check_matchers(processes: Vec<ProcessV1>) -> CoreResult<Vec<CheckedMatcher>> {
    let mut ids = HashSet::new();
    processes
        .into_iter()
        .enumerate()
        .map(|(index, process)| {
            let at = At::entry("processes", index);
            unique(&mut ids, process.id, at)?;
            let value = checked(
                at.field("value"),
                validate::matcher(process.match_kind, &process.value),
            )?;
            Ok(CheckedMatcher {
                index,
                id: MatcherId::from_uuid(process.id.0),
                game_id: GameId::from_uuid(process.game_id.0),
                kind: process.match_kind,
                value,
            })
        })
        .collect()
}

fn check_sessions(sessions: Vec<SessionV1>) -> CoreResult<Vec<CheckedSession>> {
    let mut ids = HashSet::with_capacity(sessions.len());
    sessions
        .into_iter()
        .enumerate()
        .map(|(index, session)| {
            let at = At::entry("sessions", index);
            unique(&mut ids, session.id, at)?;
            timestamp(at.field("created_at"), session.created_at)?;
            optional_timestamp(at.field("updated_at"), session.updated_at)?;
            Ok(CheckedSession {
                index,
                id: SessionId::from_uuid(session.id.0),
                game_id: GameId::from_uuid(session.game_id.0),
                started_at: session.started_at,
                ended_at: session.ended_at,
                source: session.source,
                visibility: session.visibility,
                created_at: session.created_at,
                updated_at: session.updated_at,
            })
        })
        .collect()
}

fn check_themes(themes: Vec<ThemeV1>) -> CoreResult<Vec<CheckedTheme>> {
    let mut ids = HashSet::new();
    themes
        .into_iter()
        .enumerate()
        .map(|(index, theme)| {
            let at = At::entry("themes", index);
            unique(&mut ids, theme.id, at)?;
            let name = checked(at.field("name"), themes::checked_name(&theme.name))?;
            let validated = themes::validate_text(theme.document.get().as_bytes())
                .map_err(|_| invalid_at(at.field("document"), "is not a theme GTT can use"))?;
            timestamp(at.field("created_at"), theme.created_at)?;
            optional_timestamp(at.field("updated_at"), theme.updated_at)?;
            Ok(CheckedTheme {
                index,
                id: ThemeProfileId::from_uuid(theme.id.0),
                name,
                document: validated.document,
                issues: validated.issues,
                created_at: theme.created_at,
                updated_at: theme.updated_at,
            })
        })
        .collect()
}

/// A JSON scalar of at most [`MAX_SETTING_VALUE_BYTES`] as a value; `None` for anything else.
fn small_scalar(raw: &RawValue) -> Option<Value> {
    let text = raw.get().trim();
    if text.len() > MAX_SETTING_VALUE_BYTES || text.starts_with(['[', '{']) {
        return None;
    }
    serde_json::from_str(text).ok()
}

/// Splits the settings into registry settings to set and keys to skip. A registry setting with a
/// value of the wrong type or out of range refuses the file. A skipped key's value is never
/// built: it stays a slice of the file.
fn check_settings(settings: format::Settings<'_>) -> CoreResult<Checked> {
    let mut set = Vec::new();
    let mut skipped = Vec::new();
    for (key, raw) in settings.0 {
        match settings::find(&key) {
            Some(def) if def.key != STARTUP_LAUNCH_ON_LOGIN.key() => {
                // No registry kind takes `null`: a value too long or not a scalar is refused.
                let value = small_scalar(raw).unwrap_or(Value::Null);
                def.kind.validate(&value).map_err(|_| {
                    invalid_at(
                        At {
                            array: "settings",
                            index: None,
                            field: Some(def.key),
                        },
                        "has a value of the wrong type or out of range",
                    )
                })?;
                set.push((def, value));
            }
            _ => skipped.push(safe_key(&key)),
        }
    }
    Ok(Checked {
        settings: set,
        skipped_settings: skipped,
        ..Checked::default()
    })
}
