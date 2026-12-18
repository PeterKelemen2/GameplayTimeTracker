//! The SGDB proxy's answers: `GET /api/v1/sgdb/search?term=` (a list) and `GET /api/v1/sgdb/games/{sgdb_id}`
//! ([ADR 0046]). Cookie or bearer.
//!
//! [ADR 0046]: ../../../docs/decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md

use serde::{Deserialize, Serialize};
use specta::Type;

/// The most characters of a search term, after trim.
pub const SGDB_TERM_MAX_CHARS: usize = 100;

/// One SteamGridDB game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SgdbGame {
    /// The SGDB game ID. At most [`MAX_SGDB_ID`](crate::MAX_SGDB_ID).
    #[specta(type = u32)]
    pub id: u64,
    pub name: String,
    pub release_year: Option<i32>,
    /// SGDB's own `verified` flag for the game.
    pub verified: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn shape_is_pinned() {
        let game = SgdbGame {
            id: 5_255_016,
            name: "Hades".to_owned(),
            release_year: Some(2020),
            verified: true,
        };
        let value =
            json!({ "id": 5_255_016, "name": "Hades", "release_year": 2020, "verified": true });
        assert_eq!(serde_json::to_value(&game).unwrap(), value);
        assert_eq!(serde_json::from_value::<SgdbGame>(value).unwrap(), game);
    }
}
