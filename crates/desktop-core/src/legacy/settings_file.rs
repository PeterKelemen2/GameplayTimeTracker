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
//!
//! **Memory.** The file is read once into [`Root`], which keeps only the keys the importer reads,
//! each as a slice of the file. Every other key is skipped while it is read, never kept. A value
//! is built only from a short scalar ([`MAX_VALUE_BYTES`]), and `"Theme List"` stops at
//! [`MAX_THEME_LIST`] entries. So the file costs about its own size, whatever it holds.

use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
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

/// The keys of `settings.json` that the importer reads. Any other key is skipped.
const READ_KEYS: &[&str] = &[
    "Theme List",
    "Current Theme",
    "SteamGridDB API key",
    "Remote Machine",
    "Prefer SteamGridDB Image",
    "Performance Mode",
    "Backup On Exit",
    "Start with System",
    "Display Type",
];

/// The longest JSON text of a value the importer builds a value from. Every value it reads is a
/// boolean, a number, a short key, a theme name or a color.
const MAX_VALUE_BYTES: usize = 4096;

/// The most entries of `"Theme List"`. More makes the file "not the v2.0.0 format". Entries past
/// [`MAX_CUSTOM_THEMES`] are skipped as `too_many`.
const MAX_THEME_LIST: usize = 10_000;

/// The top level of `settings.json`: the keys of [`READ_KEYS`], each as a slice of the file. A
/// key that appears twice keeps its last value, as v2 reads it.
#[derive(Debug, Default)]
struct Root<'a>(BTreeMap<&'static str, &'a RawValue>);

impl<'de: 'a, 'a> Deserialize<'de> for Root<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RootVisitor<'a>(PhantomData<&'a ()>);

        impl<'de: 'a, 'a> Visitor<'de> for RootVisitor<'a> {
            type Value = Root<'a>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Root<'a>, A::Error> {
                let mut root = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    match READ_KEYS.iter().find(|k| **k == key) {
                        Some(key) => {
                            root.insert(*key, map.next_value::<&'de RawValue>()?);
                        }
                        None => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(Root(root))
            }
        }

        deserializer.deserialize_map(RootVisitor(PhantomData))
    }
}

/// The entries of `"Theme List"`, each a slice of the file. Entry [`MAX_THEME_LIST`] + 1 is an
/// error at once.
struct ThemeList<'a>(Vec<&'a RawValue>);

impl<'de: 'a, 'a> Deserialize<'de> for ThemeList<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ListVisitor<'a>(PhantomData<&'a ()>);

        impl<'de: 'a, 'a> Visitor<'de> for ListVisitor<'a> {
            type Value = ThemeList<'a>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "an array of at most {MAX_THEME_LIST} themes")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<ThemeList<'a>, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = seq.next_element::<&'de RawValue>()? {
                    if entries.len() == MAX_THEME_LIST {
                        return Err(de::Error::custom("too many themes"));
                    }
                    entries.push(entry);
                }
                Ok(ThemeList(entries))
            }
        }

        deserializer.deserialize_seq(ListVisitor(PhantomData))
    }
}

/// An entry of `"Theme List"`, and `"Current Theme"`: the two keys the importer reads.
#[derive(Debug, Deserialize)]
struct ThemeEntry<'a> {
    #[serde(rename = "Theme Name", borrow, default)]
    name: Option<&'a RawValue>,
    #[serde(rename = "Colors", borrow, default)]
    colors: Option<&'a RawValue>,
}

/// `"Remote Machine"`: only whether it holds a password is read.
#[derive(Debug, Deserialize)]
struct RemoteMachine<'a> {
    #[serde(rename = "Password", borrow, default)]
    password: Option<&'a RawValue>,
}

/// `"Colors"` of a theme: the v2 colors of [`COLOR_TOKENS`], each a slice of the file. Any other
/// key is skipped. A key that appears twice keeps its last value.
struct Colors<'a>(BTreeMap<&'static str, &'a RawValue>);

impl<'de: 'a, 'a> Deserialize<'de> for Colors<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ColorsVisitor<'a>(PhantomData<&'a ()>);

        impl<'de: 'a, 'a> Visitor<'de> for ColorsVisitor<'a> {
            type Value = Colors<'a>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object of colors")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Colors<'a>, A::Error> {
                let mut colors = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    match COLOR_TOKENS.iter().find(|(v2, _)| *v2 == key) {
                        Some((v2, _)) => {
                            colors.insert(*v2, map.next_value::<&'de RawValue>()?);
                        }
                        None => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(Colors(colors))
            }
        }

        deserializer.deserialize_map(ColorsVisitor(PhantomData))
    }
}

/// The value of a slice when it is a scalar of at most [`MAX_VALUE_BYTES`]. Anything else becomes
/// an empty array: present, and of the wrong type for every key the importer reads.
fn small(raw: &RawValue) -> Value {
    let text = raw.get().trim();
    if text.len() > MAX_VALUE_BYTES || text.starts_with(['[', '{']) {
        return Value::Array(Vec::new());
    }
    serde_json::from_str(text).unwrap_or_else(|_| Value::Array(Vec::new()))
}

/// A slice that holds a JSON object, read as `T`. `None` for anything else (an array is not read
/// as a struct by position).
fn object<'a, T: Deserialize<'a>>(raw: &'a RawValue) -> Option<T> {
    let text = raw.get().trim_start();
    if text.starts_with('{') {
        serde_json::from_str(text).ok()
    } else {
        None
    }
}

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
    // The syntax first, without building anything: a damaged file is not another format.
    let Ok(text) = std::str::from_utf8(bytes) else {
        return (SettingsStatus::Damaged, None);
    };
    if serde_json::from_str::<IgnoredAny>(text).is_err() {
        return (SettingsStatus::Damaged, None);
    }
    let Ok(root) = serde_json::from_str::<Root<'_>>(text) else {
        return (SettingsStatus::Unsupported, None);
    };
    let Some(theme_list) = root
        .0
        .get("Theme List")
        .filter(|raw| raw.get().trim_start().starts_with('['))
        .and_then(|raw| serde_json::from_str::<ThemeList<'_>>(raw.get()).ok())
    else {
        return (SettingsStatus::Unsupported, None);
    };
    let value = |key: &str| root.0.get(key).map(|raw| small(raw));
    let mut plan = PlannedSettings::default();
    map_values(&value, source, &mut plan);
    plan.sgdb_key = match value("SteamGridDB API key") {
        Some(Value::String(key)) if !key.trim().is_empty() => {
            Some(SecretKey::sgdb(&key).map_err(|_| ()))
        }
        Some(Value::String(_) | Value::Null) | None => None,
        Some(_) => Some(Err(())),
    };
    // Only whether a password is there: a non-empty string. It is never read into a value.
    plan.remote_password_left = root
        .0
        .get("Remote Machine")
        .and_then(|raw| object::<RemoteMachine<'_>>(raw))
        .and_then(|remote| remote.password)
        .is_some_and(|password| {
            let text = password.get().trim();
            text.starts_with('"') && text != "\"\""
        });
    map_themes(&theme_list.0, &mut plan);
    plan.current_theme = root
        .0
        .get("Current Theme")
        .and_then(|raw| object::<ThemeEntry<'_>>(raw))
        .and_then(|theme| theme.name)
        .and_then(|name| match small(name) {
            Value::String(name) => imported_theme_name(&name).ok(),
            _ => None,
        });
    (SettingsStatus::Imported, Some(plan))
}

/// The plain settings: each one that is present and has v2's type. `value` gives the value of a
/// key ([`small`]), `None` when the key is not in the file.
fn map_values(
    value: &dyn Fn(&str) -> Option<Value>,
    source: LegacySource,
    plan: &mut PlannedSettings,
) {
    let mut boolean = |v2_key: &'static str, def: &'static SettingDef| match value(v2_key) {
        None => {}
        Some(Value::Bool(value)) => plan.values.push((def, Value::Bool(value))),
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
            if value("Start with System").is_some() {
                plan.skipped.push(SkippedSetting {
                    key: "Start with System".to_owned(),
                    reason: SettingSkipReason::PickedFolder,
                });
            }
        }
    }
    match value("Display Type") {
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
fn map_themes(list: &[&RawValue], plan: &mut PlannedSettings) {
    // The cap is checked again against the database when the import writes.
    let most = usize::try_from(MAX_CUSTOM_THEMES).unwrap_or(usize::MAX);
    for (index, theme) in list.iter().enumerate() {
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        if index as usize >= most {
            plan.skipped_themes
                .push((index, None, ThemeSkipReason::TooMany));
            continue;
        }
        let theme = object::<ThemeEntry<'_>>(theme);
        let Some(Value::String(name)) = theme.as_ref().and_then(|t| t.name).map(small) else {
            plan.skipped_themes
                .push((index, None, ThemeSkipReason::InvalidName));
            continue;
        };
        let name = match imported_theme_name(&name) {
            Ok(name) => name,
            Err(reason) => {
                plan.skipped_themes.push((index, None, reason));
                continue;
            }
        };
        let Some(colors) = theme.and_then(|t| t.colors).and_then(object::<Colors<'_>>) else {
            plan.skipped_themes
                .push((index, Some(name), ThemeSkipReason::NoColors));
            continue;
        };
        let mut mapped = Map::new();
        let mut repaired_colors = 0;
        for (v2_key, token) in COLOR_TOKENS {
            match colors.0.get(*v2_key) {
                None => {}
                Some(raw) => match small(raw).as_str().and_then(wpf_to_css) {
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
