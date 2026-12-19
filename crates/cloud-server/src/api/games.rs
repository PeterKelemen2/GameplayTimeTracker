//! Game mapping ([ADR 0045]): `POST /api/v1/devices/me/games:resolve` and `POST /api/v1/devices/me/games/{id}:map`
//! (bearer only), and `GET /api/v1/user-games` (cookie or bearer).
//!
//! **Resolve** takes at most 200 items (the route's body limit is 256 KiB, [`crate::hardening`]) and answers one
//! result per item, in order. Each item runs on its own, so an item that fails leaves the earlier ones done.
//!
//! - `rejected validation.invalid_body`: a name that is not 1 to 200 characters after trim or holds a control or
//!   format character, or a `local_game_id` that an earlier item of the same request has (the first one wins).
//! - `rejected games.offset_out_of_range`: an imported offset over 360 000 000 s. Nothing is mapped.
//! - `rejected games.sgdb_unknown`: an SGDB ID of 0 or over `MAX_SGDB_ID`, or one that SGDB does not know.
//! - `mapped`: this device maps the game already, and the item has no SGDB ID or one of the same catalog game (after
//!   merges). Otherwise, with an SGDB ID: the catalog game and the user's user game are found or made, and the mapping
//!   is created or replaced (a replacement moves this device's sessions and offsets).
//! - `needs_decision`: no SGDB ID and no mapping: up to 10 of the user's user games, the most similar name first.
//!
//! The SGDB checks of one resolve call stop after [`LOOKUP_BUDGET`]: the global upstream limit (2 a second) would
//! otherwise make a first sync of 200 identified games outlast the request timeout. Later new IDs are made unverified,
//! as when the proxy cannot answer, and the hourly job checks them. Each SGDB check of a new ID also counts against
//! the user's SGDB limit (ADR 0046); when that is spent, the ID is made unverified the same way.
//!
//! **New catalog rows** count against the user's limit (200 an hour, burst 400, ADR 0045). When it is spent, the call
//! stops at that item and answers `429 rate_limited` with `Retry-After`: the earlier items stay done, and resolve is
//! idempotent, so the desktop's retry goes on from there. `:map` answers the same `429`.
//!
//! **Map** with `unidentified` is idempotent: when this device already maps the local game to an unidentified user
//! game, that mapping is kept and returned. Map errors are request errors: another user's or a deleted user game is `404`; an unknown SGDB ID is
//! `422 games.sgdb_unknown`; an offset out of range `422 games.offset_out_of_range`; a bad name `422 validation.failed`.
//!
//! [ADR 0045]: ../../../../docs/decisions/0045-game-identity-and-mapping.md

use std::{collections::HashSet, time::Duration};

use axum::{
    Json,
    extract::{Path, State},
};
use protocol::{
    ImportedOffset, MAX_IMPORTED_OFFSET_SECONDS, MapRequest, MapResponse, MapTarget,
    RESOLVE_MAX_ITEMS, ResolveItem, ResolveRequest, ResolveResponse, ResolveResult, UserGame,
    codes,
};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{
    AppState,
    api::ApiJson,
    auth::{AuthAny, AuthDevice, bearer::DeviceUser, validate},
    error::{ApiError, FieldError},
    games::{self, CatalogGame, Lookup, Requester},
};

/// How long one resolve call may spend on SGDB checks of new IDs.
pub const LOOKUP_BUDGET: Duration = Duration::from_secs(10);

/// `GET /api/v1/user-games` (cookie or bearer): the user's user games that are not deleted.
pub async fn list(
    State(state): State<AppState>,
    caller: AuthAny,
) -> Result<Json<Vec<UserGame>>, ApiError> {
    let mut conn = state.db().acquire().await?;
    Ok(Json(
        games::list_user_games(&mut conn, caller.user().id).await?,
    ))
}

fn offset_in_range(offset: Option<ImportedOffset>) -> bool {
    offset.is_none_or(|offset| offset.seconds <= MAX_IMPORTED_OFFSET_SECONDS)
}

/// The per-request state of a resolve call.
struct Resolver<'a> {
    state: &'a AppState,
    device: &'a DeviceUser,
    deadline: Instant,
    /// The user's user games for candidates, loaded on first need; dropped when an item makes a new user game.
    user_games: Option<Vec<UserGame>>,
}

impl Resolver<'_> {
    fn lookup(&self) -> Lookup<'_> {
        match self.state.sgdb() {
            None => Lookup::Off,
            Some(_) if Instant::now() >= self.deadline => Lookup::BudgetSpent,
            Some(proxy) => Lookup::Proxy(proxy),
        }
    }

    async fn resolve(
        &mut self,
        item: ResolveItem,
        seen: &mut HashSet<Uuid>,
    ) -> Result<ResolveResult, ApiError> {
        let local_game_id = item.local_game_id;
        let rejected = |code: &str| ResolveResult::Rejected {
            local_game_id,
            code: code.to_owned(),
        };
        if !seen.insert(local_game_id) {
            return Ok(rejected(codes::VALIDATION_INVALID_BODY));
        }
        let Ok(name) = validate::game_name(&item.name) else {
            return Ok(rejected(codes::VALIDATION_INVALID_BODY));
        };
        if !offset_in_range(item.imported) {
            return Ok(rejected(codes::GAMES_OFFSET_OUT_OF_RANGE));
        }
        let (user_id, device_id) = (self.device.user.id, self.device.device_id);

        let mut conn = self.state.db().acquire().await?;
        let mapped = games::current_mapping(&mut conn, device_id, local_game_id).await?;
        if let Some((user_game, mapped_game)) = mapped {
            let same = match item.sgdb_id {
                None => true,
                Some(sgdb_id) => {
                    mapped_game.is_some()
                        && games::catalog_game(&mut conn, sgdb_id).await? == mapped_game
                }
            };
            if same {
                if let Some(offset) = item.imported {
                    games::store_offset(&mut conn, user_id, device_id, user_game, offset).await?;
                }
                return self.mapped(&mut conn, local_game_id, user_game).await;
            }
        }
        drop(conn);

        let Some(sgdb_id) = item.sgdb_id else {
            let candidates = match &self.user_games {
                Some(list) => games::rank_candidates(&name, list),
                None => {
                    let mut conn = self.state.db().acquire().await?;
                    let list = games::list_user_games(&mut conn, user_id).await?;
                    let ranked = games::rank_candidates(&name, &list);
                    self.user_games = Some(list);
                    ranked
                }
            };
            return Ok(ResolveResult::NeedsDecision {
                local_game_id,
                candidates,
            });
        };
        let requester = Requester {
            limits: self.state.limits(),
            user_id,
        };
        let game = match games::find_or_create_game(
            self.state.db(),
            self.lookup(),
            Some(requester),
            sgdb_id,
            &name,
        )
        .await?
        {
            CatalogGame::Game(game) => game,
            CatalogGame::Unknown => return Ok(rejected(codes::GAMES_SGDB_UNKNOWN)),
        };
        let mut tx = self.state.db().begin().await?;
        let user_game = games::user_game_for(&mut tx, user_id, game, &name).await?;
        games::apply_mapping(
            &mut tx,
            user_id,
            device_id,
            local_game_id,
            user_game,
            item.imported,
        )
        .await?;
        let result = self.mapped(&mut tx, local_game_id, user_game).await?;
        tx.commit().await?;
        self.user_games = None;
        Ok(result)
    }

    async fn mapped(
        &self,
        conn: &mut sqlx::PgConnection,
        local_game_id: Uuid,
        user_game: Uuid,
    ) -> Result<ResolveResult, ApiError> {
        let user_game = games::load_user_game(conn, self.device.user.id, user_game)
            .await?
            .ok_or_else(|| ApiError::internal(anyhow::anyhow!("a mapped user game vanished")))?;
        Ok(ResolveResult::Mapped {
            local_game_id,
            user_game,
        })
    }
}

/// `POST /api/v1/devices/me/games:resolve` (bearer). See the module docs.
pub async fn resolve(
    State(state): State<AppState>,
    AuthDevice(device): AuthDevice,
    ApiJson(body): ApiJson<ResolveRequest>,
) -> Result<Json<ResolveResponse>, ApiError> {
    if body.games.len() > RESOLVE_MAX_ITEMS {
        return Err(ApiError::field("games", FieldError::OutOfRange));
    }
    let mut resolver = Resolver {
        state: &state,
        device: &device,
        deadline: Instant::now() + LOOKUP_BUDGET,
        user_games: None,
    };
    let mut seen = HashSet::new();
    let mut results = Vec::with_capacity(body.games.len());
    for item in body.games {
        results.push(resolver.resolve(item, &mut seen).await?);
    }
    Ok(Json(ResolveResponse { results }))
}

/// `POST /api/v1/devices/me/games/{local_game_id}:map` (bearer): the user's decision. Creates or replaces the mapping.
pub async fn map(
    State(state): State<AppState>,
    AuthDevice(device): AuthDevice,
    Path(target): Path<String>,
    ApiJson(body): ApiJson<MapRequest>,
) -> Result<Json<MapResponse>, ApiError> {
    let local_game_id = target
        .strip_suffix(":map")
        .and_then(|id| Uuid::try_parse(id).ok())
        .ok_or(ApiError::NotFound)?;
    let name = validate::game_name(&body.name).map_err(|error| ApiError::field("name", error))?;
    if !offset_in_range(body.imported) {
        return Err(ApiError::GamesOffsetOutOfRange);
    }
    let user_id = device.user.id;

    let catalog = match body.target {
        MapTarget::SgdbId(sgdb_id) => {
            let lookup = state
                .sgdb()
                .map_or(Lookup::Off, |proxy| Lookup::Proxy(proxy));
            let requester = Requester {
                limits: state.limits(),
                user_id,
            };
            match games::find_or_create_game(state.db(), lookup, Some(requester), sgdb_id, &name)
                .await?
            {
                CatalogGame::Game(game) => Some(game),
                CatalogGame::Unknown => return Err(ApiError::GamesSgdbUnknown),
            }
        }
        _ => None,
    };

    let mut tx = state.db().begin().await?;
    let user_game = match (body.target, catalog) {
        (MapTarget::UserGameId(id), _) => {
            // Locked, so it cannot be deleted under the new mapping.
            let found: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM user_games WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL FOR UPDATE",
            )
            .bind(id)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
            found.ok_or(ApiError::NotFound)?
        }
        (MapTarget::SgdbId(_), Some(game)) => {
            games::user_game_for(&mut tx, user_id, game, &name).await?
        }
        (MapTarget::Unidentified, _) | (MapTarget::SgdbId(_), None) => {
            // Idempotent: a game that this device already maps to an unidentified user game keeps it, so a blind
            // retry leaves no orphan user game.
            match games::current_mapping(&mut tx, device.device_id, local_game_id).await? {
                Some((user_game, None)) => user_game,
                _ => games::create_unidentified(&mut tx, user_id, &name).await?,
            }
        }
    };
    games::apply_mapping(
        &mut tx,
        user_id,
        device.device_id,
        local_game_id,
        user_game,
        body.imported,
    )
    .await?;
    let user_game = games::load_user_game(&mut tx, user_id, user_game)
        .await?
        .ok_or_else(|| ApiError::internal(anyhow::anyhow!("a mapped user game vanished")))?;
    tx.commit().await?;
    Ok(Json(MapResponse {
        local_game_id,
        user_game,
    }))
}
