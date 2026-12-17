//! The typed settings registry (docs/architecture/desktop.md § Settings).
//!
//! Each setting declares its key, its scope, its type with its default, and its validation, in one
//! [`SettingDef`]. Values are stored as JSON text:
//!
//! - [`SettingScope::Application`] settings (per machine) in `application_settings`
//! - [`SettingScope::User`] settings (per user) in `user_settings`, keyed by the local user
//!   ([ADR 0008])
//!
//! A key with no row has its default value. A stored value that no longer validates, for example
//! after a manual edit or a downgrade, reads as the default and logs a warning; the row is left as it
//! is. Rows for keys that this version does not know are ignored and kept, so a newer version's
//! settings survive a downgrade.
//!
//! **Secrets never go here.** The SGDB API key, cloud tokens and any other credential go into the
//! OS credential store (`keyring`), never into either settings table: settings are exported to JSON,
//! and the UI reads them all with `settings_get_all`.
//!
//! To add a setting: declare a [`Setting`] constant below and add it to [`REGISTRY`]. The tests check
//! that every constant is registered and that its default fits its Rust type.
//!
//! [ADR 0008]: ../../docs/decisions/0008-single-local-user.md

use std::collections::{BTreeMap, HashMap};
use std::marker::PhantomData;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::SqlitePool;

use crate::db;
use crate::error::{CoreError, CoreResult};
use crate::events::{EventBus, SettingsChanged};
use crate::ids::LocalUserId;

/// Which table a setting lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum SettingScope {
    /// Per machine: `application_settings`.
    Application,
    /// Per local user: `user_settings`.
    User,
}

/// The type of a setting, with its default value and the values it accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    /// A JSON boolean.
    Bool { default: bool },
    /// A JSON integer from `min` to `max`, both included.
    Integer { default: i64, min: i64, max: i64 },
    /// A JSON string, one of `choices`.
    Choice {
        default: &'static str,
        choices: &'static [&'static str],
    },
}

impl SettingKind {
    /// The default value as JSON.
    #[must_use]
    pub fn default_value(&self) -> Value {
        match *self {
            Self::Bool { default } => Value::from(default),
            Self::Integer { default, .. } => Value::from(default),
            Self::Choice { default, .. } => Value::from(default),
        }
    }

    /// Checks a value. The error is a short reason for the user, without the key.
    pub fn validate(&self, value: &Value) -> Result<(), String> {
        match *self {
            Self::Bool { .. } => {
                if value.is_boolean() {
                    Ok(())
                } else {
                    Err("expected true or false".to_owned())
                }
            }
            Self::Integer { min, max, .. } => match value.as_i64() {
                Some(n) if (min..=max).contains(&n) => Ok(()),
                _ => Err(format!("expected a whole number from {min} to {max}")),
            },
            Self::Choice { choices, .. } => match value.as_str() {
                Some(s) if choices.contains(&s) => Ok(()),
                _ => Err(format!("expected one of: {}", choices.join(", "))),
            },
        }
    }
}

/// The declaration of one setting.
#[derive(Debug, PartialEq, Eq)]
pub struct SettingDef {
    pub key: &'static str,
    pub scope: SettingScope,
    pub kind: SettingKind,
}

/// A setting whose value reads as a `T`. Pass one of the constants in this module to
/// [`Settings::get`].
#[derive(Debug)]
pub struct Setting<T> {
    def: &'static SettingDef,
    _type: PhantomData<fn() -> T>,
}

impl<T> Setting<T> {
    const fn new(def: &'static SettingDef) -> Self {
        Self {
            def,
            _type: PhantomData,
        }
    }

    #[must_use]
    pub const fn def(&self) -> &'static SettingDef {
        self.def
    }

    #[must_use]
    pub const fn key(&self) -> &'static str {
        self.def.key
    }
}

impl<T> Clone for Setting<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Setting<T> {}

/// The library layout (`ui.layout`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Horizontal,
    Vertical,
    Compact,
}

const LAYOUT_CHOICES: &[&str] = &["horizontal", "vertical", "compact"];

/// The first day of a week on the stats page (`stats.week_start`, [ADR 0023]).
///
/// [ADR 0023]: ../../docs/decisions/0023-stats-chart-svg-without-a-library.md
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum WeekStart {
    Monday,
    Saturday,
    Sunday,
}

const WEEK_START_CHOICES: &[&str] = &["monday", "saturday", "sunday"];

/// How much of an unknown key a `settings.unknown_key` error repeats, in characters. The key comes
/// from the UI, which may send a megabyte of it.
const MAX_KEY_CHARS_IN_ERRORS: usize = 64;

/// How often the tracker lists the processes, in milliseconds.
pub const TRACKING_POLL_INTERVAL_MS: Setting<u64> = Setting::new(&SettingDef {
    key: "tracking.poll_interval_ms",
    scope: SettingScope::Application,
    kind: SettingKind::Integer {
        default: 2000,
        min: 500,
        max: 60_000,
    },
});

/// How often a running session's `last_activity_at` is written, in seconds.
pub const TRACKING_HEARTBEAT_INTERVAL_S: Setting<u64> = Setting::new(&SettingDef {
    key: "tracking.heartbeat_interval_s",
    scope: SettingScope::Application,
    kind: SettingKind::Integer {
        default: 30,
        min: 5,
        max: 300,
    },
});

/// How long no matching process may be seen before a session ends, in milliseconds. The default
/// is two polls at the default interval.
pub const TRACKING_GRACE_PERIOD_MS: Setting<u64> = Setting::new(&SettingDef {
    key: "tracking.grace_period_ms",
    scope: SettingScope::Application,
    kind: SettingKind::Integer {
        default: 4000,
        min: 0,
        max: 60_000,
    },
});

/// Sessions shorter than this are dropped, in seconds ([ADR 0013]).
///
/// [ADR 0013]: ../../docs/decisions/0013-sessions-written-at-minimum-length.md
pub const TRACKING_MIN_SESSION_S: Setting<u64> = Setting::new(&SettingDef {
    key: "tracking.min_session_s",
    scope: SettingScope::Application,
    kind: SettingKind::Integer {
        default: 10,
        min: 0,
        max: 600,
    },
});

/// Closing the window hides it in the tray instead of quitting.
pub const WINDOW_CLOSE_TO_TRAY: Setting<bool> = Setting::new(&SettingDef {
    key: "window.close_to_tray",
    scope: SettingScope::Application,
    kind: SettingKind::Bool { default: true },
});

/// Start with the window hidden in the tray.
pub const STARTUP_START_MINIMIZED: Setting<bool> = Setting::new(&SettingDef {
    key: "startup.start_minimized",
    scope: SettingScope::Application,
    kind: SettingKind::Bool { default: false },
});

/// Start GTT when the user logs in. The shell applies it to the OS through the autostart plugin.
pub const STARTUP_LAUNCH_ON_LOGIN: Setting<bool> = Setting::new(&SettingDef {
    key: "startup.launch_on_login",
    scope: SettingScope::Application,
    kind: SettingKind::Bool { default: false },
});

/// A database backup on exit, at most once a day ([ADR 0026]). On by default: one copy a day, at
/// most 7 kept, costs little.
///
/// [ADR 0026]: ../../docs/decisions/0026-database-backup.md
pub const DATA_BACKUP_DB_ON_EXIT: Setting<bool> = Setting::new(&SettingDef {
    key: "data.backup_db_on_exit",
    scope: SettingScope::Application,
    kind: SettingKind::Bool { default: true },
});

/// Check GitHub for a new version once at each start ([ADR 0034]). The shell reads it; debug
/// builds never check at start.
///
/// [ADR 0034]: ../../docs/decisions/0034-installers-updater-and-release-workflow.md
pub const UPDATES_CHECK_ON_START: Setting<bool> = Setting::new(&SettingDef {
    key: "updates.check_on_start",
    scope: SettingScope::Application,
    kind: SettingKind::Bool { default: true },
});

/// The library layout.
pub const UI_LAYOUT: Setting<Layout> = Setting::new(&SettingDef {
    key: "ui.layout",
    scope: SettingScope::User,
    kind: SettingKind::Choice {
        default: "horizontal",
        choices: LAYOUT_CHOICES,
    },
});

/// Turn off animations.
pub const UI_REDUCED_MOTION: Setting<bool> = Setting::new(&SettingDef {
    key: "ui.reduced_motion",
    scope: SettingScope::User,
    kind: SettingKind::Bool { default: false },
});

/// Fetch icons and heroes from SteamGridDB first, before the executable's icon and the generated
/// hero (desktop.md § Assets).
pub const ASSETS_PREFER_SGDB: Setting<bool> = Setting::new(&SettingDef {
    key: "assets.prefer_sgdb",
    scope: SettingScope::User,
    kind: SettingKind::Bool { default: true },
});

/// The first day of a week on the stats page.
pub const STATS_WEEK_START: Setting<WeekStart> = Setting::new(&SettingDef {
    key: "stats.week_start",
    scope: SettingScope::User,
    kind: SettingKind::Choice {
        default: "monday",
        choices: WEEK_START_CHOICES,
    },
});

/// Every setting this version knows.
pub const REGISTRY: &[&SettingDef] = &[
    TRACKING_POLL_INTERVAL_MS.def,
    TRACKING_HEARTBEAT_INTERVAL_S.def,
    TRACKING_GRACE_PERIOD_MS.def,
    TRACKING_MIN_SESSION_S.def,
    WINDOW_CLOSE_TO_TRAY.def,
    STARTUP_START_MINIMIZED.def,
    STARTUP_LAUNCH_ON_LOGIN.def,
    DATA_BACKUP_DB_ON_EXIT.def,
    UPDATES_CHECK_ON_START.def,
    UI_LAYOUT.def,
    UI_REDUCED_MOTION.def,
    ASSETS_PREFER_SGDB.def,
    STATS_WEEK_START.def,
];

/// The registered setting with this key.
#[must_use]
pub fn find(key: &str) -> Option<&'static SettingDef> {
    REGISTRY.iter().copied().find(|def| def.key == key)
}

/// The settings service. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Settings {
    pool: SqlitePool,
    local_user_id: LocalUserId,
    events: EventBus,
}

impl Settings {
    pub(crate) const fn new(
        pool: SqlitePool,
        local_user_id: LocalUserId,
        events: EventBus,
    ) -> Self {
        Self {
            pool,
            local_user_id,
            events,
        }
    }

    /// The effective value of a setting: the stored value if it is valid, otherwise the default.
    pub async fn get<T: DeserializeOwned>(&self, setting: Setting<T>) -> CoreResult<T> {
        let def = setting.def;
        let stored = self.stored(def).await?;
        let value = effective(def, stored.as_deref());
        serde_json::from_value(value).map_err(|e| CoreError::Internal {
            detail: format!("setting {} does not fit its Rust type: {e}", def.key),
        })
    }

    /// Every registered setting with its effective value, by key (for `settings_get_all`).
    pub async fn get_all(&self) -> CoreResult<BTreeMap<String, Value>> {
        let app: HashMap<String, String> =
            sqlx::query_as("SELECT key, value FROM application_settings")
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .collect();
        let user: HashMap<String, String> =
            sqlx::query_as("SELECT key, value FROM user_settings WHERE local_user_id = ?1")
                .bind(self.local_user_id)
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .collect();
        Ok(REGISTRY
            .iter()
            .map(|def| {
                let rows = match def.scope {
                    SettingScope::Application => &app,
                    SettingScope::User => &user,
                };
                let stored = rows.get(def.key).map(String::as_str);
                (def.key.to_owned(), effective(def, stored))
            })
            .collect())
    }

    /// Validates and stores a value, then emits `settings-changed` (for `settings_set`).
    ///
    /// # Errors
    ///
    /// - `settings.unknown_key` if no setting has this key. The message and the details hold the
    ///   key cut to its first 64 characters.
    /// - `settings.invalid_value` if the value has the wrong type or is out of range
    pub async fn set(&self, key: &str, value: Value) -> CoreResult<()> {
        let def = find(key).ok_or_else(|| CoreError::UnknownSetting {
            // The key comes from the UI and can be any length: the error repeats only its start.
            key: key.chars().take(MAX_KEY_CHARS_IN_ERRORS).collect(),
        })?;
        def.kind
            .validate(&value)
            .map_err(|reason| CoreError::InvalidSetting {
                key: key.to_owned(),
                reason,
            })?;
        let json = value.to_string();
        let now = db::now();
        match def.scope {
            SettingScope::Application => {
                sqlx::query(
                    "INSERT INTO application_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT (key) DO UPDATE
                     SET value = excluded.value, updated_at = excluded.updated_at",
                )
                .bind(def.key)
                .bind(json)
                .bind(now)
                .execute(&self.pool)
                .await?;
            }
            SettingScope::User => {
                sqlx::query(
                    "INSERT INTO user_settings (local_user_id, key, value, updated_at)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (local_user_id, key) DO UPDATE
                     SET value = excluded.value, updated_at = excluded.updated_at",
                )
                .bind(self.local_user_id)
                .bind(def.key)
                .bind(json)
                .bind(now)
                .execute(&self.pool)
                .await?;
            }
        }
        tracing::info!(key = def.key, "setting changed");
        self.events.emit(SettingsChanged {
            keys: vec![def.key.to_owned()],
        });
        Ok(())
    }

    /// [`set`](Self::set) with a typed value.
    pub async fn set_typed<T: Serialize>(&self, setting: Setting<T>, value: &T) -> CoreResult<()> {
        let value = serde_json::to_value(value).map_err(|e| CoreError::Internal {
            detail: format!("setting {} value does not serialize: {e}", setting.key()),
        })?;
        self.set(setting.key(), value).await
    }

    /// The stored JSON text, if there is a row.
    async fn stored(&self, def: &SettingDef) -> CoreResult<Option<String>> {
        let value = match def.scope {
            SettingScope::Application => {
                sqlx::query_scalar("SELECT value FROM application_settings WHERE key = ?1")
                    .bind(def.key)
                    .fetch_optional(&self.pool)
                    .await?
            }
            SettingScope::User => {
                sqlx::query_scalar(
                    "SELECT value FROM user_settings WHERE local_user_id = ?1 AND key = ?2",
                )
                .bind(self.local_user_id)
                .bind(def.key)
                .fetch_optional(&self.pool)
                .await?
            }
        };
        Ok(value)
    }
}

/// The stored value if it parses and validates, otherwise the default (with a warning).
pub(crate) fn effective(def: &SettingDef, stored: Option<&str>) -> Value {
    let Some(text) = stored else {
        return def.kind.default_value();
    };
    let checked = serde_json::from_str::<Value>(text)
        .map_err(|e| e.to_string())
        .and_then(|value| def.kind.validate(&value).map(|()| value));
    match checked {
        Ok(value) => value,
        Err(reason) => {
            tracing::warn!(key = def.key, %reason, "stored setting is invalid; using the default");
            def.kind.default_value()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;
    use tokio::sync::broadcast::error::TryRecvError;

    use super::*;
    use crate::Core;
    use crate::events::CoreEvent;

    async fn core() -> Core {
        Core::open_temporary().await.expect("open core")
    }

    #[test]
    fn registry_keys_are_unique_and_defaults_are_valid() {
        let mut keys = HashSet::new();
        for def in REGISTRY {
            assert!(keys.insert(def.key), "duplicate key {}", def.key);
            assert_eq!(
                def.kind.validate(&def.kind.default_value()),
                Ok(()),
                "{}",
                def.key
            );
        }
        assert_eq!(
            keys,
            HashSet::from([
                "tracking.poll_interval_ms",
                "tracking.heartbeat_interval_s",
                "tracking.grace_period_ms",
                "tracking.min_session_s",
                "window.close_to_tray",
                "startup.start_minimized",
                "startup.launch_on_login",
                "data.backup_db_on_exit",
                "updates.check_on_start",
                "ui.layout",
                "ui.reduced_motion",
                "assets.prefer_sgdb",
                "stats.week_start",
            ])
        );
    }

    #[test]
    fn the_update_check_at_start_is_an_application_boolean_that_defaults_to_on() {
        let def = find("updates.check_on_start").expect("registered");
        assert_eq!(def.scope, SettingScope::Application);
        assert_eq!(def.kind.default_value(), json!(true));
        assert_eq!(def.kind.validate(&json!(false)), Ok(()));
        for bad in [json!("true"), json!(1), json!(null)] {
            assert!(def.kind.validate(&bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn the_update_check_at_start_can_be_turned_off() {
        let core = core().await;
        let settings = core.settings();
        settings
            .set("updates.check_on_start", json!(false))
            .await
            .expect("set");
        assert_eq!(settings.get(UPDATES_CHECK_ON_START).await.ok(), Some(false));
    }

    #[test]
    fn layout_choices_match_the_layout_enum() {
        for choice in LAYOUT_CHOICES {
            assert!(
                serde_json::from_value::<Layout>(json!(choice)).is_ok(),
                "{choice}"
            );
        }
        for layout in [Layout::Horizontal, Layout::Vertical, Layout::Compact] {
            let value = serde_json::to_value(layout).unwrap_or_default();
            assert_eq!(UI_LAYOUT.def().kind.validate(&value), Ok(()));
        }
    }

    #[test]
    fn week_start_choices_match_the_week_start_enum() {
        for choice in WEEK_START_CHOICES {
            assert!(
                serde_json::from_value::<WeekStart>(json!(choice)).is_ok(),
                "{choice}"
            );
        }
        for start in [WeekStart::Monday, WeekStart::Saturday, WeekStart::Sunday] {
            let value = serde_json::to_value(start).unwrap_or_default();
            assert_eq!(STATS_WEEK_START.def().kind.validate(&value), Ok(()));
        }
        for bad in [json!("tuesday"), json!("Monday"), json!(1), json!(null)] {
            assert!(STATS_WEEK_START.def().kind.validate(&bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn week_start_round_trips_as_a_user_setting() {
        let core = core().await;
        let settings = core.settings();
        settings
            .set_typed(STATS_WEEK_START, &WeekStart::Sunday)
            .await
            .expect("set");
        assert_eq!(
            settings.get(STATS_WEEK_START).await.ok(),
            Some(WeekStart::Sunday)
        );
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM user_settings WHERE key = 'stats.week_start'")
                .fetch_one(core.pool())
                .await
                .expect("query");
        assert_eq!(rows, 1);
    }

    #[tokio::test]
    async fn every_setting_reads_its_default_on_a_new_database() {
        let core = core().await;
        let settings = core.settings();
        assert_eq!(
            settings.get(TRACKING_POLL_INTERVAL_MS).await.ok(),
            Some(2000)
        );
        assert_eq!(
            settings.get(TRACKING_HEARTBEAT_INTERVAL_S).await.ok(),
            Some(30)
        );
        assert_eq!(
            settings.get(TRACKING_GRACE_PERIOD_MS).await.ok(),
            Some(4000)
        );
        assert_eq!(settings.get(TRACKING_MIN_SESSION_S).await.ok(), Some(10));
        assert_eq!(settings.get(WINDOW_CLOSE_TO_TRAY).await.ok(), Some(true));
        assert_eq!(
            settings.get(STARTUP_START_MINIMIZED).await.ok(),
            Some(false)
        );
        assert_eq!(settings.get(UI_LAYOUT).await.ok(), Some(Layout::Horizontal));
        assert_eq!(settings.get(UI_REDUCED_MOTION).await.ok(), Some(false));
        assert_eq!(settings.get(DATA_BACKUP_DB_ON_EXIT).await.ok(), Some(true));
        assert_eq!(settings.get(UPDATES_CHECK_ON_START).await.ok(), Some(true));
        assert_eq!(
            settings.get(STATS_WEEK_START).await.ok(),
            Some(WeekStart::Monday)
        );

        let all = settings.get_all().await.expect("get_all");
        assert_eq!(all.len(), REGISTRY.len());
        for def in REGISTRY {
            assert_eq!(
                all.get(def.key),
                Some(&def.kind.default_value()),
                "{}",
                def.key
            );
        }
    }

    #[tokio::test]
    async fn application_setting_round_trips_through_its_table() {
        let core = core().await;
        let settings = core.settings();
        settings
            .set("tracking.poll_interval_ms", json!(1000))
            .await
            .expect("set");
        assert_eq!(
            settings.get(TRACKING_POLL_INTERVAL_MS).await.ok(),
            Some(1000)
        );
        assert_eq!(
            settings
                .get_all()
                .await
                .expect("get_all")
                .get("tracking.poll_interval_ms"),
            Some(&json!(1000))
        );

        let stored: Option<String> =
            sqlx::query_scalar("SELECT value FROM application_settings WHERE key = ?1")
                .bind("tracking.poll_interval_ms")
                .fetch_optional(core.pool())
                .await
                .expect("query");
        assert_eq!(stored.as_deref(), Some("1000"));
        let user_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM user_settings")
            .fetch_one(core.pool())
            .await
            .expect("query");
        assert_eq!(user_rows, 0);

        // A second write replaces the first.
        settings
            .set_typed(WINDOW_CLOSE_TO_TRAY, &false)
            .await
            .expect("set");
        settings
            .set_typed(WINDOW_CLOSE_TO_TRAY, &true)
            .await
            .expect("set");
        assert_eq!(settings.get(WINDOW_CLOSE_TO_TRAY).await.ok(), Some(true));
    }

    #[tokio::test]
    async fn user_setting_round_trips_through_its_table_keyed_by_the_local_user() {
        let core = core().await;
        let settings = core.settings();
        settings
            .set("ui.layout", json!("compact"))
            .await
            .expect("set");
        settings
            .set("ui.reduced_motion", json!(true))
            .await
            .expect("set");
        assert_eq!(settings.get(UI_LAYOUT).await.ok(), Some(Layout::Compact));
        assert_eq!(settings.get(UI_REDUCED_MOTION).await.ok(), Some(true));

        let rows: Vec<(uuid::Uuid, String, String)> =
            sqlx::query_as("SELECT local_user_id, key, value FROM user_settings ORDER BY key")
                .fetch_all(core.pool())
                .await
                .expect("query");
        let user = core.local_user_id().as_uuid();
        assert_eq!(
            rows,
            vec![
                (user, "ui.layout".to_owned(), "\"compact\"".to_owned()),
                (user, "ui.reduced_motion".to_owned(), "true".to_owned()),
            ]
        );
        let app_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM application_settings")
            .fetch_one(core.pool())
            .await
            .expect("query");
        assert_eq!(app_rows, 0);
    }

    #[tokio::test]
    async fn unknown_key_is_rejected() {
        let core = core().await;
        let error = core
            .settings()
            .set("tracking.nope", json!(1))
            .await
            .expect_err("unknown");
        assert_eq!(error.code(), "settings.unknown_key");
    }

    #[tokio::test]
    async fn an_unknown_key_is_cut_in_the_error() {
        let core = core().await;
        let key = format!("{}{}", "é".repeat(64), "k".repeat(1_000_000));
        let error = core
            .settings()
            .set(&key, json!(1))
            .await
            .expect_err("unknown");
        let payload = crate::error::ErrorPayload::from(&error);
        assert_eq!(payload.code, "settings.unknown_key");
        assert_eq!(payload.details, Some(json!({ "key": "é".repeat(64) })));
        assert!(payload.message.chars().count() < 100, "{}", payload.message);
    }

    #[tokio::test]
    async fn out_of_range_values_are_rejected_and_bounds_are_accepted() {
        let core = core().await;
        let settings = core.settings();
        for bad in [json!(499), json!(60_001), json!(-1)] {
            let error = settings
                .set("tracking.poll_interval_ms", bad)
                .await
                .expect_err("range");
            assert_eq!(error.code(), "settings.invalid_value");
        }
        settings
            .set("tracking.poll_interval_ms", json!(500))
            .await
            .expect("min");
        settings
            .set("tracking.poll_interval_ms", json!(60_000))
            .await
            .expect("max");
        settings
            .set("tracking.min_session_s", json!(0))
            .await
            .expect("zero");
        assert_eq!(
            settings.get(TRACKING_POLL_INTERVAL_MS).await.ok(),
            Some(60_000)
        );
    }

    #[tokio::test]
    async fn values_of_the_wrong_type_are_rejected() {
        let core = core().await;
        let settings = core.settings();
        let cases = [
            ("tracking.poll_interval_ms", json!("2000")),
            ("tracking.poll_interval_ms", json!(2000.5)),
            ("tracking.poll_interval_ms", json!(null)),
            ("window.close_to_tray", json!(1)),
            ("window.close_to_tray", json!("true")),
            ("ui.layout", json!("diagonal")),
            ("ui.layout", json!(true)),
            ("ui.layout", json!(["horizontal"])),
        ];
        for (key, value) in cases {
            let error = settings
                .set(key, value.clone())
                .await
                .expect_err("wrong type");
            assert_eq!(error.code(), "settings.invalid_value", "{key} = {value}");
        }
        let rows: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM application_settings) + (SELECT count(*) FROM user_settings)",
        )
        .fetch_one(core.pool())
        .await
        .expect("query");
        assert_eq!(rows, 0, "a rejected value must not be written");
    }

    #[tokio::test]
    async fn invalid_stored_value_reads_as_the_default() {
        let core = core().await;
        // As a manual edit or an older/newer version could leave them.
        sqlx::query("INSERT INTO application_settings (key, value) VALUES (?1, ?2), (?3, ?4)")
            .bind("tracking.poll_interval_ms")
            .bind("10")
            .bind("window.close_to_tray")
            .bind("\"yes\"")
            .execute(core.pool())
            .await
            .expect("insert");
        sqlx::query("INSERT INTO user_settings (local_user_id, key, value) VALUES (?1, ?2, ?3)")
            .bind(core.local_user_id())
            .bind("ui.layout")
            .bind("\"diagonal\"")
            .execute(core.pool())
            .await
            .expect("insert");

        let settings = core.settings();
        assert_eq!(
            settings.get(TRACKING_POLL_INTERVAL_MS).await.ok(),
            Some(2000)
        );
        assert_eq!(settings.get(WINDOW_CLOSE_TO_TRAY).await.ok(), Some(true));
        assert_eq!(settings.get(UI_LAYOUT).await.ok(), Some(Layout::Horizontal));
        let all = settings.get_all().await.expect("get_all");
        assert_eq!(all.get("tracking.poll_interval_ms"), Some(&json!(2000)));
        assert_eq!(all.get("ui.layout"), Some(&json!("horizontal")));
    }

    #[tokio::test]
    async fn unknown_stored_keys_are_ignored_and_kept() {
        let core = core().await;
        sqlx::query("INSERT INTO application_settings (key, value) VALUES ('from.newer', '1')")
            .execute(core.pool())
            .await
            .expect("insert");
        let all = core.settings().get_all().await.expect("get_all");
        assert!(!all.contains_key("from.newer"));
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM application_settings")
            .fetch_one(core.pool())
            .await
            .expect("query");
        assert_eq!(kept, 1);
    }

    #[tokio::test]
    async fn set_emits_settings_changed_and_a_rejected_set_emits_nothing() {
        let core = core().await;
        let mut events = core.events().subscribe();
        core.settings()
            .set("ui.layout", json!("vertical"))
            .await
            .expect("set");
        assert_eq!(
            events.try_recv().ok(),
            Some(CoreEvent::SettingsChanged(SettingsChanged {
                keys: vec!["ui.layout".into()]
            }))
        );
        let _ = core.settings().set("ui.layout", json!("diagonal")).await;
        let _ = core.settings().set("nope", json!(1)).await;
        assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    }
}
