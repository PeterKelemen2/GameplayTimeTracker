//! The writes of an import, inside one transaction ([ADR 0027]), and the internal state keys.
//!
//! **Overlaps.** The imported session always belongs to a game that this import creates, and a new
//! game has no sessions, so it cannot overlap one. A session whose id exists already (the same
//! file imported into a database that kept the session of a game it no longer has) is not created;
//! its length goes into `imported_seconds`, so the game's total is still `TotalPlay`.
//!
//! [ADR 0027]: ../../../../docs/decisions/0027-v2-importer-in-m3.md

use std::collections::HashMap;

use serde_json::Value;
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::data::PlannedGame;
use super::settings_file::PlannedSettings;
use super::{
    Duplicates, IMPORTED_AT_KEY, ImportedGame, LegacySkippedEntry, NoSessionReason, SkippedTheme,
    ThemeSkipReason,
};
use crate::error::CoreResult;
use crate::games::legacy_import::{self, LegacyGame};
use crate::ids::{LocalUserId, SessionId, ThemeProfileId};
use crate::model::{LaunchKind, SessionSource, Timestamp, Visibility};
use crate::settings::{SettingDef, SettingScope};
use crate::themes::{self, NotInserted};

/// What [`write`] wrote.
#[derive(Debug, Default)]
pub(super) struct Written {
    pub(super) games: Vec<ImportedGame>,
    /// Entries skipped as duplicates.
    pub(super) skipped: Vec<LegacySkippedEntry>,
    pub(super) save_paths_deferred: u32,
    pub(super) settings_imported: Vec<String>,
    pub(super) themes_imported: Vec<String>,
    pub(super) themes_skipped: Vec<SkippedTheme>,
    pub(super) theme_colors_repaired: u32,
    pub(super) pinned_theme: Option<ThemeProfileId>,
    /// The pin changed, so `theme-changed` is due.
    pub(super) pin_changed: bool,
}

/// Writes the games, the themes, the settings and `legacy.imported_at`. The caller holds the
/// transaction.
pub(super) async fn write(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    games: &[PlannedGame],
    settings: Option<&PlannedSettings>,
    now: Timestamp,
) -> CoreResult<Written> {
    let mut written = Written::default();
    let mut duplicates = Duplicates::default();
    for game in games {
        if let Some(reason) = duplicates.reason(conn, game).await? {
            written.skipped.push(LegacySkippedEntry {
                index: game.index,
                name: Some(game.name.clone()),
                reason,
            });
            continue;
        }
        written.games.push(write_game(conn, user, game, now).await?);
        written.save_paths_deferred += u32::from(game.has_save_path);
    }
    if let Some(settings) = settings {
        write_themes(conn, user, settings, &mut written).await?;
        for (def, value) in &settings.values {
            write_setting(conn, user, def, value, now).await?;
            written.settings_imported.push(def.key.to_owned());
        }
    }
    write_time(conn, IMPORTED_AT_KEY, now).await?;
    Ok(written)
}

async fn write_game(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    game: &PlannedGame,
    now: Timestamp,
) -> CoreResult<ImportedGame> {
    let mut session = game.session;
    let mut no_session = game.no_session;
    let mut imported_seconds = game.imported_seconds;
    if let Some(planned) = session
        && session_exists(conn, planned.id).await?
    {
        session = None;
        no_session = Some(NoSessionReason::Exists);
        imported_seconds = game.total_seconds;
    }
    let id = legacy_import::insert(
        conn,
        user,
        &LegacyGame {
            name: &game.name,
            legacy_key: game.legacy_key,
            imported_seconds,
            launch_config: game.launch_config.as_ref(),
            exe_name: game.exe_name.as_deref(),
        },
        now,
    )
    .await?;
    if let Some(planned) = session {
        sqlx::query(
            "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at,
                                       last_activity_at, source, visibility, created_at,
                                       updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7, ?8, ?8)",
        )
        .bind(SessionId::from_uuid(planned.id))
        .bind(id)
        .bind(user)
        .bind(planned.started_at)
        .bind(planned.ended_at)
        .bind(SessionSource::Imported)
        .bind(Visibility::Public)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }
    Ok(ImportedGame {
        id,
        name: game.name.clone(),
        total_seconds: game.total_seconds,
        session: session.is_some(),
        no_session,
        launch_config: game.launch_config.is_some(),
        path_issue: game.path_issue,
        matcher: game.exe_name.is_some(),
    })
}

async fn write_themes(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    settings: &PlannedSettings,
    written: &mut Written,
) -> CoreResult<()> {
    let mut imported: HashMap<String, ThemeProfileId> = HashMap::new();
    for theme in &settings.themes {
        match themes::insert_imported_in(conn, user, &theme.name, &theme.document).await? {
            Ok(id) => {
                imported.insert(theme.name.to_lowercase(), id);
                written.themes_imported.push(theme.name.clone());
                written.theme_colors_repaired += theme.repaired_colors;
            }
            Err(not_inserted) => written.themes_skipped.push(SkippedTheme {
                index: theme.index,
                name: Some(theme.name.clone()),
                reason: match not_inserted {
                    NotInserted::NameTaken => ThemeSkipReason::NameTaken,
                    NotInserted::Cap => ThemeSkipReason::TooMany,
                },
            }),
        }
    }
    written
        .themes_skipped
        .extend(
            settings
                .skipped_themes
                .iter()
                .map(|(index, name, reason)| SkippedTheme {
                    index: *index,
                    name: name.clone(),
                    reason: *reason,
                }),
        );
    written.themes_skipped.sort_by_key(|theme| theme.index);
    // `Current Theme` pins only a theme this import created: an existing theme of that name may
    // be the user's own.
    if let Some(id) = settings
        .current_theme
        .as_ref()
        .and_then(|name| imported.get(&name.to_lowercase()))
    {
        written.pin_changed = themes::pin_in(conn, user, *id).await?;
        written.pinned_theme = Some(*id);
    }
    Ok(())
}

/// Writes a registry setting whose value is valid, as `settings_set` does.
async fn write_setting(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    def: &SettingDef,
    value: &Value,
    now: Timestamp,
) -> CoreResult<()> {
    let json = value.to_string();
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
            .execute(conn)
            .await?;
        }
        SettingScope::User => {
            sqlx::query(
                "INSERT INTO user_settings (local_user_id, key, value, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (local_user_id, key) DO UPDATE
                 SET value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(user)
            .bind(def.key)
            .bind(json)
            .bind(now)
            .execute(conn)
            .await?;
        }
    }
    Ok(())
}

/// Whether any game, a deleted one too, has this `legacy_key`. The column is unique, so a deleted
/// game blocks the key as well.
pub(super) async fn legacy_key_exists(conn: &mut SqliteConnection, key: Uuid) -> CoreResult<bool> {
    let found: Option<i64> = sqlx::query_scalar("SELECT 1 FROM game WHERE legacy_key = ?1")
        .bind(key)
        .fetch_optional(conn)
        .await?;
    Ok(found.is_some())
}

/// Whether a game that is not deleted has an executable launch config with this target key: the
/// check of `games_add_via_picker`.
pub(super) async fn target_exists(conn: &mut SqliteConnection, key: &str) -> CoreResult<bool> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM game_launch_config AS c
         JOIN game AS g ON g.id = c.game_id
         WHERE c.target_key = ?1 AND c.kind = ?2 AND g.is_deleted = 0
         LIMIT 1",
    )
    .bind(key)
    .bind(LaunchKind::Executable)
    .fetch_optional(conn)
    .await?;
    Ok(found.is_some())
}

async fn session_exists(conn: &mut SqliteConnection, id: Uuid) -> CoreResult<bool> {
    let found: Option<i64> = sqlx::query_scalar("SELECT 1 FROM game_session WHERE id = ?1")
        .bind(SessionId::from_uuid(id))
        .fetch_optional(conn)
        .await?;
    Ok(found.is_some())
}

/// An internal time in `application_settings`, or `None` if it is unset or not a number.
pub(super) async fn read_time(
    conn: &mut SqliteConnection,
    key: &str,
) -> CoreResult<Option<Timestamp>> {
    let text: Option<String> =
        sqlx::query_scalar("SELECT value FROM application_settings WHERE key = ?1")
            .bind(key)
            .fetch_optional(conn)
            .await?;
    Ok(text.and_then(|text| serde_json::from_str::<Timestamp>(&text).ok()))
}

/// Sets an internal time in `application_settings`.
pub(super) async fn write_time(
    conn: &mut SqliteConnection,
    key: &str,
    time: Timestamp,
) -> CoreResult<()> {
    sqlx::query(
        "INSERT INTO application_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(time.to_string())
    .bind(time)
    .execute(conn)
    .await?;
    Ok(())
}
