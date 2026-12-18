//! `game_cloud_mapping`: the remote `user_game` of a local game, per account ([ADR 0045]). A row
//! goes with its game (a purge) and with its account (Forget server), by cascade.
//!
//! [ADR 0045]: ../../../../docs/decisions/0045-game-identity-and-mapping.md

use sqlx::SqliteConnection;

use super::RemoteId;
use crate::error::CoreResult;
use crate::ids::{CloudAccountId, GameId};
use crate::model::Timestamp;

/// A row of `game_cloud_mapping`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct GameMapping {
    pub cloud_account_id: CloudAccountId,
    pub game_id: GameId,
    pub remote_user_game_id: RemoteId,
    pub mapped_at: Timestamp,
}

/// The game's mapping for the account, or `None`.
pub async fn get(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
    game: GameId,
) -> CoreResult<Option<GameMapping>> {
    Ok(sqlx::query_as(
        "SELECT cloud_account_id, game_id, remote_user_game_id, mapped_at
         FROM game_cloud_mapping WHERE cloud_account_id = ?1 AND game_id = ?2",
    )
    .bind(account)
    .bind(game)
    .fetch_optional(conn)
    .await?)
}

/// Creates or replaces the game's mapping for the account.
pub async fn set(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
    game: GameId,
    remote_user_game_id: RemoteId,
    now: Timestamp,
) -> CoreResult<()> {
    sqlx::query(
        "INSERT INTO game_cloud_mapping (cloud_account_id, game_id, remote_user_game_id, mapped_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (cloud_account_id, game_id) DO UPDATE SET
             remote_user_game_id = excluded.remote_user_game_id, mapped_at = excluded.mapped_at",
    )
    .bind(account)
    .bind(game)
    .bind(remote_user_game_id)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

/// Removes the game's mapping for the account (`games.not_mapped` from the server, [ADR 0045]).
/// Returns `false` if there was none.
///
/// [ADR 0045]: ../../../../docs/decisions/0045-game-identity-and-mapping.md
pub async fn clear(
    conn: &mut SqliteConnection,
    account: CloudAccountId,
    game: GameId,
) -> CoreResult<bool> {
    let deleted =
        sqlx::query("DELETE FROM game_cloud_mapping WHERE cloud_account_id = ?1 AND game_id = ?2")
            .bind(account)
            .bind(game)
            .execute(conn)
            .await?
            .rows_affected();
    Ok(deleted > 0)
}
