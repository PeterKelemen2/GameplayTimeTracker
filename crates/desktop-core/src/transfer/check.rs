//! Reading and checking an export file, before the database is looked at ([ADR 0024] § Limits and
//! validation).
//!
//! 1. The reader takes at most [`MAX_FILE_BYTES`] + 1 bytes from a regular file, so a huge file
//!    or an endless stream costs no more than that, and is refused before anything is parsed.
//! 2. A first pass reads only `format` and `version`. A newer version is refused with
//!    `transfer.unsupported_version`; an older one would be converted here (only version 1
//!    exists).
//! 3. The version's reader checks the top level and the counts, then each entry: unknown fields
//!    are refused, and every value gets the check of the IPC command that would create it.
//!
//! Every failure is `transfer.invalid_file`, and its details name the array, the index and the
//! field, never the value. Session bounds, references and caps need the database: the plan
//! checks them.
//!
//! [ADR 0024]: ../../../../docs/decisions/0024-export-format-and-import-safety-in-m3.md

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::value::RawValue;
use uuid::Uuid;

use super::format::{
    self, FORMAT, GameV1, Header, LaunchConfigV1, ProcessV1, RawFileV1, Record, SessionV1,
    TOP_FIELDS, ThemeV1, VERSION,
};
use crate::error::{CoreError, CoreResult};
use crate::games::validate;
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
const MAX_LAUNCH_CONFIGS: usize = MAX_GAMES * 16;
/// The most matchers in one file: every game at its own cap.
const MAX_PROCESSES: usize = MAX_GAMES * 32;
/// The most setting keys in one file. The registry has a dozen; a newer GTT has a few more.
const MAX_SETTING_KEYS: usize = 1_000;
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
/// Refuses anything that is not a regular file before it is opened (a FIFO or a device would
/// block or never end), opens it without blocking and checks it again on the handle, then reads
/// at most [`MAX_FILE_BYTES`] + 1 bytes.
///
/// # Errors
///
/// `transfer.invalid_file` (field `file`) for something that is not a regular file,
/// `transfer.too_large`, or `internal.io`.
pub(crate) fn read_file(path: &Path) -> CoreResult<Vec<u8>> {
    let not_a_file = || CoreError::TransferInvalid {
        message: "The chosen item is not a regular file".to_owned(),
        details: Some(serde_json::json!({ "array": null, "index": null, "field": "file" })),
    };
    if !std::fs::metadata(path)?.is_file() {
        return Err(not_a_file());
    }
    let file = crate::shortcuts::open_for_reading(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(not_a_file());
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(CoreError::TransferTooLarge {
            max_mib: MAX_FILE_BYTES / (1024 * 1024),
        });
    }
    read_limited(file, MAX_FILE_BYTES)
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

/// A file that passed every check that needs no database.
#[derive(Debug, Clone, Default)]
pub(crate) struct Checked {
    pub(crate) games: Vec<CheckedGame>,
    pub(crate) configs: Vec<CheckedConfig>,
    pub(crate) matchers: Vec<CheckedMatcher>,
    pub(crate) sessions: Vec<CheckedSession>,
    pub(crate) themes: Vec<CheckedTheme>,
    /// Registry settings to set, in file order.
    pub(crate) settings: Vec<(&'static SettingDef, Value)>,
    /// Keys that are skipped: unknown to this version, internal, or `startup.launch_on_login`.
    /// Made safe with [`safe_key`].
    pub(crate) skipped_settings: Vec<String>,
}

/// Checks the bytes of an export file: see the module docs.
///
/// # Errors
///
/// `transfer.invalid_file` or `transfer.unsupported_version`.
pub(crate) fn check(bytes: &[u8]) -> CoreResult<Checked> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| invalid_file("The file is not a GTT export: it is not UTF-8 text"))?;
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
    if version > VERSION {
        return Err(CoreError::TransferUnsupportedVersion {
            found: version,
            supported: VERSION,
        });
    }
    // Each older version gets a conversion to the next one here. Version 1 is the first.
    check_v1(text)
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

/// The error for a top level that did not parse.
fn locate_top(text: &str) -> CoreError {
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

/// Refuses an array with more than `max` entries.
fn at_most<T>(array: &'static str, entries: &[T], max: usize) -> CoreResult<()> {
    if entries.len() > max {
        return Err(invalid_at(
            At::top(array),
            &format!("has more than {max} entries"),
        ));
    }
    Ok(())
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

fn check_v1(text: &str) -> CoreResult<Checked> {
    let raw: RawFileV1<'_> = serde_json::from_str(text).map_err(|_| locate_top(text))?;
    if raw.format != FORMAT || raw.version != 1 {
        return Err(invalid_file("The file is not a GTT export of version 1"));
    }
    // Informational only: never branched on.
    tracing::debug!(app_version = %safe_key(&raw.app_version), "reading an export file");
    timestamp(At::top("exported_at"), raw.exported_at)?;
    at_most("games", &raw.games, MAX_GAMES)?;
    at_most("launch_configs", &raw.launch_configs, MAX_LAUNCH_CONFIGS)?;
    at_most("processes", &raw.processes, MAX_PROCESSES)?;
    at_most("sessions", &raw.sessions, MAX_SESSIONS)?;
    at_most("themes", &raw.themes, MAX_THEMES)?;
    at_most("settings", &raw.settings.0, MAX_SETTING_KEYS)?;
    if !raw.backup_configs.is_empty() {
        return Err(invalid_at(
            At::top("backup_configs"),
            "must be empty in version 1: the file needs a newer GTT",
        ));
    }
    Ok(Checked {
        games: check_games(entries("games", &raw.games)?)?,
        configs: check_configs(entries("launch_configs", &raw.launch_configs)?)?,
        matchers: check_matchers(entries("processes", &raw.processes)?)?,
        sessions: check_sessions(entries("sessions", &raw.sessions)?)?,
        themes: check_themes(entries("themes", &raw.themes)?)?,
        ..check_settings(raw.settings)?
    })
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

/// Splits the settings into registry settings to set and keys to skip. A registry setting with a
/// value of the wrong type or out of range refuses the file.
fn check_settings(settings: format::Settings) -> CoreResult<Checked> {
    let mut set = Vec::new();
    let mut skipped = Vec::new();
    for (key, value) in settings.0 {
        match settings::find(&key) {
            Some(def) if def.key != STARTUP_LAUNCH_ON_LOGIN.key() => {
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
