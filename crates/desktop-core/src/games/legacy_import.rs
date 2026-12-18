//! Writing a game that the v2.0.0 importer made ([`crate::legacy`], [ADR 0027]), inside the
//! importer's transaction. The importer has checked every value already: the name, the launch
//! config (the typed-path checks of `launch_configs_create`) and the `exe_name` value.
//!
//! The launch config is never confirmed: the user picked the folder, not the program, so the first
//! Play asks in the native dialog ([ADR 0018]).
//!
//! [ADR 0018]: ../../../../docs/decisions/0018-launch-confirmations.md
//! [ADR 0027]: ../../../../docs/decisions/0027-v2-importer-in-m3.md

use sqlx::SqliteConnection;
use uuid::Uuid;

use super::launch_configs::{self, Confirmed};
use super::{NewLaunchConfig, matchers};
use crate::error::CoreResult;
use crate::ids::{GameId, LocalUserId};
use crate::model::{MatcherKind, Timestamp};

/// A game to insert for the v2.0.0 importer.
#[derive(Debug)]
pub(crate) struct LegacyGame<'a> {
    pub(crate) name: &'a str,
    /// `game.legacy_key` (legacy-import.md § Stable IDs).
    pub(crate) legacy_key: Uuid,
    pub(crate) imported_seconds: i64,
    /// The default launch config, if the entry gets one.
    pub(crate) launch_config: Option<&'a NewLaunchConfig>,
    /// The value of the `exe_name` matcher, if the entry gets one.
    pub(crate) exe_name: Option<&'a str>,
}

/// Inserts the game, its launch config (unconfirmed, the default) and its `exe_name` matcher.
/// Returns the new game's id. The caller holds the transaction and emits `games-changed` after
/// the commit.
pub(crate) async fn insert(
    conn: &mut SqliteConnection,
    local_user_id: LocalUserId,
    game: &LegacyGame<'_>,
    now: Timestamp,
) -> CoreResult<GameId> {
    let id = GameId::generate();
    sqlx::query(
        "INSERT INTO game (id, name, imported_seconds, legacy_key, added_by_id, created_at,
                           updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
    )
    .bind(id)
    .bind(game.name)
    .bind(game.imported_seconds)
    .bind(game.legacy_key)
    .bind(local_user_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    if let Some(config) = game.launch_config {
        launch_configs::insert(conn, id, config, true, Confirmed::No).await?;
    }
    if let Some(exe_name) = game.exe_name {
        matchers::insert(conn, id, MatcherKind::ExeName, exe_name).await?;
    }
    // The server learns of the game in the import's transaction (ADR 0045, ADR 0047).
    crate::cloud::outbox::game_needs_resolve(conn, id, now).await?;
    Ok(id)
}
