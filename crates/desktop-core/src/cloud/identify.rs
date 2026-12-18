//! The Identify game flow ([ADR 0045] § The Identify game dialog, [sync.md § Game mapping]).
//!
//! - [`Cloud::games_unidentified`]: the games that need identifying. A game needs it when it is
//!   not deleted, has no mapping for the account, and waits for no `game.resolve`: the worker
//!   drops the row of a `needs_decision` answer, so nothing else needs to be stored.
//! - [`Cloud::game_candidates`]: a resolve of one game. If the server maps it on its own (it has
//!   an SGDB ID now), the mapping is written and returned.
//! - [`Cloud::user_games`]: all the user's user games, for the dialog's filter.
//! - [`Cloud::game_map`]: the user's decision (`:map`). An identified user game or an SGDB result
//!   sets the local SGDB ID; one that another local game has is refused with `game.conflict`
//!   before the request, naming that game.
//!
//! [ADR 0045]: ../../../../docs/decisions/0045-game-identity-and-mapping.md
//! [sync.md § Game mapping]: ../../../../docs/architecture/sync.md#game-mapping

use protocol::{
    MapRequest, MapResponse, MapTarget, ResolveRequest, ResolveResponse, ResolveResult, UserGame,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::http::{HttpError, Request};
use super::sync::{
    ApiError, CloudGame, LIST_MAX_ANSWER, RESOLVE_MAX_ANSWER, apply_mapping, sgdb_conflict,
    sgdb_owner,
};
use super::{Cloud, OutboxKind};
use crate::db;
use crate::error::{CloudFailure, CoreError, CoreResult, Entity};
use crate::events::GamesChanged;
use crate::ids::{CloudAccountId, GameId};

/// A game that needs identifying (`cloud_games_unidentified`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct UnidentifiedGame {
    pub game_id: GameId,
    pub name: String,
}

/// The answer of `cloud_game_candidates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum GameCandidates {
    /// The server mapped the game on its own; the mapping is written.
    Mapped { user_game: UserGame },
    /// The user picks: the server's best matches, best first (at most 10).
    NeedsDecision { candidates: Vec<UserGame> },
    /// The server refused the game, with its code (`games.sgdb_unknown`, …).
    Rejected { code: String },
}

/// The user's decision in the Identify game dialog (`cloud_game_map`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MapChoice {
    /// One of the user's user games.
    UserGame { user_game_id: Uuid },
    /// An SGDB search result.
    Sgdb { sgdb_id: u64 },
    /// **Keep as unidentified**: a new user game without a catalog game.
    Unidentified,
}

/// The error of an identify call: the codes the dialog shows.
fn identify_error(error: ApiError) -> CoreError {
    match error {
        ApiError::Core(error) => error,
        ApiError::Http(HttpError::Status {
            status: 404, code, ..
        }) if code.as_deref() != Some(protocol::codes::GAMES_NOT_MAPPED) => {
            CloudFailure::UserGameNotFound.into()
        }
        ApiError::Http(HttpError::Status {
            code: Some(code), ..
        }) if code == protocol::codes::GAMES_SGDB_UNKNOWN => CloudFailure::SgdbUnknown.into(),
        ApiError::Http(HttpError::Status {
            code: Some(code), ..
        }) if code == protocol::codes::GAMES_OFFSET_OUT_OF_RANGE => {
            CloudFailure::OffsetOutOfRange.into()
        }
        ApiError::Http(HttpError::Status {
            status: 429 | 503,
            retry_after,
            ..
        }) => CoreError::Cloud {
            failure: CloudFailure::RateLimited,
            details: retry_after
                .map(|after| serde_json::json!({ "retry_after_secs": after.as_secs() })),
        },
        ApiError::Http(error) => error.into(),
    }
}

impl Cloud {
    async fn require_account_id(&self) -> CoreResult<CloudAccountId> {
        Ok(self
            .current_account()
            .await?
            .ok_or_else(|| CoreError::from(CloudFailure::NoAccount))?
            .id)
    }

    /// The game, not deleted.
    async fn live_game(&self, game: GameId) -> CoreResult<CloudGame> {
        let mut conn = self.pool().acquire().await?;
        CloudGame::load(&mut conn, game)
            .await?
            .filter(|g| !g.is_deleted)
            .ok_or_else(|| CoreError::not_found(Entity::Game, game))
    }

    /// The games that need identifying, by name (see the module documentation). None without
    /// an account.
    ///
    /// # Errors
    ///
    /// `internal.database`.
    pub async fn games_unidentified(&self) -> CoreResult<Vec<UnidentifiedGame>> {
        let Some(account) = self.current_account().await? else {
            return Ok(Vec::new());
        };
        let mut conn = self.pool().acquire().await?;
        let rows: Vec<(GameId, String)> = sqlx::query_as(
            "SELECT g.id, g.name FROM game AS g
             WHERE g.is_deleted = 0
               AND NOT EXISTS (SELECT 1 FROM game_cloud_mapping AS m
                               WHERE m.cloud_account_id = ?1 AND m.game_id = g.id)
               AND NOT EXISTS (SELECT 1 FROM sync_outbox AS o
                               WHERE o.cloud_account_id = ?1 AND o.kind = ?2
                                 AND o.entity_id = g.id)
             ORDER BY g.name COLLATE NOCASE, g.id",
        )
        .bind(account.id)
        .bind(OutboxKind::GameResolve)
        .fetch_all(&mut *conn)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(game_id, name)| UnidentifiedGame { game_id, name })
            .collect())
    }

    /// Asks the server for one game's candidates: a resolve of that game alone. A `mapped`
    /// answer writes the mapping (and the SGDB ID, if the local game has none) and drops the
    /// game's `game.resolve` row.
    ///
    /// # Errors
    ///
    /// `game.not_found` (also for a deleted game), `cloud.no_account`, `cloud.not_connected`,
    /// `cloud.needs_reauth`, `cloud.unreachable`, `cloud.rate_limited`, `cloud.server_error`,
    /// `cloud.bad_response`.
    pub async fn game_candidates(&self, game: GameId) -> CoreResult<GameCandidates> {
        let account = self.require_account_id().await?;
        let local = self.live_game(game).await?;
        let request = Request {
            method: Method::POST,
            path: "/api/v1/devices/me/games:resolve",
            query: &[],
            max_body: Some(RESOLVE_MAX_ANSWER),
        };
        let body = ResolveRequest {
            games: vec![local.resolve_item()],
        };
        let answer: ResolveResponse = self
            .api(&request, Some(&body))
            .await
            .map_err(identify_error)?;
        let result = answer
            .results
            .into_iter()
            .find(|r| r.local_game_id() == game.as_uuid())
            .ok_or_else(|| CoreError::from(CloudFailure::BadResponse))?;
        Ok(match result {
            ResolveResult::Mapped { user_game, .. } => {
                self.write_mapping(account, game, &user_game, false).await?;
                GameCandidates::Mapped { user_game }
            }
            ResolveResult::NeedsDecision { candidates, .. } => {
                GameCandidates::NeedsDecision { candidates }
            }
            ResolveResult::Rejected { code, .. } => GameCandidates::Rejected { code },
        })
    }

    /// All the user's user games (`GET /api/v1/user-games`).
    ///
    /// # Errors
    ///
    /// `cloud.no_account`, `cloud.not_connected`, `cloud.needs_reauth`, `cloud.unreachable`,
    /// `cloud.rate_limited`, `cloud.server_error`, `cloud.bad_response`.
    pub async fn user_games(&self) -> CoreResult<Vec<UserGame>> {
        self.require_account_id().await?;
        let request = Request {
            method: Method::GET,
            path: "/api/v1/user-games",
            query: &[],
            max_body: Some(LIST_MAX_ANSWER),
        };
        self.api(&request, None::<&()>)
            .await
            .map_err(identify_error)
    }

    /// Sends the user's decision (`:map`), writes the mapping and, for an identified user game
    /// or an SGDB result, the local SGDB ID. Returns the user game.
    ///
    /// # Errors
    ///
    /// - `game.not_found` (also for a deleted game)
    /// - `validation.invalid` (field `sgdb_id`) for 0 or an ID above 2^53 − 1
    /// - `game.conflict` when another local game has the SGDB ID; `details.id` names it and the
    ///   message its name
    /// - `cloud.user_game_not_found` (another user's, deleted, or no longer there),
    ///   `cloud.sgdb_unknown`, `cloud.offset_out_of_range`
    /// - `cloud.no_account`, `cloud.not_connected`, `cloud.needs_reauth`, `cloud.unreachable`,
    ///   `cloud.rate_limited`, `cloud.server_error`, `cloud.bad_response`
    pub async fn game_map(&self, game: GameId, choice: MapChoice) -> CoreResult<UserGame> {
        let account = self.require_account_id().await?;
        let local = self.live_game(game).await?;
        let target = match choice {
            MapChoice::UserGame { user_game_id } => {
                // The user game's SGDB ID becomes the local one: refuse a local conflict before
                // the server moves anything.
                let known = self
                    .user_games()
                    .await?
                    .into_iter()
                    .find(|g| g.id == user_game_id)
                    .ok_or_else(|| CoreError::from(CloudFailure::UserGameNotFound))?;
                if let Some(sgdb_id) = known.sgdb_id {
                    self.check_sgdb_free(game, sgdb_id).await?;
                }
                MapTarget::UserGameId(user_game_id)
            }
            MapChoice::Sgdb { sgdb_id } => {
                if sgdb_id == 0 || sgdb_id > protocol::MAX_SGDB_ID {
                    return Err(CoreError::invalid_field(
                        "sgdb_id",
                        "Not a SteamGridDB game ID",
                    ));
                }
                self.check_sgdb_free(game, sgdb_id).await?;
                MapTarget::SgdbId(sgdb_id)
            }
            MapChoice::Unidentified => MapTarget::Unidentified,
        };
        let path = format!("/api/v1/devices/me/games/{}:map", game.as_uuid());
        let request = Request {
            method: Method::POST,
            path: &path,
            query: &[],
            max_body: None,
        };
        let body = MapRequest {
            target,
            name: local.name.trim().to_owned(),
            imported: local.imported(),
        };
        let answer: MapResponse = self
            .api(&request, Some(&body))
            .await
            .map_err(identify_error)?;
        let overwrite = !matches!(choice, MapChoice::Unidentified);
        self.write_mapping(account, game, &answer.user_game, overwrite)
            .await?;
        tracing::info!(game_id = %game, kind = ?std::mem::discriminant(&choice), "the game was identified");
        Ok(answer.user_game)
    }

    /// `game.conflict` if another local game has `sgdb_id`.
    async fn check_sgdb_free(&self, game: GameId, sgdb_id: u64) -> CoreResult<()> {
        let Ok(value) = i64::try_from(sgdb_id) else {
            return Err(CoreError::invalid_field(
                "sgdb_id",
                "Not a SteamGridDB game ID",
            ));
        };
        let mut conn = self.pool().acquire().await?;
        match sgdb_owner(&mut conn, value, game).await? {
            Some((other, name)) => Err(sgdb_conflict(other, &name)),
            None => Ok(()),
        }
    }

    /// Writes a mapping from an identify call, drops the game's `game.resolve` row (the decision
    /// replaces it), and emits the events.
    async fn write_mapping(
        &self,
        account: CloudAccountId,
        game: GameId,
        user_game: &UserGame,
        overwrite: bool,
    ) -> CoreResult<()> {
        let now = db::now();
        let changed = crate::games::write_tx(self.pool(), async |conn| {
            let changed = apply_mapping(conn, account, game, user_game, overwrite, now).await?;
            sqlx::query(
                "DELETE FROM sync_outbox WHERE cloud_account_id = ?1 AND kind = ?2 AND entity_id = ?3",
            )
            .bind(account)
            .bind(OutboxKind::GameResolve)
            .bind(game.as_uuid())
            .execute(&mut *conn)
            .await?;
            Ok(changed)
        })
        .await?;
        if changed == Some(true) {
            self.events().emit(GamesChanged {
                game_ids: vec![game],
            });
        }
        self.emit_changed().await;
        // Sessions of the game may wait for this mapping.
        self.events().outbox_written();
        Ok(())
    }
}
