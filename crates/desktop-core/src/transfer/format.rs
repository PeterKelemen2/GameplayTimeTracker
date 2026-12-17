//! The export format, versions 1 ([ADR 0024]) and 2 ([ADR 0031]): the records of each array, as
//! serde types. Version 2 is version 1 plus the entries of `backup_configs`.
//!
//! Each record refuses unknown fields, so a field this version does not know (a `confirmed_hash`,
//! an `icon_path`, a secret) makes the whole file invalid instead of being dropped. The
//! [`record!`] macro also gives each record its field list and a check of one field alone
//! ([`Record`]), so that an error can name the field that failed without repeating its value.
//!
//! [ADR 0024]: ../../../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
//! [ADR 0031]: ../../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use serde_json::value::RawValue;
use uuid::Uuid;

use super::check::{
    MAX_GAMES, MAX_LAUNCH_CONFIGS, MAX_PROCESSES, MAX_SESSIONS, MAX_SETTING_KEYS, MAX_THEMES,
};
use crate::backups::{KeepRule, MAX_GLOBS};
use crate::model::{LaunchKind, MatcherKind, SessionSource, Timestamp, Visibility};

/// The `format` of every export file.
pub const FORMAT: &str = "gtt-export";

/// The newest format version this build reads and the one it writes.
pub const VERSION: u64 = 2;

/// The most entries of `backup_configs` in a version 2 file: one for each game at most.
pub(crate) const MAX_BACKUP_CONFIGS: usize = MAX_GAMES;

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

record!(
    /// An entry of `backup_configs` (version 2): a game's save backup config, the columns of
    /// `game_backup_config`. A glob list stops at entry [`MAX_GLOBS`] + 1, so a long list costs
    /// no more than that.
    BackupConfigV2 {
        game_id: Id,
        save_path: String,
        include_globs: Option<Globs>,
        exclude_globs: Option<Globs>,
        auto_enabled: bool,
        min_session_minutes: i64,
        auto_keep_last: Option<i64>,
        auto_keep_days: Option<i64>,
        auto_keep_rule: KeepRule,
        manual_keep_last: Option<i64>,
        manual_keep_days: Option<i64>,
        manual_keep_rule: KeepRule,
        created_at: Timestamp,
        updated_at: Option<Timestamp>,
    }
);

/// A glob list of a backup config: at most [`MAX_GLOBS`] strings. Entry `MAX_GLOBS + 1` is an
/// error at once.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Globs(pub(crate) Vec<String>);

impl Serialize for Globs {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Globs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct GlobsVisitor;

        impl<'de> Visitor<'de> for GlobsVisitor {
            type Value = Globs;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "an array of at most {MAX_GLOBS} strings")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Globs, A::Error> {
                let mut globs = Vec::new();
                while let Some(glob) = seq.next_element::<String>()? {
                    if globs.len() == MAX_GLOBS {
                        return Err(de::Error::custom("too many globs"));
                    }
                    globs.push(glob);
                }
                Ok(Globs(globs))
            }
        }

        deserializer.deserialize_seq(GlobsVisitor)
    }
}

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

/// A file as the reader sees it first: the top level checked, each entry still text. Each array
/// stops at its cap ([`Entries`]). `BACKUP_MAX` is the cap of `backup_configs`: 0 for version 1,
/// where it must be empty, and [`MAX_BACKUP_CONFIGS`] for version 2. Versions 1 and 2 have the
/// same top-level fields.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawFile<'a, const BACKUP_MAX: usize> {
    pub(crate) format: String,
    pub(crate) version: u64,
    pub(crate) exported_at: Timestamp,
    pub(crate) app_version: String,
    #[serde(borrow)]
    pub(crate) games: Entries<'a, MAX_GAMES>,
    #[serde(borrow)]
    pub(crate) launch_configs: Entries<'a, MAX_LAUNCH_CONFIGS>,
    #[serde(borrow)]
    pub(crate) processes: Entries<'a, MAX_PROCESSES>,
    #[serde(borrow)]
    pub(crate) sessions: Entries<'a, MAX_SESSIONS>,
    #[serde(borrow)]
    pub(crate) backup_configs: Entries<'a, BACKUP_MAX>,
    #[serde(borrow)]
    pub(crate) themes: Entries<'a, MAX_THEMES>,
    #[serde(borrow)]
    pub(crate) settings: Settings<'a>,
}

/// The entries of a top-level array, each still text (a slice of the file). Entry `MAX + 1` is an
/// error at once, so a long array costs at most `MAX` slices, whatever the file size.
#[derive(Debug, Default)]
pub(crate) struct Entries<'a, const MAX: usize>(pub(crate) Vec<&'a RawValue>);

impl<'de: 'a, 'a, const MAX: usize> Deserialize<'de> for Entries<'a, MAX> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EntriesVisitor<'a, const MAX: usize>(PhantomData<&'a ()>);

        impl<'de: 'a, 'a, const MAX: usize> Visitor<'de> for EntriesVisitor<'a, MAX> {
            type Value = Entries<'a, MAX>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "an array of at most {MAX} entries")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = seq.next_element::<&'de RawValue>()? {
                    if entries.len() == MAX {
                        return Err(de::Error::custom("too many entries"));
                    }
                    entries.push(entry);
                }
                Ok(Entries(entries))
            }
        }

        deserializer.deserialize_seq(EntriesVisitor(PhantomData))
    }
}

/// Whether the JSON array or object `raw` has more than `max` entries. Counts without keeping
/// anything, and stops at entry `max + 1`. `false` for anything else, or for text that is not
/// JSON before entry `max + 1`.
pub(crate) fn has_more_than(raw: &[u8], max: usize) -> bool {
    struct Counter<'c> {
        count: &'c Cell<usize>,
        max: usize,
    }

    impl Counter<'_> {
        fn one_more<E: de::Error>(&self) -> Result<(), E> {
            self.count.set(self.count.get() + 1);
            if self.count.get() > self.max {
                Err(E::custom("over the cap"))
            } else {
                Ok(())
            }
        }
    }

    impl<'de> Visitor<'de> for Counter<'_> {
        type Value = ();

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an array or an object")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {
                self.one_more()?;
            }
            Ok(())
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {
                self.one_more()?;
            }
            Ok(())
        }
    }

    let count = Cell::new(0);
    let mut deserializer = serde_json::Deserializer::from_slice(raw);
    // The error is the point: it stops the count. Only the count is looked at.
    let _ = de::Deserializer::deserialize_any(&mut deserializer, Counter { count: &count, max });
    count.get() > max
}

/// Whether `raw` parses as the type of the top-level field `field`. The counts are checked
/// before this ([`has_more_than`]), so a long array costs no more than its cap here.
pub(crate) fn top_field_parses(field: &str, raw: &str) -> bool {
    match field {
        "format" | "app_version" => serde_json::from_str::<String>(raw).is_ok(),
        "version" => serde_json::from_str::<u64>(raw).is_ok(),
        "exported_at" => serde_json::from_str::<Timestamp>(raw).is_ok(),
        "games" | "launch_configs" | "processes" | "sessions" | "backup_configs" | "themes" => {
            serde_json::from_str::<Vec<&RawValue>>(raw).is_ok()
        }
        "settings" => serde_json::from_str::<Settings<'_>>(raw).is_ok(),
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

/// The `settings` object: setting key to the JSON text of its value, in file order. A key that
/// appears twice is refused (a plain map would keep the last one without a word), and so is key
/// [`MAX_SETTING_KEYS`] + 1. A value stays text: the check builds a value only for a registry key,
/// after its size and kind are checked.
#[derive(Debug, Default)]
pub(crate) struct Settings<'a>(pub(crate) Vec<(String, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for Settings<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SettingsVisitor<'a>(PhantomData<&'a ()>);

        impl<'de: 'a, 'a> Visitor<'de> for SettingsVisitor<'a> {
            type Value = Settings<'a>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object of settings")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Settings<'a>, A::Error> {
                let mut seen = std::collections::HashSet::new();
                let mut entries = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, &'de RawValue>()? {
                    if entries.len() == MAX_SETTING_KEYS {
                        return Err(de::Error::custom("too many setting keys"));
                    }
                    if !seen.insert(key.clone()) {
                        return Err(de::Error::custom("a setting key appears twice"));
                    }
                    entries.push((key, value));
                }
                Ok(Settings(entries))
            }
        }

        deserializer.deserialize_map(SettingsVisitor(PhantomData))
    }
}

/// A version 2 file as the export writes it.
#[derive(Debug, Serialize)]
pub(crate) struct FileV2 {
    pub(crate) format: &'static str,
    pub(crate) version: u64,
    pub(crate) exported_at: Timestamp,
    pub(crate) app_version: String,
    pub(crate) games: Vec<GameV1>,
    pub(crate) launch_configs: Vec<LaunchConfigV1>,
    pub(crate) processes: Vec<ProcessV1>,
    pub(crate) sessions: Vec<SessionV1>,
    pub(crate) backup_configs: Vec<BackupConfigV2>,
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
    fn a_glob_list_stops_at_its_cap() {
        let at_cap = serde_json::to_string(&vec!["*.sav"; MAX_GLOBS]).unwrap_or_default();
        assert_eq!(
            serde_json::from_str::<Globs>(&at_cap)
                .map(|g| g.0.len())
                .ok(),
            Some(MAX_GLOBS)
        );
        let over = serde_json::to_string(&vec!["*.sav"; MAX_GLOBS + 1]).unwrap_or_default();
        assert!(serde_json::from_str::<Globs>(&over).is_err());
        assert!(serde_json::from_str::<Globs>("[1]").is_err());
        assert!(BackupConfigV2::field_parses("include_globs", "null"));
        assert!(!BackupConfigV2::field_parses("auto_keep_rule", "\"xor\""));
    }

    #[test]
    fn settings_refuse_a_key_twice_and_keep_the_order() {
        let settings: Settings<'_> = serde_json::from_str(r#"{"b":1,"a":true}"#).expect("settings");
        let entries: Vec<_> = settings
            .0
            .iter()
            .map(|(k, v)| (k.as_str(), v.get()))
            .collect();
        assert_eq!(entries, vec![("b", "1"), ("a", "true")]);
        assert!(serde_json::from_str::<Settings<'_>>(r#"{"a":1,"a":2}"#).is_err());
        assert!(serde_json::from_str::<Settings<'_>>("[]").is_err());
    }

    #[test]
    fn an_array_stops_at_its_cap() {
        assert_eq!(
            serde_json::from_str::<Entries<'_, 2>>("[1, {}]")
                .expect("at the cap")
                .0
                .len(),
            2
        );
        assert!(serde_json::from_str::<Entries<'_, 2>>("[1, {}, 3]").is_err());
        assert!(serde_json::from_str::<Entries<'_, 0>>("[]").is_ok());
        assert!(serde_json::from_str::<Entries<'_, 0>>("[0]").is_err());
        assert!(serde_json::from_str::<Entries<'_, 2>>("{}").is_err());
    }

    #[test]
    fn entries_are_counted_up_to_one_past_the_cap() {
        assert!(!has_more_than(b"[1,2]", 2));
        assert!(has_more_than(b"[1,2,3]", 2));
        assert!(has_more_than(br#"{"a":1,"b":[],"c":{}}"#, 2));
        assert!(!has_more_than(br#"{"a":1}"#, 2));
        // Damaged after the cap: still over it.
        assert!(has_more_than(b"[1,2,3,", 2));
        assert!(!has_more_than(b"\"text\"", 0));
        assert!(!has_more_than(b"", 0));
    }
}
