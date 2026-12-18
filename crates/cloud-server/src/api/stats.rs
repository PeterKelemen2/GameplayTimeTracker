//! The user's own stats ([ADR 0048]), cookie only: `GET /api/v1/user-games/{id}`, `GET /api/v1/stats/games` and
//! `GET /api/v1/stats/daily`. Every query is scoped by the user; another user's or a deleted user game is `404`.
//!
//! - **Totals** count the user's sessions of every visibility. Within one user game the overlap rule of [ADR 0010]
//!   applies ([`stats::attribute`]); each source is rounded down to whole seconds, and the total is their sum plus the
//!   imported offsets. `session_count` counts the stored rows, `last_played` is the latest `ended_at`.
//! - **Daily**: `from` and `to` are `YYYY-MM-DD`, both included, at most 366 days, in the IANA zone `tz` (bundled
//!   database, DST included, [ADR 0022]). Each game's sessions are merged first, so overlapping play counts once, then
//!   split into the local days. Offsets have no date and never appear. Every day is listed; a game appears on a day
//!   with at least one whole second. The query reads only sessions that can overlap the range: sessions last at most
//!   7 days, so `started_at > start − 7 days` bounds it on the `(user_id, started_at)` index.
//! - `GET /api/v1/stats/games?tz=` checks `tz` like the daily stats, but all-time totals have no day boundary, so it
//!   changes nothing in the answer.
//!
//! Errors: a bad date is `validation.invalid_body` on its field, `from` after `to` or more than 366 days
//! `validation.out_of_range`, an unknown zone `validation.time_zone_unknown` on `tz`.
//!
//! [ADR 0010]: ../../../../docs/decisions/0010-rankings-count-every-source.md
//! [ADR 0022]: ../../../../docs/decisions/0022-time-zones-and-dst-for-stats.md
//! [ADR 0048]: ../../../../docs/decisions/0048-the-m6-web-ui-games-sessions-stats-devices-consent.md

use std::collections::{BTreeMap, HashMap};

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
};
use protocol::{
    DailyStats, DailyStatsDay, DailyStatsQuery, GameSeconds, GameTotals, GameTotalsQuery,
    SessionSource, SourceSeconds, Totals, UserGameDetail, WireTime,
};
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    AppState,
    auth::AuthUser,
    error::{ApiError, FieldError, FieldErrors},
    games,
    stats::{self, Interval, Millis},
};

fn millis(time: OffsetDateTime) -> Millis {
    i64::try_from(time.unix_timestamp_nanos() / 1_000_000).unwrap_or(i64::MAX)
}

fn instant(ms: Millis) -> Result<OffsetDateTime, ApiError> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .map_err(|error| ApiError::internal(anyhow::anyhow!("{error}")))
}

fn query_error(_: QueryRejection) -> ApiError {
    ApiError::field("query", FieldError::InvalidBody)
}

#[derive(Default)]
struct Acc {
    intervals: Vec<Interval>,
    count: u32,
    last: Option<OffsetDateTime>,
    offset: i64,
}

/// The totals of the user's user games (all, or one), by user game ID. A user game without sessions or offsets has
/// no entry.
async fn totals(
    conn: &mut PgConnection,
    user_id: Uuid,
    only: Option<Uuid>,
) -> Result<HashMap<Uuid, Totals>, ApiError> {
    let rows: Vec<(Uuid, OffsetDateTime, OffsetDateTime, String)> = sqlx::query_as(
        "SELECT user_game_id, started_at, ended_at, source FROM game_sessions
         WHERE user_id = $1 AND ($2::uuid IS NULL OR user_game_id = $2)",
    )
    .bind(user_id)
    .bind(only)
    .fetch_all(&mut *conn)
    .await?;
    let offsets: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT user_game_id, sum(seconds)::bigint FROM imported_offsets
         WHERE user_id = $1 AND ($2::uuid IS NULL OR user_game_id = $2)
         GROUP BY user_game_id",
    )
    .bind(user_id)
    .bind(only)
    .fetch_all(&mut *conn)
    .await?;

    let mut by_game: HashMap<Uuid, Acc> = HashMap::new();
    for (user_game, started_at, ended_at, source) in rows {
        let acc = by_game.entry(user_game).or_default();
        acc.intervals.push(Interval {
            start: millis(started_at),
            end: millis(ended_at),
            // The column's CHECK allows only the three.
            source: SessionSource::parse(&source).unwrap_or(SessionSource::Tracked),
        });
        acc.count = acc.count.saturating_add(1);
        acc.last = acc.last.max(Some(ended_at));
    }
    for (user_game, seconds) in offsets {
        by_game.entry(user_game).or_default().offset = seconds;
    }
    by_game
        .into_iter()
        .map(|(user_game, acc)| {
            let split = stats::attribute(&acc.intervals);
            let sources = SourceSeconds {
                tracked: stats::seconds(split.tracked),
                manual: stats::seconds(split.manual),
                imported: stats::seconds(split.imported),
                offset: u32::try_from(acc.offset.max(0)).unwrap_or(u32::MAX),
            };
            let last_played = acc
                .last
                .map(|time| {
                    WireTime::try_from(time)
                        .map_err(|error| ApiError::internal(anyhow::anyhow!("{error}")))
                })
                .transpose()?;
            Ok((
                user_game,
                Totals {
                    total_seconds: sources.total(),
                    sources,
                    session_count: acc.count,
                    last_played,
                },
            ))
        })
        .collect()
}

/// `GET /api/v1/user-games/{id}` (cookie): the user game with its totals.
pub async fn user_game(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
) -> Result<Json<UserGameDetail>, ApiError> {
    let id = Uuid::try_parse(&id).map_err(|_| ApiError::NotFound)?;
    let mut conn = state.db().acquire().await?;
    let user_game = games::load_user_game(&mut conn, user.user.id, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let totals = totals(&mut conn, user.user.id, Some(id))
        .await?
        .remove(&id)
        .unwrap_or_default();
    Ok(Json(UserGameDetail { user_game, totals }))
}

/// `GET /api/v1/stats/games?tz=` (cookie): the totals of every user game that is not deleted, in the order of the
/// user games list.
pub async fn game_totals(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    query: Result<Query<GameTotalsQuery>, QueryRejection>,
) -> Result<Json<Vec<GameTotals>>, ApiError> {
    let Query(query) = query.map_err(query_error)?;
    stats::time_zone(&query.tz).map_err(|error| ApiError::field("tz", error))?;
    let mut conn = state.db().acquire().await?;
    let user_games = games::list_user_games(&mut conn, user.user.id).await?;
    let mut totals = totals(&mut conn, user.user.id, None).await?;
    Ok(Json(
        user_games
            .into_iter()
            .map(|game| GameTotals {
                user_game_id: game.id,
                totals: totals.remove(&game.id).unwrap_or_default(),
            })
            .collect(),
    ))
}

/// `GET /api/v1/stats/daily?from=&to=&tz=` (cookie): seconds per local day and per user game.
pub async fn daily(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    query: Result<Query<DailyStatsQuery>, QueryRejection>,
) -> Result<Json<DailyStats>, ApiError> {
    let Query(query) = query.map_err(query_error)?;
    let mut errors = FieldErrors::new();
    let from = stats::parse_date(&query.from)
        .map_err(|e| errors.insert("from", e))
        .ok();
    let to = stats::parse_date(&query.to)
        .map_err(|e| errors.insert("to", e))
        .ok();
    let zone = stats::time_zone(&query.tz)
        .map_err(|e| errors.insert("tz", e))
        .ok();
    let (Some(from), Some(to), Some(zone)) = (from, to, zone) else {
        return Err(ApiError::Validation(errors));
    };
    let (dates, starts) = stats::day_starts(from, to, &zone)
        .map_err(|(field, error)| ApiError::field(field, error))?;
    let (Some(&first), Some(&last)) = (starts.first(), starts.last()) else {
        return Err(ApiError::internal(anyhow::anyhow!("a range without days")));
    };

    let rows: Vec<(Uuid, OffsetDateTime, OffsetDateTime)> = sqlx::query_as(
        "SELECT s.user_game_id, s.started_at, s.ended_at FROM game_sessions s
         JOIN user_games ug ON ug.id = s.user_game_id AND ug.deleted_at IS NULL
         WHERE s.user_id = $1
           AND s.started_at > $2 - interval '7 days'
           AND s.started_at < $3
           AND s.ended_at > $2",
    )
    .bind(user.user.id)
    .bind(instant(first)?)
    .bind(instant(last)?)
    .fetch_all(state.db())
    .await?;
    let mut by_game: BTreeMap<Uuid, Vec<(Millis, Millis)>> = BTreeMap::new();
    for (user_game, started_at, ended_at) in rows {
        by_game
            .entry(user_game)
            .or_default()
            .push((millis(started_at), millis(ended_at)));
    }
    let mut days: Vec<DailyStatsDay> = dates
        .iter()
        .map(|&date| DailyStatsDay {
            date: stats::format_date(date),
            games: Vec::new(),
        })
        .collect();
    for (user_game_id, intervals) in by_game {
        let per_day = stats::split(&starts, stats::union(intervals));
        for (day, ms) in days.iter_mut().zip(per_day) {
            let seconds = stats::seconds(ms);
            if seconds > 0 {
                day.games.push(GameSeconds {
                    user_game_id,
                    seconds,
                });
            }
        }
    }
    Ok(Json(DailyStats { days }))
}
