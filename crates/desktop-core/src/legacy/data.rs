//! `data.json`: the v2.0.0 format check, and what each entry becomes (docs/legacy-import.md
//! § `data.json` → games, [ADR 0027]). Pure: no database, no file system, no clock. The time zone
//! for a `lastPlayDate` without an offset, the time "now" and the platform rules are parameters,
//! so the tests run every rule on every platform.
//!
//! **What v2.0.0 writes.** `System.Text.Json` with its defaults: a JSON array of objects. The keys
//! are the `JsonPropertyName`s of `Entry` (`gameName`, `exePath`, `lastPlay`, `lastPlayDate`, …)
//! and `TotalPlay`, which has none. `TotalPlay` and `lastPlay` are `int[3]` (hours, minutes,
//! seconds), normalised by v2 so that minutes and seconds are below 60. `lastPlayDate` is a .NET
//! `DateTime`: `DateTime.Now` is written with the local offset
//! (`2025-02-20T21:14:05.1234567+01:00`), the default value as `0001-01-01T00:00:00`. The default
//! encoder escapes `+` as `\u002B`; JSON decoding turns it back.
//!
//! **Strict.** The file must be valid JSON ([`LegacyFailure::Damaged`] otherwise), and an array of
//! objects in which every entry has a string `gameName`, a string `exePath` and a `TotalPlay` of
//! exactly three non-negative integers ([`LegacyFailure::UnsupportedVersion`] otherwise). The
//! other fields the importer reads must have v2's types when they are present: `lastPlay` an
//! `int[3]` of non-negative integers, `lastPlayDate`, `arguments` and `localSavePath` strings
//! (each may also be missing or `null`). Other fields are ignored without being read into memory:
//! `iconPath` and `heroPath` are never looked at. The three other save backup fields
//! (`isRemoteSaveEnabled`, `remoteSaveAfterMinutes`, `retainSaveForDays`) are kept as text: a
//! value of the wrong type drops only the entry's backup config ([ADR 0032]).
//!
//! **Minutes or seconds of 60 or more.** v2 never writes them, but they still have a meaning:
//! `[1, 90, 0]` is 2.5 hours. They are accepted, and counted as what they say.

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::value::RawValue;
use uuid::Uuid;

use super::{
    LegacyFailure, LegacySkipReason, MAX_ENTRIES, NoSessionReason, PathIssue, legacy_key,
    session_id,
};
use crate::backups::save_path::SavePathContext;
use crate::backups::{MAX_KEEP_DAYS, MAX_MIN_SESSION_MINUTES};
use crate::games::NewLaunchConfig;
use crate::games::validate::{self, Platform};
use crate::model::{LaunchKind, MatcherKind, Timestamp};
use crate::sessions::{MANUAL_EARLIEST_START, MANUAL_MAX_DURATION_S};
use crate::transfer::ConfigDropReason;
use crate::transfer::review::check_imported_save_path;

/// The most playtime of one entry: 100 000 hours, the cloud's limit for an offset
/// ([sync.md § Sessions](../../../../docs/architecture/sync.md#sessions)). An entry above it is
/// skipped.
pub const MAX_TOTAL_SECONDS: u128 = 100_000 * 3600;

/// The name of the launch config that an entry becomes.
const CONFIG_NAME: &str = "Default";

/// One entry of `data.json`, as far as the importer reads it.
#[derive(Debug, Deserialize)]
pub(super) struct RawEntry {
    #[serde(rename = "gameName")]
    pub(super) game_name: String,
    #[serde(rename = "exePath")]
    pub(super) exe_path: String,
    #[serde(rename = "TotalPlay")]
    pub(super) total_play: [u64; 3],
    #[serde(rename = "lastPlay", default)]
    pub(super) last_play: Option<[u64; 3]>,
    #[serde(rename = "lastPlayDate", default)]
    pub(super) last_play_date: Option<String>,
    #[serde(default)]
    pub(super) arguments: Option<String>,
    #[serde(rename = "localSavePath", default)]
    pub(super) local_save_path: Option<String>,
    #[serde(rename = "isRemoteSaveEnabled", default)]
    pub(super) is_remote_save_enabled: Option<Box<RawValue>>,
    #[serde(rename = "remoteSaveAfterMinutes", default)]
    pub(super) remote_save_after_minutes: Option<Box<RawValue>>,
    #[serde(rename = "retainSaveForDays", default)]
    pub(super) retain_save_for_days: Option<Box<RawValue>>,
}

/// v2's defaults of the save backup fields (v2.0.0, `Entry.cs`).
const V2_MIN_SESSION_MINUTES: i64 = 60;
const V2_RETAIN_DAYS: i64 = 30;
/// v2 itself set a `retainSaveForDays` below 7 to 7.
const V2_MIN_RETAIN_DAYS: i64 = 7;

/// The backup config an entry becomes ([ADR 0032] § Mapping).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PlannedBackup {
    /// `localSavePath`, trimmed, after the save path check.
    pub(super) save_path: String,
    /// `isRemoteSaveEnabled`: now a local auto snapshot.
    pub(super) auto_enabled: bool,
    /// `remoteSaveAfterMinutes`, clamped to 0–1440.
    pub(super) min_session_minutes: i64,
    /// `retainSaveForDays`, clamped to 7–3650.
    pub(super) auto_keep_days: i64,
}

/// A whole number of a save backup field: `None` for a value that is no whole number. A number
/// beyond `i64` counts as its sign's end: it is clamped anyway.
fn whole_number(raw: &RawValue) -> Option<i64> {
    serde_json::from_str::<i64>(raw.get()).ok().or_else(|| {
        serde_json::from_str::<u64>(raw.get())
            .ok()
            .map(|_| i64::MAX)
    })
}

/// The backup config of an entry ([ADR 0032] § Mapping): `None` when `localSavePath` is missing
/// or blank, the reason when the config is dropped. Pure: the save path check works on the text,
/// with the folders of `context`. With the Unix rules every path is dropped: v2's paths are
/// Windows paths.
///
/// [ADR 0032]: ../../../../docs/decisions/0032-v2-import-re-run-fills-save-backup-settings.md
pub(super) fn plan_backup(
    entry: &RawEntry,
    context: &SavePathContext,
) -> Option<Result<PlannedBackup, ConfigDropReason>> {
    let path = entry.local_save_path.as_deref()?.trim();
    if path.is_empty() {
        return None;
    }
    if context.known.platform != Platform::Windows {
        return Some(Err(ConfigDropReason::WindowsPath));
    }
    let auto_enabled = match &entry.is_remote_save_enabled {
        None => false,
        Some(raw) => match serde_json::from_str::<bool>(raw.get()) {
            Ok(on) => on,
            Err(_) => return Some(Err(ConfigDropReason::InvalidValue)),
        },
    };
    let number = |raw: &Option<Box<RawValue>>, missing: i64, min: i64, max: i64| match raw {
        None => Some(missing),
        Some(raw) => whole_number(raw).map(|n| n.clamp(min, max)),
    };
    let Some(min_session_minutes) = number(
        &entry.remote_save_after_minutes,
        V2_MIN_SESSION_MINUTES,
        0,
        MAX_MIN_SESSION_MINUTES,
    ) else {
        return Some(Err(ConfigDropReason::InvalidValue));
    };
    let Some(auto_keep_days) = number(
        &entry.retain_save_for_days,
        V2_RETAIN_DAYS,
        V2_MIN_RETAIN_DAYS,
        MAX_KEEP_DAYS,
    ) else {
        return Some(Err(ConfigDropReason::InvalidValue));
    };
    if let Err(reason) = check_imported_save_path(path, context) {
        return Some(Err(reason));
    }
    Some(Ok(PlannedBackup {
        save_path: path.to_owned(),
        auto_enabled,
        min_session_minutes,
        auto_keep_days,
    }))
}

/// Parses `data.json`. An empty file (or one with only white space) has no entries: v2 reads it
/// the same way.
pub(super) fn parse(bytes: &[u8]) -> Result<Vec<RawEntry>, LegacyFailure> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Vec::new());
    }
    // The syntax first, without building anything: a damaged file is not a wrong version.
    serde_json::from_slice::<IgnoredAny>(bytes).map_err(|_| LegacyFailure::Damaged)?;
    // The count next, without keeping anything: entry `MAX_ENTRIES + 1` stops it, so a file of
    // tiny entries never becomes millions of them in memory.
    if bytes.trim_ascii_start().starts_with(b"[")
        && crate::transfer::format::has_more_than(bytes, MAX_ENTRIES)
    {
        return Err(LegacyFailure::TooLarge);
    }
    serde_json::from_slice(bytes).map_err(|_| LegacyFailure::UnsupportedVersion)
}

/// `[h, m, s]` in seconds. `u128` cannot overflow for any three `u64`s.
pub(super) fn seconds_of([h, m, s]: [u64; 3]) -> u128 {
    u128::from(h) * 3600 + u128::from(m) * 60 + u128::from(s)
}

/// The rules an entry is planned with.
#[derive(Debug, Clone, Copy)]
pub(super) struct Rules<'a> {
    /// Whose path rules decide about the launch config. On Windows the entry gets one if its path
    /// passes; on Linux never ([ADR 0027]).
    ///
    /// [ADR 0027]: ../../../../docs/decisions/0027-v2-importer-in-m3.md
    pub(super) platform: Platform,
    /// The zone of a `lastPlayDate` without an offset: the importing PC's.
    pub(super) zone: &'a TimeZone,
    /// Now, in epoch milliseconds.
    pub(super) now: Timestamp,
}

/// The imported last session of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PlannedSession {
    pub(super) id: Uuid,
    pub(super) started_at: Timestamp,
    pub(super) ended_at: Timestamp,
}

/// A game that an entry becomes.
#[derive(Debug, Clone)]
pub(super) struct PlannedGame {
    /// The entry's place in the file, from 0.
    pub(super) index: u32,
    /// Trimmed and checked.
    pub(super) name: String,
    pub(super) legacy_key: Uuid,
    /// `TotalPlay` in seconds.
    pub(super) total_seconds: i64,
    pub(super) session: Option<PlannedSession>,
    /// Why no session is made, when `session` is `None`.
    pub(super) no_session: Option<NoSessionReason>,
    /// `TotalPlay − lastPlay` with a session, else all of `TotalPlay`.
    pub(super) imported_seconds: i64,
    pub(super) launch_config: Option<NewLaunchConfig>,
    /// The duplicate key of the launch config's target ([`validate::target_key`]).
    pub(super) target_key: Option<String>,
    pub(super) exe_name: Option<String>,
    /// Why the entry has no launch config although the platform makes them.
    pub(super) path_issue: Option<PathIssue>,
    /// The backup config, or why it is dropped; `None` without a save path. Filled in by the
    /// plan, which knows the folders of the save path check ([`plan_backup`]).
    pub(super) backup: Option<Result<PlannedBackup, ConfigDropReason>>,
}

/// What an entry becomes: a game, or a reason to skip it.
#[derive(Debug, Clone)]
pub(super) enum EntryPlan {
    Game(Box<PlannedGame>),
    Skipped {
        index: u32,
        name: Option<String>,
        reason: LegacySkipReason,
    },
}

/// Plans one entry. `index` is its place in the file.
pub(super) fn plan_entry(index: u32, entry: &RawEntry, rules: Rules<'_>) -> EntryPlan {
    let trimmed = entry.game_name.trim();
    // Cut like a file name is in `create_from_path`: a long v2 name loses its end, not the game.
    let cut: String = trimmed
        .chars()
        .take(validate::MAX_GAME_NAME_CHARS)
        .collect();
    let Ok(name) = validate::name("name", &cut, validate::MAX_GAME_NAME_CHARS) else {
        return EntryPlan::Skipped {
            index,
            name: None,
            reason: LegacySkipReason::InvalidName,
        };
    };
    let total = seconds_of(entry.total_play);
    if total > MAX_TOTAL_SECONDS {
        return EntryPlan::Skipped {
            index,
            name: Some(name),
            reason: LegacySkipReason::TooMuchPlaytime,
        };
    }
    let last = entry.last_play.map_or(0, seconds_of);
    let date = entry.last_play_date.as_deref().unwrap_or("");
    let key = legacy_key(trimmed, total, last, date);
    let (session, no_session) = match plan_session(key, total, last, date, rules) {
        Ok(session) => (Some(session), None),
        Err(reason) => (None, Some(reason)),
    };
    // Both fit: `total` is at most MAX_TOTAL_SECONDS, and a session is at most `total`.
    let total_seconds = i64::try_from(total).unwrap_or(i64::MAX);
    let session_seconds = session.map_or(0, |_| i64::try_from(last).unwrap_or(0));
    let (launch_config, path_issue) = match rules.platform {
        Platform::Windows => match launch_config(&entry.exe_path, entry.arguments.as_deref()) {
            Ok(config) => (Some(config), None),
            Err(issue) => (None, Some(issue)),
        },
        // A Windows path cannot start anything on Linux: no launch config at all.
        Platform::Unix => (None, None),
    };
    let target_key = launch_config
        .as_ref()
        .map(|config| validate::target_key(&config.target));
    EntryPlan::Game(Box::new(PlannedGame {
        index,
        name,
        legacy_key: key,
        total_seconds,
        session,
        no_session,
        imported_seconds: total_seconds - session_seconds,
        launch_config,
        target_key,
        exe_name: exe_name(&entry.exe_path),
        path_issue,
        backup: None,
    }))
}

/// The imported last session, or why there is none (legacy-import.md § Playtime).
fn plan_session(
    key: Uuid,
    total: u128,
    last: u128,
    date: &str,
    rules: Rules<'_>,
) -> Result<PlannedSession, NoSessionReason> {
    if last == 0 {
        return Err(NoSessionReason::NoLastPlay);
    }
    if date.is_empty() || date.starts_with("0001-01-01") {
        return Err(NoSessionReason::NoDate);
    }
    if last > total {
        return Err(NoSessionReason::LongerThanTotal);
    }
    let ended_at = parse_date(date, rules.zone).ok_or(NoSessionReason::BadDate)?;
    let max = u128::try_from(MANUAL_MAX_DURATION_S).unwrap_or(0);
    if last > max {
        return Err(NoSessionReason::TooLong);
    }
    // At most 7 days in milliseconds: fits.
    let length_ms = i64::try_from(last).unwrap_or(i64::MAX).saturating_mul(1000);
    let started_at = ended_at.saturating_sub(length_ms);
    if started_at < MANUAL_EARLIEST_START {
        return Err(NoSessionReason::TooEarly);
    }
    // Nothing may end after `now` (ADR 0025): the game gets a matcher, and a tracked session that
    // starts right after the import must not overlap the imported one.
    if ended_at > rules.now {
        return Err(NoSessionReason::InFuture);
    }
    Ok(PlannedSession {
        id: session_id(key),
        started_at,
        ended_at,
    })
}

/// Whether `text` has the shape .NET writes a `DateTime` in: `YYYY-MM-DDTHH:MM:SS`, an optional
/// fraction of 1 to 9 digits, and an optional `Z` or `±HH:MM`. Returns whether it has an offset.
fn date_shape(text: &str) -> Option<bool> {
    let b = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        b.get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    let fixed = digits(0..4)
        && b.get(4) == Some(&b'-')
        && digits(5..7)
        && b.get(7) == Some(&b'-')
        && digits(8..10)
        && b.get(10) == Some(&b'T')
        && digits(11..13)
        && b.get(13) == Some(&b':')
        && digits(14..16)
        && b.get(16) == Some(&b':')
        && digits(17..19);
    if !fixed {
        return None;
    }
    let mut rest = &b[19..];
    if let Some(fraction) = rest.strip_prefix(b".") {
        let n = fraction.iter().take_while(|c| c.is_ascii_digit()).count();
        if !(1..=9).contains(&n) {
            return None;
        }
        rest = &fraction[n..];
    }
    match rest {
        [] => Some(false),
        [b'Z'] => Some(true),
        [sign, h1, h2, b':', m1, m2]
            if matches!(sign, b'+' | b'-')
                && [h1, h2, m1, m2].iter().all(|c| c.is_ascii_digit()) =>
        {
            Some(true)
        }
        _ => None,
    }
}

/// A `lastPlayDate` in epoch milliseconds. A value with an offset is that instant; one without is
/// local time in `zone`. In a gap of a DST change the later time is taken, in a fold the earlier
/// one (jiff's `compatible` rule, as in the manual session dialog). `None` if the value is not a
/// date as .NET writes one, or out of range.
pub(super) fn parse_date(text: &str, zone: &TimeZone) -> Option<Timestamp> {
    let timestamp = if date_shape(text)? {
        text.parse::<jiff::Timestamp>().ok()?
    } else {
        let local: DateTime = text.parse().ok()?;
        zone.to_ambiguous_timestamp(local).compatible().ok()?
    };
    Some(timestamp.as_millisecond())
}

/// The default launch config of an entry, if its path and arguments pass the checks of
/// `launch_configs_create` with the Windows rules: an absolute path on a drive that ends in
/// `.exe`, no UNC or device path, no `:` after the drive, no control or format characters. The
/// working directory is the program's folder, as v2 started it.
fn launch_config(path: &str, arguments: Option<&str>) -> Result<NewLaunchConfig, PathIssue> {
    if path.trim().is_empty() {
        return Err(PathIssue::Empty);
    }
    validate::executable_path("target", path, Platform::Windows).map_err(|_| PathIssue::Invalid)?;
    let launch_arguments =
        validate::arguments(arguments).map_err(|_| PathIssue::InvalidArguments)?;
    let working_directory = windows_parent(path).filter(|folder| {
        validate::absolute_path_on(
            "working_directory",
            folder,
            validate::MAX_TEXT_CHARS,
            Platform::Windows,
        )
        .is_ok()
    });
    Ok(NewLaunchConfig {
        name: CONFIG_NAME.to_owned(),
        kind: LaunchKind::Executable,
        target: path.to_owned(),
        launch_arguments,
        working_directory,
    })
}

/// The folder of a Windows path, by Windows rules on every platform: the text before the last
/// separator, and `C:\` for a file at the root of a drive.
fn windows_parent(path: &str) -> Option<String> {
    let cut = path.rfind(['\\', '/'])?;
    let folder = &path[..cut];
    if folder.len() == 2 && folder.ends_with(':') {
        // `C:` alone is drive-relative; the root is `C:\`.
        return Some(path[..=cut].to_owned());
    }
    (!folder.is_empty()).then(|| folder.to_owned())
}

/// The `exe_name` matcher of an entry: the file name of `exePath` by Windows rules (v2 ran on
/// Windows only), with its extension. Only a name that ends in `.exe`, has no `:` (an alternate
/// data stream) or reserved character, and passes the matcher check unchanged: anything else could
/// never be the name of a game's process. Kept when the path itself is dropped, so a game on a
/// network share is still tracked ([ADR 0027]).
///
/// [ADR 0027]: ../../../../docs/decisions/0027-v2-importer-in-m3.md
pub(super) fn exe_name(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next()?;
    if !validate::has_exe_extension(name) || name.contains([':', '<', '>', '"', '|', '?', '*']) {
        return None;
    }
    let checked = validate::matcher(MatcherKind::ExeName, name).ok()?;
    (checked == name).then_some(checked)
}
