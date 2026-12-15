//! Test helpers that write rows directly, for tables whose service does not exist yet.

use crate::Core;
use crate::ids::GameId;

/// Inserts a game added by the local user.
pub(crate) async fn insert_game(core: &Core, name: &str) -> GameId {
    let id = GameId::generate();
    sqlx::query("INSERT INTO game (id, name, added_by_id, created_at) VALUES (?1, ?2, ?3, 0)")
        .bind(id)
        .bind(name)
        .bind(core.local_user_id())
        .execute(core.pool())
        .await
        .expect("insert game");
    id
}

/// Marks a game deleted, as the games service will.
pub(crate) async fn soft_delete_game(core: &Core, id: GameId) {
    sqlx::query("UPDATE game SET is_deleted = 1 WHERE id = ?1")
        .bind(id)
        .execute(core.pool())
        .await
        .expect("delete game");
}
