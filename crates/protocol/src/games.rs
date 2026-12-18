//! Game identity and mapping: `games:resolve`, `:map` and the user's user games ([ADR 0045]).
//!
//! [ADR 0045]: ../../../docs/decisions/0045-game-identity-and-mapping.md

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::WireTime;

/// The most items of one [`ResolveRequest`].
pub const RESOLVE_MAX_ITEMS: usize = 200;

/// The most candidates of one [`ResolveResult::NeedsDecision`].
pub const RESOLVE_MAX_CANDIDATES: usize = 10;

/// The most characters of a game name, after trim.
pub const GAME_NAME_MAX_CHARS: usize = 200;

/// The largest imported offset: 100 000 hours. Larger is `games.offset_out_of_range`.
pub const MAX_IMPORTED_OFFSET_SECONDS: u32 = 360_000_000;

/// The largest SGDB ID the protocol carries: the largest integer that a JavaScript `number` holds exactly
/// (2^53 − 1).
///
/// SGDB IDs are `u64` in Rust (as in the `sgdb` crate) and `number` in TypeScript: the bindings export refuses
/// 64-bit integers, so each `sgdb_id` field overrides its TypeScript type. Real IDs are in the millions. The server
/// refuses a larger ID as `games.sgdb_unknown`.
pub const MAX_SGDB_ID: u64 = (1 << 53) - 1;

/// Legacy v2 playtime of a game ([ADR 0009]), sent with resolve or map. The server keeps the first offset per
/// `legacy_key` and user, and only once the game is mapped.
///
/// [ADR 0009]: ../../../docs/decisions/0009-legacy-import-v2-only-with-last-session.md
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct ImportedOffset {
    /// The UUIDv5 from the v2 entry (`game.legacy_key`).
    pub legacy_key: Uuid,
    /// 0 to [`MAX_IMPORTED_OFFSET_SECONDS`].
    pub seconds: u32,
}

/// One local game in a [`ResolveRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct ResolveItem {
    pub local_game_id: Uuid,
    /// 1 to [`GAME_NAME_MAX_CHARS`] characters after trim; the display name of a new user game.
    pub name: String,
    /// The local game's SGDB ID, if it is identified. At most [`MAX_SGDB_ID`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional, type = Option<u32>)]
    pub sgdb_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub imported: Option<ImportedOffset>,
}

/// `POST /api/v1/devices/me/games:resolve` (bearer): at most [`RESOLVE_MAX_ITEMS`] games.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct ResolveRequest {
    pub games: Vec<ResolveItem>,
}

/// The answer for one [`ResolveItem`], tagged by `status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ResolveResult {
    /// The game is mapped to `user_game`: now, or earlier (the call is idempotent).
    Mapped {
        local_game_id: Uuid,
        user_game: UserGame,
    },
    /// The game has no SGDB ID: the user picks in the Identify game dialog, then the desktop calls `:map`.
    NeedsDecision {
        local_game_id: Uuid,
        /// At most [`RESOLVE_MAX_CANDIDATES`] of the user's user games, best match first.
        candidates: Vec<UserGame>,
    },
    /// Permanent: `games.sgdb_unknown`, `games.offset_out_of_range` or `validation.invalid_body`
    /// ([`codes`](crate::codes)).
    Rejected { local_game_id: Uuid, code: String },
}

impl ResolveResult {
    pub fn local_game_id(&self) -> Uuid {
        match self {
            Self::Mapped { local_game_id, .. }
            | Self::NeedsDecision { local_game_id, .. }
            | Self::Rejected { local_game_id, .. } => *local_game_id,
        }
    }
}

/// The answer of `games:resolve`: one result per item, in the order of the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ResolveResponse {
    pub results: Vec<ResolveResult>,
}

/// What a [`MapRequest`] maps the local game to: exactly one of the three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapTarget {
    /// `{ "user_game_id": … }`: one of the user's user games that is not deleted.
    UserGameId(Uuid),
    /// `{ "sgdb_id": … }`: an SGDB result; the server finds or creates the catalog game and the user game.
    SgdbId(u64),
    /// `{ "unidentified": true }`: a new user game with no catalog game.
    Unidentified,
}

/// `POST /api/v1/devices/me/games/{local_game_id}:map` (bearer): the user's decision in the Identify game dialog.
///
/// On the wire the target is flat: exactly one of `user_game_id`, `sgdb_id` or `"unidentified": true`, next to
/// `name` and `imported` (see [`MapRequestBody`]). Anything else fails to deserialize. Its TypeScript type is
/// [`MapRequestBody`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "MapRequestBody", into = "MapRequestBody")]
pub struct MapRequest {
    pub target: MapTarget,
    /// As [`ResolveItem::name`].
    pub name: String,
    pub imported: Option<ImportedOffset>,
}

impl Type for MapRequest {
    fn definition(types: &mut specta::Types) -> specta::datatype::DataType {
        MapRequestBody::definition(types)
    }
}

/// The JSON form of [`MapRequest`]. Use [`MapRequest`]; this type exists for serde and the TypeScript bindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct MapRequestBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub user_game_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional, type = Option<u32>)]
    pub sgdb_id: Option<u64>,
    /// Only `true` is a target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub unidentified: Option<bool>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub imported: Option<ImportedOffset>,
}

impl TryFrom<MapRequestBody> for MapRequest {
    type Error = &'static str;

    fn try_from(body: MapRequestBody) -> Result<Self, Self::Error> {
        let target = match (body.user_game_id, body.sgdb_id, body.unidentified) {
            (Some(id), None, None) => MapTarget::UserGameId(id),
            (None, Some(id), None) => MapTarget::SgdbId(id),
            (None, None, Some(true)) => MapTarget::Unidentified,
            _ => {
                return Err(
                    "exactly one of user_game_id, sgdb_id or \"unidentified\": true is required",
                );
            }
        };
        Ok(Self {
            target,
            name: body.name,
            imported: body.imported,
        })
    }
}

impl From<MapRequest> for MapRequestBody {
    fn from(request: MapRequest) -> Self {
        let mut body = Self {
            user_game_id: None,
            sgdb_id: None,
            unidentified: None,
            name: request.name,
            imported: request.imported,
        };
        match request.target {
            MapTarget::UserGameId(id) => body.user_game_id = Some(id),
            MapTarget::SgdbId(id) => body.sgdb_id = Some(id),
            MapTarget::Unidentified => body.unidentified = Some(true),
        }
        body
    }
}

/// The answer of `:map`: the mapping, created or replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct MapResponse {
    pub local_game_id: Uuid,
    pub user_game: UserGame,
}

/// One of the user's games on the server: `GET /api/v1/user-games` (a list), and inside the resolve and map
/// answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UserGame {
    pub id: Uuid,
    pub display_name: String,
    /// The catalog game; `null` for an unidentified user game.
    pub game_id: Option<Uuid>,
    /// The catalog game's SGDB ID. At most [`MAX_SGDB_ID`].
    #[specta(type = Option<u32>)]
    pub sgdb_id: Option<u64>,
    /// Whether the catalog game was checked against SGDB. `false` for an unidentified user game.
    pub verified: bool,
    pub created_at: WireTime,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn uuid(n: u8) -> Uuid {
        Uuid::from_bytes([n; 16])
    }

    fn uuid_text(n: u8) -> String {
        uuid(n).to_string()
    }

    fn user_game() -> (UserGame, Value) {
        let game = UserGame {
            id: uuid(5),
            display_name: "Hades".to_owned(),
            game_id: Some(uuid(6)),
            sgdb_id: Some(5_255_016),
            verified: true,
            created_at: "2026-12-18T10:00:00Z".parse().unwrap(),
        };
        let value = json!({
            "id": uuid_text(5),
            "display_name": "Hades",
            "game_id": uuid_text(6),
            "sgdb_id": 5_255_016,
            "verified": true,
            "created_at": "2026-12-18T10:00:00.000Z",
        });
        (game, value)
    }

    #[test]
    fn resolve_request_has_the_documented_shape() {
        let request = ResolveRequest {
            games: vec![
                ResolveItem {
                    local_game_id: uuid(1),
                    name: "Hades".to_owned(),
                    sgdb_id: Some(5_255_016),
                    imported: Some(ImportedOffset {
                        legacy_key: uuid(2),
                        seconds: 3600,
                    }),
                },
                ResolveItem {
                    local_game_id: uuid(3),
                    name: "Homebrew".to_owned(),
                    sgdb_id: None,
                    imported: None,
                },
            ],
        };
        let value = json!({
            "games": [
                {
                    "local_game_id": uuid_text(1),
                    "name": "Hades",
                    "sgdb_id": 5_255_016,
                    "imported": { "legacy_key": uuid_text(2), "seconds": 3600 },
                },
                { "local_game_id": uuid_text(3), "name": "Homebrew" },
            ],
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<ResolveRequest>(value).unwrap(),
            request
        );
        assert!(
            serde_json::from_value::<ResolveRequest>(json!({
                "games": [{ "local_game_id": uuid_text(1), "name": "x", "process_names": [] }],
            }))
            .is_err()
        );
    }

    #[test]
    fn resolve_results_are_tagged_by_status() {
        let (game, game_value) = user_game();
        let results = ResolveResponse {
            results: vec![
                ResolveResult::Mapped {
                    local_game_id: uuid(1),
                    user_game: game.clone(),
                },
                ResolveResult::NeedsDecision {
                    local_game_id: uuid(2),
                    candidates: vec![game],
                },
                ResolveResult::Rejected {
                    local_game_id: uuid(3),
                    code: crate::codes::GAMES_SGDB_UNKNOWN.to_owned(),
                },
            ],
        };
        let value = json!({
            "results": [
                { "status": "mapped", "local_game_id": uuid_text(1), "user_game": game_value },
                { "status": "needs_decision", "local_game_id": uuid_text(2), "candidates": [game_value] },
                { "status": "rejected", "local_game_id": uuid_text(3), "code": "games.sgdb_unknown" },
            ],
        });
        assert_eq!(serde_json::to_value(&results).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<ResolveResponse>(value).unwrap(),
            results
        );
        assert_eq!(results.results[2].local_game_id(), uuid(3));
    }

    #[test]
    fn map_request_has_exactly_one_flat_target() {
        let cases = [
            (
                MapTarget::UserGameId(uuid(7)),
                json!({ "user_game_id": uuid_text(7), "name": "Hades" }),
            ),
            (
                MapTarget::SgdbId(42),
                json!({ "sgdb_id": 42, "name": "Hades" }),
            ),
            (
                MapTarget::Unidentified,
                json!({ "unidentified": true, "name": "Hades" }),
            ),
        ];
        for (target, value) in cases {
            let request = MapRequest {
                target,
                name: "Hades".to_owned(),
                imported: None,
            };
            assert_eq!(serde_json::to_value(&request).unwrap(), value);
            assert_eq!(
                serde_json::from_value::<MapRequest>(value).unwrap(),
                request
            );
        }

        let with_offset = MapRequest {
            target: MapTarget::Unidentified,
            name: "Old game".to_owned(),
            imported: Some(ImportedOffset {
                legacy_key: uuid(2),
                seconds: 0,
            }),
        };
        let value = json!({
            "unidentified": true,
            "name": "Old game",
            "imported": { "legacy_key": uuid_text(2), "seconds": 0 },
        });
        assert_eq!(serde_json::to_value(&with_offset).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<MapRequest>(value).unwrap(),
            with_offset
        );

        for bad in [
            json!({ "name": "Hades" }),
            json!({ "unidentified": false, "name": "Hades" }),
            json!({ "sgdb_id": 42, "unidentified": true, "name": "Hades" }),
            json!({ "sgdb_id": 42, "user_game_id": uuid_text(7), "name": "Hades" }),
            json!({ "sgdb_id": 42 }),
            json!({ "sgdb_id": 42, "name": "Hades", "extra": 1 }),
            json!({ "sgdb_id": -1, "name": "Hades" }),
        ] {
            assert!(
                serde_json::from_value::<MapRequest>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn map_response_and_unidentified_user_games() {
        let (game, game_value) = user_game();
        let response = MapResponse {
            local_game_id: uuid(1),
            user_game: game,
        };
        let value = json!({ "local_game_id": uuid_text(1), "user_game": game_value });
        assert_eq!(serde_json::to_value(&response).unwrap(), value);

        let unidentified = UserGame {
            id: uuid(8),
            display_name: "Homebrew".to_owned(),
            game_id: None,
            sgdb_id: None,
            verified: false,
            created_at: WireTime::UNIX_EPOCH,
        };
        assert_eq!(
            serde_json::to_value(&unidentified).unwrap(),
            json!({
                "id": uuid_text(8),
                "display_name": "Homebrew",
                "game_id": null,
                "sgdb_id": null,
                "verified": false,
                "created_at": "1970-01-01T00:00:00.000Z",
            })
        );
    }
}
