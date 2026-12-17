//! The export format, version 1 ([ADR 0024]): the records of each array, as serde types.
//!
//! Each record refuses unknown fields, so a field this version does not know (a `confirmed_hash`,
//! an `icon_path`, a secret) makes the whole file invalid instead of being dropped. The
//! [`record!`] macro also gives each record its field list and a check of one field alone
//! ([`Record`]), so that an error can name the field that failed without repeating its value.
//!
//! [ADR 0024]: ../../../../docs/decisions/0024-export-format-and-import-safety-in-m3.md

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use serde_json::value::RawValue;
use uuid::Uuid;

use crate::model::{LaunchKind, MatcherKind, SessionSource, Timestamp, Visibility};

/// The `format` of every export file.
pub const FORMAT: &str = "gtt-export";

/// The newest format version this build reads and the one it writes.
pub const VERSION: u64 = 1;

/// A UUID in the one spelling the format allows: lower-case, hyphenated
/// (`01890a5d-ac96-774b-bcce-b302099a8057`). Braces, upper case, a URN or the simple form are
/// refused, so every ID has exactly one text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Id(pub(crate) Uuid);

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0.hyphenated())
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        match Uuid::try_parse(&text) {
            Ok(uuid) if uuid.hyphenated().to_string() == text => Ok(Self(uuid)),
            _ => Err(de::Error::custom(
                "not a UUID in lower-case hyphenated form",
            )),
        }
    }
}

/// A record of one array: its field names, and a check of one field's JSON text alone.
pub(crate) trait Record: Sized {
    /// The fields, in file order.
    const FIELDS: &'static [&'static str];

    /// Whether `raw` (the JSON text of the field's value) parses as the field's type. `false`
    /// for a name that is not a field.
    fn field_parses(field: &str, raw: &str) -> bool;
}

/// Declares a record: the struct (serde, unknown fields refused) and its [`Record`] impl.
macro_rules! record {
    (
        $(#[$meta:meta])*
        $name:ident { $($(#[$field_meta:meta])* $field:ident : $ty:ty),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub(crate) struct $name {
            $($(#[$field_meta])* pub(crate) $field: $ty),+
        }

        impl Record for $name {
            const FIELDS: &'static [&'static str] = &[$(stringify!($field)),+];

            fn field_parses(field: &str, raw: &str) -> bool {
                match field {
                    $(stringify!($field) => serde_json::from_str::<$ty>(raw).is_ok(),)+
                    _ => false,
                }
            }
        }
    };
}

record!(
    /// An entry of `games`.
    GameV1 {
        id: Id,
        name: String,
        sgdb_id: Option<i64>,
        imported_seconds: i64,
        legacy_key: Option<Id>,
        is_deleted: bool,
        created_at: Timestamp,
        updated_at: Option<Timestamp>,
    }
);

record!(
    /// An entry of `launch_configs`.
    LaunchConfigV1 {
        id: Id,
        game_id: Id,
        name: String,
        kind: LaunchKind,
        target: String,
        launch_arguments: Option<String>,
        working_directory: Option<String>,
        is_default: bool,
        created_at: Timestamp,
        updated_at: Option<Timestamp>,
    }
);

record!(
    /// An entry of `processes`: a process matcher.
    ProcessV1 {
        id: Id,
        game_id: Id,
        match_kind: MatcherKind,
        value: String,
    }
);

record!(
    /// An entry of `sessions`. Only ended sessions are exported.
    SessionV1 {
        id: Id,
        game_id: Id,
        started_at: Timestamp,
        ended_at: Timestamp,
        source: SessionSource,
        visibility: Visibility,
        created_at: Timestamp,
        updated_at: Option<Timestamp>,
    }
);

record!(
    /// An entry of `themes`: a custom theme. The document stays text until the theme validator
    /// reads it, with its own size limit.
    ThemeV1 {
        id: Id,
        name: String,
        document: Box<RawValue>,
        created_at: Timestamp,
        updated_at: Option<Timestamp>,
    }
);

/// The top-level fields, in file order.
pub(crate) const TOP_FIELDS: &[&str] = &[
    "format",
    "version",
    "exported_at",
    "app_version",
    "games",
    "launch_configs",
    "processes",
    "sessions",
    "backup_configs",
    "themes",
    "settings",
];

/// A version 1 file as the reader sees it first: the top level checked, each entry still text.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawFileV1<'a> {
    pub(crate) format: String,
    pub(crate) version: u64,
    pub(crate) exported_at: Timestamp,
    pub(crate) app_version: String,
    #[serde(borrow)]
    pub(crate) games: Vec<&'a RawValue>,
    #[serde(borrow)]
    pub(crate) launch_configs: Vec<&'a RawValue>,
    #[serde(borrow)]
    pub(crate) processes: Vec<&'a RawValue>,
    #[serde(borrow)]
    pub(crate) sessions: Vec<&'a RawValue>,
    #[serde(borrow)]
    pub(crate) backup_configs: Vec<&'a RawValue>,
    #[serde(borrow)]
    pub(crate) themes: Vec<&'a RawValue>,
    pub(crate) settings: Settings,
}

/// Whether `raw` parses as the type of the top-level field `field`.
pub(crate) fn top_field_parses(field: &str, raw: &str) -> bool {
    match field {
        "format" | "app_version" => serde_json::from_str::<String>(raw).is_ok(),
        "version" => serde_json::from_str::<u64>(raw).is_ok(),
        "exported_at" => serde_json::from_str::<Timestamp>(raw).is_ok(),
        "games" | "launch_configs" | "processes" | "sessions" | "backup_configs" | "themes" => {
            serde_json::from_str::<Vec<&RawValue>>(raw).is_ok()
        }
        "settings" => serde_json::from_str::<Settings>(raw).is_ok(),
        _ => false,
    }
}

/// The first look at a file: only `format` and `version`, every other field skipped without
/// being kept. It decides which version's reader runs.
#[derive(Debug, Deserialize)]
pub(crate) struct Header {
    #[serde(default)]
    pub(crate) format: Option<Value>,
    #[serde(default)]
    pub(crate) version: Option<Value>,
}

/// The `settings` object: setting key to JSON value, in file order. A key that appears twice
/// is refused (a plain map would keep the last one without a word).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Settings(pub(crate) Vec<(String, Value)>);

impl Serialize for Settings {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(k, v)| (k, v)))
    }
}

impl<'de> Deserialize<'de> for Settings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SettingsVisitor;

        impl<'de> Visitor<'de> for SettingsVisitor {
            type Value = Settings;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object of settings")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Settings, A::Error> {
                let mut seen = std::collections::HashSet::new();
                let mut entries = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, Value>()? {
                    if !seen.insert(key.clone()) {
                        return Err(de::Error::custom("a setting key appears twice"));
                    }
                    entries.push((key, value));
                }
                Ok(Settings(entries))
            }
        }

        deserializer.deserialize_map(SettingsVisitor)
    }
}

/// A version 1 file as the export writes it.
#[derive(Debug, Serialize)]
pub(crate) struct FileV1 {
    pub(crate) format: &'static str,
    pub(crate) version: u64,
    pub(crate) exported_at: Timestamp,
    pub(crate) app_version: String,
    pub(crate) games: Vec<GameV1>,
    pub(crate) launch_configs: Vec<LaunchConfigV1>,
    pub(crate) processes: Vec<ProcessV1>,
    pub(crate) sessions: Vec<SessionV1>,
    /// Always empty in version 1 ([ADR 0024]).
    ///
    /// [ADR 0024]: ../../../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
    pub(crate) backup_configs: Vec<Value>,
    pub(crate) themes: Vec<ThemeV1>,
    pub(crate) settings: BTreeMap<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_have_one_spelling() {
        let canonical = "01890a5d-ac96-774b-bcce-b302099a8057";
        let id: Id = serde_json::from_str(&format!("\"{canonical}\"")).expect("canonical");
        assert_eq!(
            serde_json::to_string(&id).unwrap_or_default(),
            format!("\"{canonical}\"")
        );
        for other in [
            "01890A5D-AC96-774B-BCCE-B302099A8057",
            "01890a5dac96774bbcceb302099a8057",
            "{01890a5d-ac96-774b-bcce-b302099a8057}",
            "urn:uuid:01890a5d-ac96-774b-bcce-b302099a8057",
            " 01890a5d-ac96-774b-bcce-b302099a8057",
            "",
            "not a uuid",
        ] {
            assert!(
                serde_json::from_str::<Id>(&format!("\"{other}\"")).is_err(),
                "{other}"
            );
        }
        assert!(serde_json::from_str::<Id>("123").is_err());
    }

    #[test]
    fn a_record_knows_its_fields_and_checks_each_alone() {
        assert_eq!(ProcessV1::FIELDS, ["id", "game_id", "match_kind", "value"]);
        assert!(ProcessV1::field_parses("match_kind", "\"exe_name\""));
        assert!(!ProcessV1::field_parses("match_kind", "\"regex\""));
        assert!(!ProcessV1::field_parses("confirmed_hash", "null"));
        assert!(GameV1::field_parses("sgdb_id", "null"));
        assert!(!GameV1::field_parses("imported_seconds", "null"));
    }

    #[test]
    fn records_refuse_unknown_fields() {
        let text = r#"{"id":"01890a5d-ac96-774b-bcce-b302099a8057",
                       "game_id":"01890a5d-ac96-774b-bcce-b302099a8057",
                       "match_kind":"exe_name","value":"a.exe","extra":1}"#;
        assert!(serde_json::from_str::<ProcessV1>(text).is_err());
    }

    #[test]
    fn settings_refuse_a_key_twice_and_keep_the_order() {
        let settings: Settings = serde_json::from_str(r#"{"b":1,"a":true}"#).expect("settings");
        assert_eq!(
            settings.0,
            vec![
                ("b".to_owned(), Value::from(1)),
                ("a".to_owned(), Value::from(true))
            ]
        );
        assert!(serde_json::from_str::<Settings>(r#"{"a":1,"a":2}"#).is_err());
        assert!(serde_json::from_str::<Settings>("[]").is_err());
    }
}
