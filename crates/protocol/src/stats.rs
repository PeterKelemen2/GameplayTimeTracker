//! Totals and daily stats of the web UI ([ADR 0048]). All routes need the cookie session.
//!
//! Totals count the user's own sessions of every visibility. Overlapping time within one user game counts once,
//! across devices and sources, and goes to tracked, then manual, then imported ([ADR 0010]). The all-time total adds
//! the imported offsets.
//!
//! [ADR 0010]: ../../../docs/decisions/0010-rankings-count-every-source.md
//! [ADR 0048]: ../../../docs/decisions/0048-the-m6-web-ui-games-sessions-stats-devices-consent.md

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::{UserGame, WireTime};

/// The most days of one [`DailyStatsQuery`], `from` and `to` included.
pub const STATS_DAILY_MAX_DAYS: u32 = 366;

/// Seconds by source, after the overlap rule. `offset` is the imported v2 playtime, which has no date.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SourceSeconds {
    pub tracked: u32,
    pub manual: u32,
    pub imported: u32,
    pub offset: u32,
}

impl SourceSeconds {
    /// The sum of the four, saturating.
    pub fn total(&self) -> u32 {
        self.tracked
            .saturating_add(self.manual)
            .saturating_add(self.imported)
            .saturating_add(self.offset)
    }
}

/// The all-time totals of one user game.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Totals {
    /// [`SourceSeconds::total`] of `sources`.
    pub total_seconds: u32,
    pub sources: SourceSeconds,
    /// The number of stored sessions.
    pub session_count: u32,
    /// The latest `ended_at`; `null` without sessions.
    pub last_played: Option<WireTime>,
}

/// `GET /api/v1/user-games/{id}`: the user game with its totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UserGameDetail {
    pub user_game: UserGame,
    pub totals: Totals,
}

/// The query of `GET /api/v1/stats/games`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct GameTotalsQuery {
    /// The browser's IANA time zone. An unknown zone is `422 validation.failed` with
    /// `validation.time_zone_unknown`.
    pub tz: String,
}

/// One entry of `GET /api/v1/stats/games` (a list, one per user game that is not deleted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GameTotals {
    pub user_game_id: Uuid,
    pub totals: Totals,
}

/// The query of `GET /api/v1/stats/daily`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct DailyStatsQuery {
    /// The first local day, `YYYY-MM-DD`.
    pub from: String,
    /// The last local day, `YYYY-MM-DD`, included. At most [`STATS_DAILY_MAX_DAYS`] days from `from`.
    pub to: String,
    /// The browser's IANA time zone; days start and end by its rules, DST included ([ADR 0022]).
    ///
    /// [ADR 0022]: ../../../docs/decisions/0022-time-zones-and-dst-for-stats.md
    pub tz: String,
}

/// The seconds of one user game on one day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GameSeconds {
    pub user_game_id: Uuid,
    pub seconds: u32,
}

/// One local day of [`DailyStats`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DailyStatsDay {
    /// `YYYY-MM-DD`.
    pub date: String,
    /// The games played that day; empty on a day without play. Imported offsets have no date and never appear.
    pub games: Vec<GameSeconds>,
}

/// The answer of `GET /api/v1/stats/daily`: every day from `from` to `to`, in order, also the empty ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DailyStats {
    pub days: Vec<DailyStatsDay>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn shapes_are_pinned() {
        let id = Uuid::from_bytes([4; 16]);
        let totals = Totals {
            total_seconds: 4600,
            sources: SourceSeconds {
                tracked: 3000,
                manual: 500,
                imported: 100,
                offset: 1000,
            },
            session_count: 3,
            last_played: Some("2026-12-18T10:00:00Z".parse().unwrap()),
        };
        assert_eq!(totals.sources.total(), totals.total_seconds);
        let value = json!({
            "user_game_id": id.to_string(),
            "totals": {
                "total_seconds": 4600,
                "sources": { "tracked": 3000, "manual": 500, "imported": 100, "offset": 1000 },
                "session_count": 3,
                "last_played": "2026-12-18T10:00:00.000Z",
            },
        });
        let entry = GameTotals {
            user_game_id: id,
            totals,
        };
        assert_eq!(serde_json::to_value(&entry).unwrap(), value);
        assert_eq!(serde_json::from_value::<GameTotals>(value).unwrap(), entry);

        let daily = DailyStats {
            days: vec![
                DailyStatsDay {
                    date: "2026-12-17".to_owned(),
                    games: vec![],
                },
                DailyStatsDay {
                    date: "2026-12-18".to_owned(),
                    games: vec![GameSeconds {
                        user_game_id: id,
                        seconds: 60,
                    }],
                },
            ],
        };
        let value = json!({
            "days": [
                { "date": "2026-12-17", "games": [] },
                { "date": "2026-12-18", "games": [{ "user_game_id": id.to_string(), "seconds": 60 }] },
            ],
        });
        assert_eq!(serde_json::to_value(&daily).unwrap(), value);
        assert_eq!(serde_json::from_value::<DailyStats>(value).unwrap(), daily);

        let query: DailyStatsQuery = serde_json::from_value(
            json!({ "from": "2026-12-12", "to": "2026-12-18", "tz": "Europe/Budapest" }),
        )
        .unwrap();
        assert_eq!(query.tz, "Europe/Budapest");
        assert!(
            serde_json::from_value::<DailyStatsQuery>(json!({ "from": "a", "to": "b" })).is_err()
        );
    }
}
