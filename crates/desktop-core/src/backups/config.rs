//! A game's backup config, its patch and its checks ([ADR 0028] § The config, [ADR 0029]
//! § Policies).
//!
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
//! [ADR 0029]: ../../../../docs/decisions/0029-retention-and-blob-garbage-collection.md

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::games::validate::{self, Platform};
use crate::ids::GameId;
use crate::model::Timestamp;

/// The most globs in each list.
pub const MAX_GLOBS: usize = 32;
/// The longest glob, in bytes.
pub const MAX_GLOB_BYTES: usize = 256;
/// The range of `min_session_minutes`: up to a day.
pub const MAX_MIN_SESSION_MINUTES: i64 = 1440;
/// The range of a policy's `keep_last`.
pub const MAX_KEEP_LAST: i64 = 1000;
/// The range of a policy's `keep_days`: about ten years.
pub const MAX_KEEP_DAYS: i64 = 3650;

/// The defaults of a new config.
pub(crate) const DEFAULT_MIN_SESSION_MINUTES: i64 = 60;
pub(crate) const DEFAULT_AUTO_KEEP_DAYS: i64 = 30;

/// How a policy's two limits combine ([ADR 0029]).
///
/// [ADR 0029]: ../../../../docs/decisions/0029-retention-and-blob-garbage-collection.md
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum KeepRule {
    /// Kept when among the newest N **and** newer than X days.
    And,
    /// Kept when among the newest N **or** newer than X days.
    #[default]
    Or,
}

impl KeepRule {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::And => "and",
            Self::Or => "or",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text {
            "and" => Some(Self::And),
            "or" => Some(Self::Or),
            _ => None,
        }
    }
}

/// A game's backup config: a row of `game_backup_config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct BackupConfig {
    pub game_id: GameId,
    /// Absolute; from a native folder picker or an import review.
    pub save_path: String,
    /// `None`: every file is in the scope.
    pub include_globs: Option<Vec<String>>,
    /// `None`: no file is left out.
    pub exclude_globs: Option<Vec<String>>,
    pub auto_enabled: bool,
    /// 0 to 1440.
    pub min_session_minutes: i64,
    /// `None` or 1 to 1000.
    pub auto_keep_last: Option<i64>,
    /// `None` or 1 to 3650.
    pub auto_keep_days: Option<i64>,
    pub auto_keep_rule: KeepRule,
    /// `None` or 1 to 1000. The manual policy also covers `pre_restore` snapshots.
    pub manual_keep_last: Option<i64>,
    /// `None` or 1 to 3650.
    pub manual_keep_days: Option<i64>,
    pub manual_keep_rule: KeepRule,
    pub created_at: Timestamp,
    pub updated_at: Option<Timestamp>,
}

/// What `backups_config_update` may change. An absent field stays as it is. For the fields that
/// may be `null`, `null` sets them to `null`. An empty glob list is stored as `null`.
///
/// The save path is not here: it comes from a native folder picker only ([ADR 0028]).
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct BackupConfigPatch {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<Vec<String>>)]
    pub include_globs: Option<Option<Vec<String>>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<Vec<String>>)]
    pub exclude_globs: Option<Option<Vec<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub auto_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub min_session_minutes: Option<i64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<i64>)]
    pub auto_keep_last: Option<Option<i64>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<i64>)]
    pub auto_keep_days: Option<Option<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub auto_keep_rule: Option<KeepRule>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<i64>)]
    pub manual_keep_last: Option<Option<i64>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<i64>)]
    pub manual_keep_days: Option<Option<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub manual_keep_rule: Option<KeepRule>,
}

/// A field that is present, `null` included: `Some(None)` for `null`. An absent field takes the
/// `default` (`None`).
fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

impl BackupConfig {
    /// A new config with the defaults of [ADR 0028] and [ADR 0029].
    ///
    /// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
    /// [ADR 0029]: ../../../../docs/decisions/0029-retention-and-blob-garbage-collection.md
    pub(crate) fn new(game_id: GameId, save_path: String, now: Timestamp) -> Self {
        Self {
            game_id,
            save_path,
            include_globs: None,
            exclude_globs: None,
            auto_enabled: false,
            min_session_minutes: DEFAULT_MIN_SESSION_MINUTES,
            auto_keep_last: None,
            auto_keep_days: Some(DEFAULT_AUTO_KEEP_DAYS),
            auto_keep_rule: KeepRule::Or,
            manual_keep_last: None,
            manual_keep_days: None,
            manual_keep_rule: KeepRule::Or,
            created_at: now,
            updated_at: None,
        }
    }

    /// Applies a patch after checking every field it sets. On an error nothing changes.
    pub(crate) fn apply(&mut self, patch: BackupConfigPatch, platform: Platform) -> CoreResult<()> {
        let mut next = self.clone();
        if let Some(globs) = patch.include_globs {
            next.include_globs = check_globs("include_globs", globs, platform)?;
        }
        if let Some(globs) = patch.exclude_globs {
            next.exclude_globs = check_globs("exclude_globs", globs, platform)?;
        }
        if let Some(on) = patch.auto_enabled {
            next.auto_enabled = on;
        }
        if let Some(minutes) = patch.min_session_minutes {
            next.min_session_minutes =
                in_range("min_session_minutes", minutes, 0, MAX_MIN_SESSION_MINUTES)?;
        }
        if let Some(value) = patch.auto_keep_last {
            next.auto_keep_last = keep_last("auto_keep_last", value)?;
        }
        if let Some(value) = patch.auto_keep_days {
            next.auto_keep_days = keep_days("auto_keep_days", value)?;
        }
        if let Some(rule) = patch.auto_keep_rule {
            next.auto_keep_rule = rule;
        }
        if let Some(value) = patch.manual_keep_last {
            next.manual_keep_last = keep_last("manual_keep_last", value)?;
        }
        if let Some(value) = patch.manual_keep_days {
            next.manual_keep_days = keep_days("manual_keep_days", value)?;
        }
        if let Some(rule) = patch.manual_keep_rule {
            next.manual_keep_rule = rule;
        }
        *self = next;
        Ok(())
    }

    /// The scope of the globs, as `platform` compares them. The stored globs passed the checks
    /// when they were saved; a stored glob that no longer compiles (written by another version)
    /// fails with `validation.invalid`.
    // The snapshot walk (a later M4 task) uses it; only tests use it yet.
    #[allow(dead_code)]
    pub(crate) fn scope(&self, platform: Platform) -> CoreResult<GlobScope> {
        Ok(GlobScope {
            include: compile("include_globs", self.include_globs.as_deref(), platform)?,
            exclude: compile("exclude_globs", self.exclude_globs.as_deref(), platform)?,
        })
    }
}

fn in_range(field: &str, value: i64, min: i64, max: i64) -> CoreResult<i64> {
    if (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err(CoreError::invalid_field(
            field,
            format!("The value must be from {min} to {max}"),
        ))
    }
}

fn keep_last(field: &str, value: Option<i64>) -> CoreResult<Option<i64>> {
    value
        .map(|n| in_range(field, n, 1, MAX_KEEP_LAST))
        .transpose()
}

fn keep_days(field: &str, value: Option<i64>) -> CoreResult<Option<i64>> {
    value
        .map(|n| in_range(field, n, 1, MAX_KEEP_DAYS))
        .transpose()
}

/// Checks a glob list. Returns the list to store: `None` for `null` and for an empty list.
pub(crate) fn check_globs(
    field: &str,
    globs: Option<Vec<String>>,
    platform: Platform,
) -> CoreResult<Option<Vec<String>>> {
    let Some(globs) = globs.filter(|globs| !globs.is_empty()) else {
        return Ok(None);
    };
    if globs.len() > MAX_GLOBS {
        return Err(CoreError::invalid_field(
            field,
            format!("At most {MAX_GLOBS} patterns are allowed"),
        ));
    }
    for glob in &globs {
        check_glob(field, glob)?;
    }
    // Every glob must compile.
    compile(field, Some(&globs), platform)?;
    Ok(Some(globs))
}

/// The text rules of one glob ([ADR 0028] § The config): 1 to 256 bytes, relative (no leading
/// `/`, no drive, no `\`, no `..` segment), no control or format characters.
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
fn check_glob(field: &str, glob: &str) -> CoreResult<()> {
    if glob.is_empty() || glob.len() > MAX_GLOB_BYTES {
        return Err(CoreError::invalid_field(
            field,
            format!("A pattern must have 1 to {MAX_GLOB_BYTES} bytes"),
        ));
    }
    validate::plain_text(field, glob)?;
    let mut chars = glob.chars();
    let drive = chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':');
    if glob.starts_with('/') || drive || glob.contains('\\') {
        return Err(CoreError::invalid_field(
            field,
            "A pattern must be relative to the save folder, with / as the separator",
        ));
    }
    if glob.split('/').any(|segment| segment == "..") {
        return Err(CoreError::invalid_field(
            field,
            "A pattern cannot contain a .. segment",
        ));
    }
    Ok(())
}

/// The glob set of a list, or `None` for no list.
fn compile(
    field: &str,
    globs: Option<&[String]>,
    platform: Platform,
) -> CoreResult<Option<GlobSet>> {
    let Some(globs) = globs.filter(|globs| !globs.is_empty()) else {
        return Ok(None);
    };
    let mut set = GlobSetBuilder::new();
    for glob in globs {
        let glob = GlobBuilder::new(glob)
            .literal_separator(true)
            .backslash_escape(false)
            .case_insensitive(platform == Platform::Windows)
            .build()
            .map_err(|_| CoreError::invalid_field(field, "A pattern is not a valid glob"))?;
        set.add(glob);
    }
    set.build()
        .map(Some)
        .map_err(|_| CoreError::invalid_field(field, "A pattern is not a valid glob"))
}

/// Which files of a save folder a snapshot takes ([ADR 0028] § The config).
///
/// [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct GlobScope {
    include: Option<GlobSet>,
    exclude: Option<GlobSet>,
}

#[allow(dead_code)]
impl GlobScope {
    /// Whether the file at `relative_path` (`/`-separated) is in the scope: it matches an include
    /// glob (or there is none) and no exclude glob.
    pub(crate) fn contains(&self, relative_path: &str) -> bool {
        self.include
            .as_ref()
            .is_none_or(|set| set.is_match(relative_path))
            && !self
                .exclude
                .as_ref()
                .is_some_and(|set| set.is_match(relative_path))
    }
}

/// The JSON of a glob list in the database.
pub(crate) fn globs_to_db(globs: Option<&Vec<String>>) -> CoreResult<Option<String>> {
    globs
        .map(|globs| {
            serde_json::to_string(globs).map_err(|e| CoreError::Internal {
                detail: e.to_string(),
            })
        })
        .transpose()
}

/// A glob list from the database. A value that is no list of strings is read as no list.
pub(crate) fn globs_from_db(text: Option<&str>) -> Option<Vec<String>> {
    text.and_then(|text| serde_json::from_str::<Vec<String>>(text).ok())
        .filter(|globs| !globs.is_empty())
}
