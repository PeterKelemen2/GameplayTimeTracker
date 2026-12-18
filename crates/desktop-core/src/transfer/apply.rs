//! Writes a [`Plan`] in the caller's transaction ([ADR 0024]). A failure leaves the rollback to
//! the caller, so nothing of the import stays.
//!
//! - Imported launch configs never get a `confirmed_hash`; an updated one loses it.
//!   `target_key` is computed here, as `launch_configs_create` does.
//! - Imported games get no image paths and no `icon_source`; an updated game keeps its own.
//! - Imported sessions get `last_activity_at = ended_at`, and belong to the local user.
//! - The sync outbox: an import queues no upsert and no resolve. A replace writes the tombstones
//!   of the sessions it deletes and the file does not bring back ([ADR 0047]).
//! - A replace never hard-deletes a game that has snapshots ([ADR 0028]): it is kept as a
//!   soft-deleted game, or the file's row replaces its row.
//!
//! [ADR 0024]: ../../../../docs/decisions/0024-export-format-and-import-safety-in-m3.md
//! [ADR 0028]: ../../../../docs/decisions/0028-save-snapshots-and-restore.md
//! [ADR 0047]: ../../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md

use std::collections::HashSet;

use sqlx::SqliteConnection;

use super::ImportMode;
use super::plan::Plan;
use crate::error::CoreResult;
use crate::games::validate;
use crate::ids::{LocalUserId, SessionId, ThemeProfileId};
use crate::model::{LaunchKind, Timestamp};
use crate::settings::{REGISTRY, STARTUP_LAUNCH_ON_LOGIN, SettingScope};
use crate::themes;

fn target_key(kind: LaunchKind, target: &str) -> Option<String> {
    match kind {
        LaunchKind::Executable => Some(validate::target_key(target)),
        LaunchKind::Uri => None,
    }
}

/// Deletes what a replace import replaces: every game with its sessions, launch configs,
/// matchers and backup config, every custom theme of the user, and the rows of the exported
/// settings. Keeps the local user, the built-in themes, `startup.launch_on_login`, the internal
/// state and the secrets (which are not in the database). Returns the IDs of the deleted
/// sessions.
///
/// A game with snapshots is not deleted (`backup_snapshot.game_id` is ON DELETE RESTRICT). Its
/// sessions, launch configs and matchers go as for any game. When the file does not have it, it
/// becomes a soft-deleted game with its config, and gives up a `legacy_key` or SGDB ID that a game
/// of the file claims. When the file has it, its config goes, and the insert writes the file's
/// row over it.
async fn delete_for_replace(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    plan: &Plan<'_>,
    now: Timestamp,
) -> CoreResult<Vec<SessionId>> {
    // Sessions first: `game_session.game_id` is ON DELETE RESTRICT.
    let deleted_sessions: Vec<SessionId> =
        sqlx::query_scalar("DELETE FROM game_session RETURNING id")
            .fetch_all(&mut *conn)
            .await?;
    sqlx::query("DELETE FROM game_launch_config")
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM game_processes")
        .execute(&mut *conn)
        .await?;
    // The file decides the config of each of its games (a game with snapshots stays).
    for game in &plan.game_inserts {
        sqlx::query("DELETE FROM game_backup_config WHERE game_id = ?1")
            .bind(game.id)
            .execute(&mut *conn)
            .await?;
    }
    // The configs of the other games go with them (ON DELETE CASCADE).
    sqlx::query("DELETE FROM game WHERE id NOT IN (SELECT game_id FROM backup_snapshot)")
        .execute(&mut *conn)
        .await?;
    // Before the inserts: `legacy_key` and `sgdb_id` are unique.
    for kept in &plan.kept_games {
        sqlx::query(
            "UPDATE game SET is_deleted = 1, updated_at = ?2,
                             legacy_key = CASE WHEN ?3 THEN NULL ELSE legacy_key END,
                             sgdb_id = CASE WHEN ?4 THEN NULL ELSE sgdb_id END
             WHERE id = ?1",
        )
        .bind(kept.game_id)
        .bind(now)
        .bind(kept.legacy_key_cleared)
        .bind(kept.sgdb_id_cleared)
        .execute(&mut *conn)
        .await?;
    }
    // The foreign key sets the active theme to NULL (System mode) if it was one of these.
    sqlx::query("DELETE FROM theme_profile WHERE local_user_id = ?1 AND is_builtin = 0")
        .bind(user)
        .execute(&mut *conn)
        .await?;
    for def in REGISTRY
        .iter()
        .filter(|def| def.key != STARTUP_LAUNCH_ON_LOGIN.key())
    {
        match def.scope {
            SettingScope::Application => {
                sqlx::query("DELETE FROM application_settings WHERE key = ?1")
                    .bind(def.key)
                    .execute(&mut *conn)
                    .await?;
            }
            SettingScope::User => {
                sqlx::query("DELETE FROM user_settings WHERE local_user_id = ?1 AND key = ?2")
                    .bind(user)
                    .bind(def.key)
                    .execute(&mut *conn)
                    .await?;
            }
        }
    }
    Ok(deleted_sessions)
}

/// Writes the plan. `now` is the `updated_at` of changed rows.
#[allow(clippy::too_many_lines)]
pub(crate) async fn apply(
    conn: &mut SqliteConnection,
    user: LocalUserId,
    plan: &Plan<'_>,
    now: Timestamp,
) -> CoreResult<()> {
    let pinned_before: Option<ThemeProfileId> =
        sqlx::query_scalar("SELECT active_theme_profile_id FROM local_users WHERE id = ?1")
            .bind(user)
            .fetch_optional(&mut *conn)
            .await?
            .flatten();
    let replaced_sessions = if plan.mode == ImportMode::Replace {
        delete_for_replace(conn, user, plan, now).await?
    } else {
        Vec::new()
    };

    for game in &plan.game_inserts {
        // In a replace, a game kept for its snapshots can have the ID: the file's row replaces
        // its row, with no image paths, as for a new game.
        sqlx::query(
            "INSERT INTO game (id, name, sgdb_id, imported_seconds, legacy_key, is_deleted,
                               added_by_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (id) DO UPDATE SET
                 name = excluded.name, sgdb_id = excluded.sgdb_id,
                 imported_seconds = excluded.imported_seconds, legacy_key = excluded.legacy_key,
                 is_deleted = excluded.is_deleted, added_by_id = excluded.added_by_id,
                 created_at = excluded.created_at, updated_at = excluded.updated_at,
                 icon_path = NULL, hero_path = NULL, icon_source = NULL",
        )
        .bind(game.id)
        .bind(&game.name)
        .bind(game.sgdb_id)
        .bind(game.imported_seconds)
        .bind(game.legacy_key)
        .bind(game.is_deleted)
        .bind(user)
        .bind(game.created_at)
        .bind(game.updated_at)
        .execute(&mut *conn)
        .await?;
        // The server learns of a new game in the import's transaction (ADR 0045, ADR 0047).
        if !game.is_deleted {
            crate::cloud::outbox::game_needs_resolve(conn, game.id, now).await?;
        }
    }
    for game in &plan.game_updates {
        sqlx::query(
            "UPDATE game SET name = ?2, sgdb_id = ?3, imported_seconds = ?4, legacy_key = ?5,
                             is_deleted = ?6, updated_at = ?7
             WHERE id = ?1",
        )
        .bind(game.id)
        .bind(&game.name)
        .bind(game.sgdb_id)
        .bind(game.imported_seconds)
        .bind(game.legacy_key)
        .bind(game.is_deleted)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }

    for config in &plan.config_inserts {
        sqlx::query(
            "INSERT INTO game_launch_config (id, game_id, name, kind, target, launch_arguments,
                                             working_directory, is_default, created_at,
                                             updated_at, target_key, confirmed_hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9, ?10, NULL)",
        )
        .bind(config.id)
        .bind(config.game_id)
        .bind(&config.name)
        .bind(config.kind)
        .bind(&config.target)
        .bind(&config.launch_arguments)
        .bind(&config.working_directory)
        .bind(config.created_at)
        .bind(config.updated_at)
        .bind(target_key(config.kind, &config.target))
        .execute(&mut *conn)
        .await?;
    }
    for config in &plan.config_updates {
        // As `launch_configs_update`: a changed config loses its confirmation (ADR 0018).
        sqlx::query(
            "UPDATE game_launch_config
             SET name = ?2, kind = ?3, target = ?4, launch_arguments = ?5,
                 working_directory = ?6, updated_at = ?7, target_key = ?8,
                 confirmed_hash = NULL
             WHERE id = ?1",
        )
        .bind(config.id)
        .bind(&config.name)
        .bind(config.kind)
        .bind(&config.target)
        .bind(&config.launch_arguments)
        .bind(&config.working_directory)
        .bind(now)
        .bind(target_key(config.kind, &config.target))
        .execute(&mut *conn)
        .await?;
    }
    // Which config is the default is not an edit of the config: `updated_at` stays, so a round
    // trip keeps every timestamp.
    for (game_id, config_id) in &plan.defaults {
        // The old default goes first: the unique index allows one default at a time.
        sqlx::query(
            "UPDATE game_launch_config SET is_default = 0
             WHERE game_id = ?1 AND is_default = 1 AND id != ?2",
        )
        .bind(game_id)
        .bind(config_id)
        .execute(&mut *conn)
        .await?;
        sqlx::query("UPDATE game_launch_config SET is_default = 1 WHERE id = ?1")
            .bind(config_id)
            .execute(&mut *conn)
            .await?;
    }
    // A game that has launch configs has exactly one default: the oldest, if the file named none.
    for game_id in &plan.touched {
        sqlx::query(
            "UPDATE game_launch_config SET is_default = 1
             WHERE id = (SELECT id FROM game_launch_config WHERE game_id = ?1
                         ORDER BY created_at, id LIMIT 1)
               AND NOT EXISTS (SELECT 1 FROM game_launch_config
                               WHERE game_id = ?1 AND is_default = 1)",
        )
        .bind(game_id)
        .execute(&mut *conn)
        .await?;
    }

    for (matcher, insert) in &plan.matchers {
        let query = if *insert {
            "INSERT INTO game_processes (id, game_id, match_kind, value) VALUES (?1, ?2, ?3, ?4)"
        } else {
            "UPDATE game_processes SET match_kind = ?3, value = ?4 WHERE id = ?1 AND game_id = ?2"
        };
        sqlx::query(query)
            .bind(matcher.id)
            .bind(matcher.game_id)
            .bind(matcher.kind)
            .bind(&matcher.value)
            .execute(&mut *conn)
            .await?;
    }

    // A replace deletes every session. The ones that the file does not bring back (by ID) are
    // gone: their tombstones go into the sync outbox in this transaction (ADR 0047). An import
    // writes no `session.upsert`: **Upload all history** covers imported sessions. New games got
    // their `game.resolve` above.
    let kept: HashSet<SessionId> = plan.session_inserts.iter().map(|s| s.id).collect();
    let gone: Vec<SessionId> = replaced_sessions
        .into_iter()
        .filter(|id| !kept.contains(id))
        .collect();
    crate::cloud::outbox::sessions_deleted(conn, &gone, now).await?;

    for session in &plan.session_inserts {
        sqlx::query(
            "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at,
                                       last_activity_at, source, visibility, created_at,
                                       updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7, ?8, ?9)",
        )
        .bind(session.id)
        .bind(session.game_id)
        .bind(user)
        .bind(session.started_at)
        .bind(session.ended_at)
        .bind(session.source)
        .bind(session.visibility)
        .bind(session.created_at)
        .bind(session.updated_at)
        .execute(&mut *conn)
        .await?;
    }

    // Backup configs: the file wins for every field, the timestamps too.
    for entry in &plan.backup_configs {
        let config = &entry.config;
        let globs = |globs: Option<&Vec<String>>| {
            globs.map(serde_json::to_string).transpose().map_err(|e| {
                crate::error::CoreError::Internal {
                    detail: e.to_string(),
                }
            })
        };
        sqlx::query(
            "INSERT INTO game_backup_config (game_id, save_path, include_globs, exclude_globs,
                 auto_enabled, min_session_minutes, auto_keep_last, auto_keep_days,
                 auto_keep_rule, manual_keep_last, manual_keep_days, manual_keep_rule,
                 created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT (game_id) DO UPDATE SET
                 save_path = excluded.save_path,
                 include_globs = excluded.include_globs,
                 exclude_globs = excluded.exclude_globs,
                 auto_enabled = excluded.auto_enabled,
                 min_session_minutes = excluded.min_session_minutes,
                 auto_keep_last = excluded.auto_keep_last,
                 auto_keep_days = excluded.auto_keep_days,
                 auto_keep_rule = excluded.auto_keep_rule,
                 manual_keep_last = excluded.manual_keep_last,
                 manual_keep_days = excluded.manual_keep_days,
                 manual_keep_rule = excluded.manual_keep_rule,
                 created_at = excluded.created_at,
                 updated_at = excluded.updated_at",
        )
        .bind(config.game_id)
        .bind(&config.save_path)
        .bind(globs(config.include_globs.as_ref())?)
        .bind(globs(config.exclude_globs.as_ref())?)
        .bind(config.auto_enabled)
        .bind(config.min_session_minutes)
        .bind(config.auto_keep_last)
        .bind(config.auto_keep_days)
        .bind(config.auto_keep_rule.as_str())
        .bind(config.manual_keep_last)
        .bind(config.manual_keep_days)
        .bind(config.manual_keep_rule.as_str())
        .bind(config.created_at)
        .bind(config.updated_at)
        .execute(&mut *conn)
        .await?;
    }

    // Themes: updates first, so that a name an update gives up is free for an insert.
    for (theme, name) in &plan.theme_updates {
        sqlx::query(
            "UPDATE theme_profile SET name = ?2, settings = ?3, updated_at = ?4
             WHERE id = ?1 AND local_user_id = ?5 AND is_builtin = 0",
        )
        .bind(theme.id)
        .bind(name)
        .bind(themes::document_text(&theme.document)?)
        .bind(now)
        .bind(user)
        .execute(&mut *conn)
        .await?;
    }
    for (theme, name) in &plan.theme_inserts {
        sqlx::query(
            "INSERT INTO theme_profile (id, local_user_id, name, is_builtin, settings, created_at,
                                        updated_at)
             VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6)",
        )
        .bind(theme.id)
        .bind(user)
        .bind(name)
        .bind(themes::document_text(&theme.document)?)
        .bind(theme.created_at)
        .bind(theme.updated_at)
        .execute(&mut *conn)
        .await?;
    }
    // Replace: a pinned custom theme that the file brings back stays pinned.
    if plan.mode == ImportMode::Replace
        && let Some(pinned) = pinned_before
        && plan
            .theme_inserts
            .iter()
            .any(|(theme, _)| theme.id == pinned)
    {
        sqlx::query("UPDATE local_users SET active_theme_profile_id = ?1 WHERE id = ?2")
            .bind(pinned)
            .bind(user)
            .execute(&mut *conn)
            .await?;
    }

    for (def, value) in &plan.settings {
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
                .execute(&mut *conn)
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
                .execute(&mut *conn)
                .await?;
            }
        }
    }
    Ok(())
}
