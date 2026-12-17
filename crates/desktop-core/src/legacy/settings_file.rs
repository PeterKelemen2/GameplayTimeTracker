//! `settings.json`: v2's `AppSettings`, and what it becomes (docs/legacy-import.md
//! § `settings.json` → settings and themes, [ADR 0027]). Pure: no database, no credential store.
//!
//! **What v2.0.0 writes.** `System.Text.Json` with the `JsonPropertyName`s of `AppSettings`:
//! `"Start with System"`, `"SteamGridDB API key"`, `"Display Type"` (an enum, written as its
//! number), `"Current Theme"` and `"Theme List"` (objects with `"Theme Name"` and `"Colors"`, a
//! map of v2 color names to WPF colors), and so on.
//!
//! **The format check.** The file must be valid JSON with an object at the top and a
//! `"Theme List"` array; otherwise every setting and theme is skipped, and the games still import.
//! Each other key is checked on its own: a value of the wrong type is skipped and listed.

use serde_json::{Map, Value};

use super::{LegacySource, SettingSkipReason, SettingsStatus, SkippedSetting, ThemeSkipReason};
use crate::secrets::SecretKey;
use crate::settings::{self, SettingDef};
use crate::themes::{self, MAX_CUSTOM_THEMES, THEME_VERSION};

/// v2's color names and the tokens they become. `Transparent` is dropped.
const COLOR_TOKENS: &[(&str, &str)] = &[
    ("Background", "background"),
    ("Card 1", "cardStart"),
    ("Card 2", "cardEnd"),
    ("Progress Bar 1", "progressStart"),
    ("Progress Bar 2", "progressEnd"),
    ("Font", "text"),
    ("Running", "running"),
    ("Footer", "footer"),
    ("Footer Font", "footerText"),
    ("Button", "button"),
    ("Positive Button", "buttonPositive"),
    ("Negative Button", "buttonNegative"),
    ("Shadow", "shadow"),
];

/// A theme to import.
#[derive(Debug, Clone)]
pub(super) struct PlannedTheme {
    /// Its place in `"Theme List"`, from 0.
    pub(super) index: u32,
    /// Checked; `Dark` and `Light` already carry ` (v2)`.
    pub(super) name: String,
    /// Validated and complete.
    pub(super) document: Value,
    /// v2 colors that were not a WPF color and took the built-in value.
    pub(super) repaired_colors: u32,
}

/// What `settings.json` becomes.
#[derive(Debug, Default)]
pub(super) struct PlannedSettings {
    /// Registry settings to write, with valid values.
    pub(super) values: Vec<(&'static SettingDef, Value)>,
    pub(super) skipped: Vec<SkippedSetting>,
    pub(super) themes: Vec<PlannedTheme>,
    pub(super) skipped_themes: Vec<(u32, Option<String>, ThemeSkipReason)>,
    /// The name (as imported) of `"Current Theme"`.
    pub(super) current_theme: Option<String>,
    /// The SGDB key: `Some(Ok)` a key that passes the format check, `Some(Err(()))` one that
    /// does not. `None` when the file has none.
    pub(super) sgdb_key: Option<Result<SecretKey, ()>>,
    /// `"Remote Machine"` holds a password, which stays in `settings.json`.
    pub(super) remote_password_left: bool,
}

/// Parses and maps `settings.json`. Returns the status and, when the format is v2.0.0's, the plan.
pub(super) fn plan(
    bytes: &[u8],
    source: LegacySource,
) -> (SettingsStatus, Option<PlannedSettings>) {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let Ok(root) = serde_json::from_slice::<Value>(bytes) else {
        return (SettingsStatus::Damaged, None);
    };
    let Some(root) = root.as_object() else {
        return (SettingsStatus::Unsupported, None);
    };
    let Some(theme_list) = root.get("Theme List").and_then(Value::as_array) else {
        return (SettingsStatus::Unsupported, None);
    };
    let mut plan = PlannedSettings::default();
    map_values(root, source, &mut plan);
    plan.sgdb_key = match root.get("SteamGridDB API key") {
        Some(Value::String(key)) if !key.trim().is_empty() => {
            Some(SecretKey::sgdb(key).map_err(|_| ()))
        }
        Some(Value::String(_) | Value::Null) | None => None,
        Some(_) => Some(Err(())),
    };
    plan.remote_password_left = root
        .get("Remote Machine")
        .and_then(|remote| remote.get("Password"))
        .and_then(Value::as_str)
        .is_some_and(|password| !password.is_empty());
    map_themes(theme_list, &mut plan);
    plan.current_theme = root
        .get("Current Theme")
        .and_then(|theme| theme.get("Theme Name"))
        .and_then(Value::as_str)
        .and_then(|name| imported_theme_name(name).ok());
    (SettingsStatus::Imported, Some(plan))
}

/// The plain settings: each one that is present and has v2's type.
fn map_values(root: &Map<String, Value>, source: LegacySource, plan: &mut PlannedSettings) {
    let mut boolean = |v2_key: &'static str, def: &'static SettingDef| match root.get(v2_key) {
        None => {}
        Some(Value::Bool(value)) => plan.values.push((def, Value::Bool(*value))),
        Some(_) => plan.skipped.push(SkippedSetting {
            key: v2_key.to_owned(),
            reason: SettingSkipReason::InvalidValue,
        }),
    };
    boolean(
        "Prefer SteamGridDB Image",
        settings::ASSETS_PREFER_SGDB.def(),
    );
    boolean("Performance Mode", settings::UI_REDUCED_MOTION.def());
    boolean("Backup On Exit", settings::DATA_BACKUP_DB_ON_EXIT.def());
    // A choice about this PC: only from the default location on Windows (ADR 0027).
    match source {
        LegacySource::DefaultLocation => {
            boolean("Start with System", settings::STARTUP_LAUNCH_ON_LOGIN.def());
        }
        LegacySource::PickedFolder => {
            if root.contains_key("Start with System") {
                plan.skipped.push(SkippedSetting {
                    key: "Start with System".to_owned(),
                    reason: SettingSkipReason::PickedFolder,
                });
            }
        }
    }
    match root.get("Display Type") {
        None => {}
        Some(value) => match value.as_u64().and_then(layout) {
            Some(layout) => plan
                .values
                .push((settings::UI_LAYOUT.def(), Value::from(layout))),
            None => plan.skipped.push(SkippedSetting {
                key: "Display Type".to_owned(),
                reason: SettingSkipReason::InvalidValue,
            }),
        },
    }
    // Keep the order of the registry, so writes and the summary are stable.
    plan.values
        .sort_by_key(|(def, _)| settings::REGISTRY.iter().position(|d| d.key == def.key));
}

/// v2's `GameDisplay` enum, written as its number.
const fn layout(number: u64) -> Option<&'static str> {
    match number {
        0 => Some("horizontal"),
        1 => Some("vertical"),
        2 => Some("compact"),
        _ => None,
    }
}

/// The name a v2 theme gets: trimmed, and `Dark` and `Light` (in any case) followed by ` (v2)`,
/// so they do not clash with the built-in themes ([ADR 0017]). Then checked like any theme name.
///
/// [ADR 0017]: ../../../../docs/decisions/0017-built-in-dark-and-light-themes.md
pub(super) fn imported_theme_name(name: &str) -> Result<String, ThemeSkipReason> {
    let trimmed = name.trim();
    let renamed = if trimmed.eq_ignore_ascii_case("dark") || trimmed.eq_ignore_ascii_case("light") {
        format!("{trimmed} (v2)")
    } else {
        trimmed.to_owned()
    };
    themes::checked_name(&renamed).map_err(|_| ThemeSkipReason::InvalidName)
}

/// A WPF color as CSS: `#RRGGBB` stays, `#AARRGGBB` becomes `#RRGGBBAA` (WPF puts alpha first, CSS
/// last), and the short forms `#RGB` and `#ARGB` are written out. Upper-case hex digits. `None` for
/// anything else, named colors included.
#[must_use]
pub fn wpf_to_css(text: &str) -> Option<String> {
    let hex = text.trim().strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let hex = hex.to_ascii_uppercase();
    let double = |s: &str| s.chars().flat_map(|c| [c, c]).collect::<String>();
    match hex.len() {
        3 => Some(format!("#{}", double(&hex))),
        4 => Some(format!("#{}{}", double(&hex[1..]), double(&hex[..1]))),
        6 => Some(format!("#{hex}")),
        8 => Some(format!("#{}{}", &hex[2..], &hex[..2])),
        _ => None,
    }
}

/// The themes of `"Theme List"`, each validated: tokens with no v2 color (and v2 colors that are
/// not valid) take the built-in theme of the same color scheme.
fn map_themes(list: &[Value], plan: &mut PlannedSettings) {
    // The cap is checked again against the database when the import writes.
    let most = usize::try_from(MAX_CUSTOM_THEMES).unwrap_or(usize::MAX);
    for (index, theme) in list.iter().enumerate() {
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        if index as usize >= most {
            plan.skipped_themes
                .push((index, None, ThemeSkipReason::TooMany));
            continue;
        }
        let Some(name) = theme.get("Theme Name").and_then(Value::as_str) else {
            plan.skipped_themes
                .push((index, None, ThemeSkipReason::InvalidName));
            continue;
        };
        let name = match imported_theme_name(name) {
            Ok(name) => name,
            Err(reason) => {
                plan.skipped_themes.push((index, None, reason));
                continue;
            }
        };
        let Some(colors) = theme.get("Colors").and_then(Value::as_object) else {
            plan.skipped_themes
                .push((index, Some(name), ThemeSkipReason::NoColors));
            continue;
        };
        let mut mapped = Map::new();
        let mut repaired_colors = 0;
        for (v2_key, token) in COLOR_TOKENS {
            match colors.get(*v2_key) {
                None => {}
                Some(value) => match value.as_str().and_then(wpf_to_css) {
                    Some(css) => {
                        mapped.insert((*token).to_owned(), Value::String(css));
                    }
                    None => repaired_colors += 1,
                },
            }
        }
        let document = serde_json::json!({ "version": THEME_VERSION, "colors": mapped });
        match themes::validate_value(&document) {
            Ok(validated) => plan.themes.push(PlannedTheme {
                index,
                name,
                document: validated.document,
                repaired_colors,
            }),
            // A document of at most 13 short colors always validates.
            Err(_) => plan
                .skipped_themes
                .push((index, Some(name), ThemeSkipReason::NoColors)),
        }
    }
}
