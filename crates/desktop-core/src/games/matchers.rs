//! Process matchers: how the tracker recognises a game's process (docs/architecture/desktop.md §
//! Tracking). One matcher is one row of `game_processes`.
//!
//! | kind               | the value                                                              |
//! |--------------------|------------------------------------------------------------------------|
//! | `exe_name`         | a file name without a folder, 1 to 260 characters, no `/` or `\`        |
//! | `exe_path`         | an absolute path                                                        |
//! | `cmdline_contains` | at least 3 characters after trimming                                    |
//!
//! A `cmdline_contains` value shorter than 3 characters would match almost every process, so the
//! whole session of the PC would count as playtime. Values are trimmed before they are checked and
//! stored.
//!
//! A game may have no matcher. It is then never tracked, which is how the UI can pause tracking of one
//! game without deleting it.
//!
//! A game has each `(kind, value)` pair once. On Windows the comparison ignores case, as the tracker
//! does, so `Game.exe` and `game.exe` are the same matcher.

use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};

use super::{emit_changed, read_tx, require_game, validate, write_tx};
use crate::error::{CoreError, CoreResult, Entity};
use crate::events::EventBus;
use crate::ids::{GameId, MatcherId};
use crate::model::MatcherKind;

/// The columns of [`Matcher`], in its field order. A macro, so that `concat!` can build each query
/// as a `&'static str`.
macro_rules! matcher_columns {
    () => {
        "id, game_id, match_kind AS kind, value"
    };
}

/// A row of `game_processes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type, sqlx::FromRow)]
pub struct Matcher {
    pub id: MatcherId,
    pub game_id: GameId,
    pub kind: MatcherKind,
    pub value: String,
}

/// A matcher to add.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct NewMatcher {
    pub kind: MatcherKind,
    pub value: String,
}

/// What the UI may change on a matcher. `None` leaves a field as it is. The result must pass the
/// checks for its kind, so a patch that changes only the kind checks the old value against the new
/// kind.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct MatcherPatch {
    #[serde(default)]
    pub kind: Option<MatcherKind>,
    #[serde(default)]
    pub value: Option<String>,
}

/// The matchers of a game, oldest first (the IDs sort by creation). The caller checks the game.
pub(super) async fn list_in(
    conn: &mut SqliteConnection,
    game_id: GameId,
) -> CoreResult<Vec<Matcher>> {
    let matchers = sqlx::query_as(concat!(
        "SELECT ",
        matcher_columns!(),
        " FROM game_processes WHERE game_id = ?1 ORDER BY id"
    ))
    .bind(game_id)
    .fetch_all(conn)
    .await?;
    Ok(matchers)
}

/// Inserts a matcher whose value is already checked. The caller checks the game and the duplicates.
pub(super) async fn insert(
    conn: &mut SqliteConnection,
    game_id: GameId,
    kind: MatcherKind,
    value: &str,
) -> CoreResult<Matcher> {
    let matcher = sqlx::query_as(concat!(
        "INSERT INTO game_processes (id, game_id, match_kind, value)
         VALUES (?1, ?2, ?3, ?4)
         RETURNING ",
        matcher_columns!()
    ))
    .bind(MatcherId::generate())
    .bind(game_id)
    .bind(kind)
    .bind(value)
    .fetch_one(conn)
    .await?;
    Ok(matcher)
}

/// One matcher of a game that is not deleted.
async fn get_in(conn: &mut SqliteConnection, id: MatcherId) -> CoreResult<Matcher> {
    sqlx::query_as(concat!(
        "SELECT ",
        matcher_columns!(),
        " FROM game_processes
         WHERE id = ?1 AND game_id IN (SELECT id FROM game WHERE is_deleted = 0)"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| CoreError::not_found(Entity::Matcher, id))
}

/// Fails with `matcher.conflict` if the game has another matcher of this kind and value. `except` is
/// the matcher being changed, which does not clash with itself.
///
/// The values are compared in Rust, because the platform's case rule can be wider than SQLite's
/// exact match. A game has a handful of matchers.
async fn reject_duplicate(
    conn: &mut SqliteConnection,
    game_id: GameId,
    kind: MatcherKind,
    value: &str,
    except: Option<MatcherId>,
) -> CoreResult<()> {
    let rows: Vec<(MatcherId, String)> = sqlx::query_as(
        "SELECT id, value FROM game_processes WHERE game_id = ?1 AND match_kind = ?2 ORDER BY id",
    )
    .bind(game_id)
    .bind(kind)
    .fetch_all(conn)
    .await?;
    match rows
        .into_iter()
        .find(|(id, existing)| Some(*id) != except && validate::same(existing, value))
    {
        Some((id, _)) => Err(CoreError::conflict(
            Entity::Matcher,
            id,
            "The game already has this matcher",
        )),
        None => Ok(()),
    }
}

/// The process matchers service, from [`Games::matchers`](super::Games::matchers). Cheap to clone.
#[derive(Debug, Clone)]
pub struct Matchers {
    pool: SqlitePool,
    events: EventBus,
}

impl Matchers {
    pub(super) const fn new(pool: SqlitePool, events: EventBus) -> Self {
        Self { pool, events }
    }

    /// The matchers of a game, oldest first (`processes_list`).
    ///
    /// # Errors
    ///
    /// `game.not_found` if the game does not exist or is deleted.
    pub async fn list(&self, game_id: GameId) -> CoreResult<Vec<Matcher>> {
        // One transaction, so that the game check and the list are from one moment.
        read_tx(&self.pool, async |conn| {
            require_game(conn, game_id).await?;
            list_in(conn, game_id).await
        })
        .await
    }

    /// Adds a matcher to a game (`processes_create`).
    ///
    /// # Errors
    ///
    /// - `game.not_found` if the game does not exist or is deleted
    /// - `validation.invalid` (field `value`) if the value breaks the rule of its kind
    /// - `matcher.conflict` if the game already has this kind and value (details name that matcher)
    pub async fn create(&self, game_id: GameId, new: NewMatcher) -> CoreResult<Matcher> {
        let value = validate::matcher(new.kind, &new.value)?;
        let matcher = write_tx(&self.pool, async |conn| {
            require_game(conn, game_id).await?;
            reject_duplicate(conn, game_id, new.kind, &value, None).await?;
            insert(conn, game_id, new.kind, &value).await
        })
        .await?;
        tracing::debug!(%game_id, matcher_id = %matcher.id, "matcher created");
        emit_changed(&self.events, game_id);
        Ok(matcher)
    }

    /// Changes a matcher (`processes_update`) and returns it. A patch with no field changes nothing
    /// and emits no event.
    ///
    /// # Errors
    ///
    /// - `matcher.not_found` if there is no such matcher, or its game is deleted
    /// - `validation.invalid` (field `value`) if the result breaks the rule of its kind
    /// - `matcher.conflict` if the game already has another matcher with this kind and value
    pub async fn update(&self, id: MatcherId, patch: MatcherPatch) -> CoreResult<Matcher> {
        let (matcher, changed) = write_tx(&self.pool, async |conn| {
            let current = get_in(conn, id).await?;
            if patch.kind.is_none() && patch.value.is_none() {
                return Ok((current, false));
            }
            let kind = patch.kind.unwrap_or(current.kind);
            let value = validate::matcher(kind, patch.value.as_deref().unwrap_or(&current.value))?;
            reject_duplicate(conn, current.game_id, kind, &value, Some(id)).await?;
            let updated: Matcher = sqlx::query_as(concat!(
                "UPDATE game_processes SET match_kind = ?2, value = ?3
                 WHERE id = ?1
                 RETURNING ",
                matcher_columns!()
            ))
            .bind(id)
            .bind(kind)
            .bind(value)
            .fetch_one(&mut *conn)
            .await?;
            Ok((updated, true))
        })
        .await?;
        if changed {
            tracing::debug!(game_id = %matcher.game_id, matcher_id = %id, "matcher updated");
            emit_changed(&self.events, matcher.game_id);
        }
        Ok(matcher)
    }

    /// Deletes a matcher (`processes_delete`). A game may end up with none: it is then never tracked.
    ///
    /// # Errors
    ///
    /// `matcher.not_found` if there is no such matcher, or its game is deleted.
    pub async fn delete(&self, id: MatcherId) -> CoreResult<()> {
        let game_id = write_tx(&self.pool, async |conn| {
            let matcher = get_in(conn, id).await?;
            sqlx::query("DELETE FROM game_processes WHERE id = ?1")
                .bind(id)
                .execute(&mut *conn)
                .await?;
            Ok(matcher.game_id)
        })
        .await?;
        tracing::debug!(%game_id, matcher_id = %id, "matcher deleted");
        emit_changed(&self.events, game_id);
        Ok(())
    }
}
