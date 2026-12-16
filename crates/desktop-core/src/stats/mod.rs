//! Playtime stats: the daily chart and the all-time totals (docs/architecture/desktop.md § Stats,
//! [ADR 0022]).
//!
//! - [`Stats::daily`] (`stats_daily`) splits each session at the start of each local day in the
//!   zone the page sends, and sums per day in milliseconds. A day runs from the first instant of its
//!   date to the first instant of the next date, so it is 23, 24 or 25 h long (23.5 or 24.5 h in
//!   Lord Howe). A running session counts up to `as_of`, read once per call. `imported_seconds`
//!   never counts in a day ([ADR 0009]).
//! - [`Stats::totals`] (`stats_totals`) reads the `game_totals` view, the one place that computes a
//!   total. Like the view, it counts ended sessions and `imported_seconds`; the UI adds the running
//!   time from its own clock.
//! - Sessions of soft-deleted games count nowhere, as in the library. Only `stats_daily` with the
//!   `game_id` of a deleted game shows that game's days, for a later trash view.
//!
//! **The session query.** It takes the sessions of the local user that start before the end of the
//! range and end after its start (or still run), from the `(local_user_id, started_at)` index, or
//! the `(game_id, started_at)` index with a game filter. The scan is bounded above by the end of
//! the range, but not below: a tracked session (or one that crash recovery closed) has no maximum
//! length, so a lower bound such as "7 days before `from`" could miss one. The scan therefore reads
//! every older session's row once, at about 100 bytes each: a few thousand rows for years of daily
//! play.
//!
//! [ADR 0009]: ../../../docs/decisions/0009-legacy-import-v2-only-with-last-session.md
//! [ADR 0022]: ../../../docs/decisions/0022-time-zones-and-dst-for-stats.md

mod days;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

pub use self::days::{MAX_DAYS, MAX_ZONE_NAME_LEN};
use crate::db;
use crate::error::{CoreError, CoreResult, Entity};
use crate::ids::{GameId, LocalUserId};
use crate::model::Timestamp;

/// The sessions of the local user (`?1`) that overlap `[?3, ?2)`, for every game that is not
/// deleted. See the module documentation for the index it uses.
const ALL_SESSIONS: &str = "SELECT s.started_at, s.ended_at FROM game_session AS s
     JOIN game AS g ON g.id = s.game_id
     WHERE s.local_user_id = ?1
       AND s.started_at < ?2 AND (s.ended_at IS NULL OR s.ended_at > ?3)
       AND g.is_deleted = 0";

/// [`ALL_SESSIONS`] for one game (`?1`), deleted or not, of the local user (`?2`), overlapping
/// `[?4, ?3)`.
const GAME_SESSIONS: &str = "SELECT started_at, ended_at FROM game_session
     WHERE game_id = ?1 AND local_user_id = ?2
       AND started_at < ?3 AND (ended_at IS NULL OR ended_at > ?4)";

/// The result of `stats_daily`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DailyStats {
    /// The time a running session counted up to, in epoch milliseconds.
    pub as_of: Timestamp,
    /// One entry per date from `from` to `to`, in order, also for days with no playtime.
    pub days: Vec<DayPlaytime>,
}

/// The playtime of one local day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DayPlaytime {
    /// The local date, `YYYY-MM-DD`.
    pub date: String,
    /// The milliseconds played on that day. The UI rounds only when it shows them.
    pub ms: i64,
}

/// The result of `stats_totals`: every game that is not deleted, and their sum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct StatsTotals {
    pub total_seconds: i64,
    pub session_seconds: i64,
    pub imported_seconds: i64,
    pub games: Vec<GameTotals>,
}

/// One row of the `game_totals` view. `total_seconds = session_seconds + imported_seconds`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct GameTotals {
    pub game_id: GameId,
    pub total_seconds: i64,
    /// The ended sessions, summed in milliseconds and then truncated to whole seconds once.
    pub session_seconds: i64,
    /// The legacy playtime with no sessions behind it ([ADR 0009]).
    ///
    /// [ADR 0009]: ../../../docs/decisions/0009-legacy-import-v2-only-with-last-session.md
    pub imported_seconds: i64,
}

/// The stats service (`stats_*`).
#[derive(Debug, Clone)]
pub struct Stats {
    pool: SqlitePool,
    local_user_id: LocalUserId,
}

impl Stats {
    pub(crate) const fn new(pool: SqlitePool, local_user_id: LocalUserId) -> Self {
        Self {
            pool,
            local_user_id,
        }
    }

    /// The playtime per local day from `from` to `to` (both `YYYY-MM-DD`, both included, at most
    /// [`MAX_DAYS`] days) in the IANA zone `time_zone`, for every game that is not deleted, or for
    /// `game_id` only (a deleted game too).
    ///
    /// # Errors
    ///
    /// `validation.invalid` (with the field) for a bad date, `from > to`, a range over the cap, or
    /// a zone name that is not in the time zone database; `game.not_found` for an unknown game.
    pub async fn daily(
        &self,
        from: &str,
        to: &str,
        time_zone: &str,
        game_id: Option<GameId>,
    ) -> CoreResult<DailyStats> {
        self.daily_as_of(from, to, time_zone, game_id, db::now())
            .await
    }

    /// [`daily`](Self::daily) with `now` given, for tests.
    pub(crate) async fn daily_as_of(
        &self,
        from: &str,
        to: &str,
        time_zone: &str,
        game_id: Option<GameId>,
        now: Timestamp,
    ) -> CoreResult<DailyStats> {
        let from = days::parse_date("from", from)?;
        let to = days::parse_date("to", to)?;
        let zone = days::parse_time_zone(time_zone)?;
        let (dates, starts) = days::day_starts(from, to, &zone)?;
        let (Some(&range_start), Some(&range_end)) = (starts.first(), starts.last()) else {
            return Err(CoreError::Internal {
                detail: "a stats range without days".to_owned(),
            });
        };

        let rows: Vec<(Timestamp, Option<Timestamp>)> = if let Some(game_id) = game_id {
            let found: Option<i64> = sqlx::query_scalar("SELECT 1 FROM game WHERE id = ?1")
                .bind(game_id)
                .fetch_optional(&self.pool)
                .await?;
            if found.is_none() {
                return Err(CoreError::not_found(Entity::Game, game_id));
            }
            sqlx::query_as(GAME_SESSIONS)
                .bind(game_id)
                .bind(self.local_user_id)
                .bind(range_end)
                .bind(range_start)
                .fetch_all(&self.pool)
                .await?
        } else {
            sqlx::query_as(ALL_SESSIONS)
                .bind(self.local_user_id)
                .bind(range_end)
                .bind(range_start)
                .fetch_all(&self.pool)
                .await?
        };

        // A running session counts up to `now`; one that starts after `now` (a clock that moved
        // back) counts nothing.
        let intervals = rows
            .into_iter()
            .map(|(started_at, ended_at)| (started_at, ended_at.unwrap_or(now)));
        let totals = days::split(&starts, intervals);
        Ok(DailyStats {
            as_of: now,
            days: dates
                .into_iter()
                .zip(totals)
                .map(|(date, ms)| DayPlaytime {
                    date: days::format_date(date),
                    ms,
                })
                .collect(),
        })
    }

    /// The all-time totals of every game that is not deleted, in the order the games were added,
    /// and their sum.
    ///
    /// # Errors
    ///
    /// `internal.database` when the query fails.
    pub async fn totals(&self) -> CoreResult<StatsTotals> {
        let rows: Vec<(GameId, i64, i64, i64)> = sqlx::query_as(
            "SELECT t.game_id, t.session_ms / 1000, t.imported_seconds, t.total_seconds
             FROM game_totals AS t
             JOIN game AS g ON g.id = t.game_id
             WHERE g.is_deleted = 0
             ORDER BY g.created_at, g.id",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut totals = StatsTotals {
            total_seconds: 0,
            session_seconds: 0,
            imported_seconds: 0,
            games: Vec::with_capacity(rows.len()),
        };
        for (game_id, session_seconds, imported_seconds, total_seconds) in rows {
            totals.total_seconds = totals.total_seconds.saturating_add(total_seconds);
            totals.session_seconds = totals.session_seconds.saturating_add(session_seconds);
            totals.imported_seconds = totals.imported_seconds.saturating_add(imported_seconds);
            totals.games.push(GameTotals {
                game_id,
                total_seconds,
                session_seconds,
                imported_seconds,
            });
        }
        Ok(totals)
    }
}
