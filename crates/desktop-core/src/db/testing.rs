//! Test helpers that write rows directly, for tests that need a game row without a file behind it:
//! the schema tests, which must bypass the service, and the sessions tests. A test of games itself
//! adds them with `core.games().create_from_path`.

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
