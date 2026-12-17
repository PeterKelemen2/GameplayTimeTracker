//! The writes of an import, inside one transaction ([ADR 0027]), and the internal state keys.
//!
//! **Overlaps.** The imported session always belongs to a game that this import creates, and a new
//! game has no sessions, so it cannot overlap one. A session whose id exists already (the same
//! file imported into a database that kept the session of a game it no longer has) is not created;
//! its length goes into `imported_seconds`, so the game's total is still `TotalPlay`.
//!
//! **Backup configs** ([ADR 0032]). A new game gets its config with it. An entry whose
//! `legacy_key` a game has already gives that game a config only when it has none. A program or
//! save folder that the import review did not show ([ADR 0031]) is not written: the game comes
//! without it, and the summary says why.
//!
//! [ADR 0027]: ../../../../docs/decisions/0027-v2-importer-in-m3.md
//! [ADR 0031]: ../../../../docs/decisions/0031-export-format-version-2-and-the-import-review.md
//! [ADR 0032]: ../../../../docs/decisions/0032-v2-import-re-run-fills-save-backup-settings.md

use std::collections::HashMap;

use serde_json::Value;
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::data::PlannedGame;
use super::settings_file::PlannedSettings;
use super::{
    BackupAction, Duplicates, IMPORTED_AT_KEY, ImportedGame, LegacyDroppedConfig, LegacySkipReason,
    LegacySkippedEntry, NoSessionReason, PathIssue, SkippedTheme, ThemeSkipReason, program_entry,
    save_folder_entry,
};
use crate::backups::BackupConfig;
use crate::error::CoreResult;
use crate::games::legacy_import::{self, LegacyGame};
use crate::ids::{GameId, LocalUserId, SessionId, ThemeProfileId};
use crate::model::{LaunchKind, SessionSource, Timestamp, Visibility};
use crate::settings::{SettingDef, SettingScope};
use crate::themes::{self, NotInserted};
use crate::transfer::ConfigDropReason;
use crate::transfer::review::Review;

/// What [`write`] wrote.
#[derive(Debug, Default)]
pub(super) struct Written {
    pub(super) games: Vec<ImportedGame>,
    /// Entries skipped as duplicates.
    pub(super) skipped: Vec<LegacySkippedEntry>,
    /// The games that got a backup config.
    pub(super) backup_configs: Vec<GameId>,
    pub(super) backup_configs_already_set: u32,
    pub(super) backup_configs_dropped: Vec<LegacyDroppedConfig>,
    pub(super) settings_imported: Vec<String>,
    pub(super) themes_imported: Vec<String>,
    pub(super) themes_skipped: Vec<SkippedTheme>,
    pub(super) theme_colors_repaired: u32,
    pub(super) pinned_theme: Option<ThemeProfileId>,
    /// The pin changed, so `theme-changed` is due.
    pub(super) pin_changed: bool,
}

/// Writes the games, their backup configs, the themes, the settings and `legacy.imported_at`.
/// `reviewed` is the review the user saw. The caller holds the transaction.
pub(super) async fn write(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    games: &[PlannedGame],
    settings: Option<&PlannedSettings>,
    reviewed: &Review,
    now: Timestamp,
) -> CoreResult<Written> {
    let mut written = Written::default();
    let mut duplicates = Duplicates::default();
    for game in games {
        let (game_id, backup) = match duplicates.reason(conn, game).await? {
            Some(reason) => {
                written.skipped.push(LegacySkippedEntry {
                    index: game.index,
                    name: Some(game.name.clone()),
                    reason,
                });
                if reason != LegacySkipReason::AlreadyImported {
                    continue;
                }
                let Some(existing) = game_by_legacy_key(conn, game.legacy_key).await? else {
                    continue;
                };
                (existing, backup_action(conn, game, Some(existing)).await?)
            }
            None => {
                let action = backup_action(conn, game, None).await?;
                let program_reviewed =
                    program_entry(game).is_none_or(|entry| reviewed.contains(&entry));
                let imported = write_game(conn, user, game, program_reviewed, now).await?;
                let id = imported.id;
                written.games.push(imported);
                (id, action)
            }
        };
        let drop = |reason| LegacyDroppedConfig {
            index: game.index,
            name: Some(game.name.clone()),
            reason,
        };
        match backup {
            BackupAction::None => {}
            BackupAction::AlreadySet => written.backup_configs_already_set += 1,
            BackupAction::Dropped(reason) => written.backup_configs_dropped.push(drop(reason)),
            BackupAction::Add(backup) if !reviewed.contains(&save_folder_entry(game, backup)) => {
                written
                    .backup_configs_dropped
                    .push(drop(ConfigDropReason::NotReviewed));
            }
            BackupAction::Add(backup) => {
                let mut config = BackupConfig::new(game_id, backup.save_path.clone(), now);
                config.auto_enabled = backup.auto_enabled;
                config.min_session_minutes = backup.min_session_minutes;
                config.auto_keep_days = Some(backup.auto_keep_days);
                crate::backups::store_config(conn, &config).await?;
                written.backup_configs.push(game_id);
            }
        }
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

/// Writes a new game. Without `program_reviewed`, its launch config was not in the review: the
/// game comes without it.
async fn write_game(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    game: &PlannedGame,
    program_reviewed: bool,
    now: Timestamp,
) -> CoreResult<ImportedGame> {
    let (launch_config, path_issue) = if program_reviewed {
        (game.launch_config.as_ref(), game.path_issue)
    } else {
        (None, Some(PathIssue::NotReviewed))
    };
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
            launch_config,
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
        launch_config: launch_config.is_some(),
        path_issue,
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

/// The game, a deleted one too, that has this `legacy_key`.
pub(super) async fn game_by_legacy_key(
    conn: &mut SqliteConnection,
    key: Uuid,
) -> CoreResult<Option<GameId>> {
    Ok(
        sqlx::query_scalar("SELECT id FROM game WHERE legacy_key = ?1")
            .bind(key)
            .fetch_optional(conn)
            .await?,
    )
}

/// What happens to the backup config of `game`. `existing` is the game that the entry's
/// `legacy_key` matched, or `None` for a new game. A game with a config keeps it ("already set"),
/// whatever the entry holds.
pub(super) async fn backup_action<'a>(
    conn: &mut SqliteConnection,
    game: &'a PlannedGame,
    existing: Option<GameId>,
) -> CoreResult<BackupAction<'a>> {
    let Some(backup) = &game.backup else {
        return Ok(BackupAction::None);
    };
    if let Some(id) = existing {
        let has_config: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM game_backup_config WHERE game_id = ?1")
                .bind(id)
                .fetch_optional(conn)
                .await?;
        if has_config.is_some() {
            return Ok(BackupAction::AlreadySet);
        }
    }
    Ok(match backup {
        Ok(backup) => BackupAction::Add(backup),
        Err(reason) => BackupAction::Dropped(*reason),
    })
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
