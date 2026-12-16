//! Tests of the daily split ([ADR 0022] § Tests) and of the stats service. Every test names its
//! zone, so none depends on the zone of the machine that runs it. On Windows the zones come from
//! the bundled database, on Linux from the system's.
//!
//! [ADR 0022]: ../../../docs/decisions/0022-time-zones-and-dst-for-stats.md

use std::str::FromStr;

use super::days::{self, MAX_DAYS};
use super::*;
use crate::Core;
use crate::db::testing::insert_game;
use crate::error::ErrorPayload;
use crate::ids::SessionId;

const MIN: i64 = 60_000;
const H: i64 = 60 * MIN;

/// An instant written with its offset, in epoch milliseconds: unambiguous in any zone.
fn at(text: &str) -> Timestamp {
    jiff::Timestamp::from_str(text)
        .expect("RFC 3339 instant")
        .as_millisecond()
}

/// The milliseconds per day from `from` to `to` in `zone` for the given sessions, through the same
/// pure functions as the service.
fn split_in(zone: &str, from: &str, to: &str, sessions: &[(Timestamp, Timestamp)]) -> Vec<i64> {
    let zone = days::parse_time_zone(zone).expect("zone");
    let from = days::parse_date("from", from).expect("from");
    let to = days::parse_date("to", to).expect("to");
    let (_, starts) = days::day_starts(from, to, &zone).expect("day starts");
    days::split(&starts, sessions.iter().copied())
}

/// The length of each day from `from` to `to` in `zone`.
fn day_lengths(zone: &str, from: &str, to: &str) -> Vec<i64> {
    let zone = days::parse_time_zone(zone).expect("zone");
    let from = days::parse_date("from", from).expect("from");
    let to = days::parse_date("to", to).expect("to");
    let (_, starts) = days::day_starts(from, to, &zone).expect("day starts");
    starts.windows(2).map(|w| w[1] - w[0]).collect()
}

/// The start of `date` in `zone`.
fn start(zone: &str, date: &str) -> Timestamp {
    let zone = days::parse_time_zone(zone).expect("zone");
    let date = days::parse_date("from", date).expect("date");
    let (_, starts) = days::day_starts(date, date, &zone).expect("day starts");
    starts[0]
}

fn field_of(error: &CoreError) -> Option<&str> {
    match error {
        CoreError::Validation { field, .. } => field.as_deref(),
        _ => None,
    }
}

#[track_caller]
fn assert_invalid(result: CoreResult<impl std::fmt::Debug>, field: &str) {
    let error = result.expect_err("refused");
    assert_eq!(error.code(), "validation.invalid", "{error:?}");
    assert_eq!(field_of(&error), Some(field), "{error:?}");
}

// ---- Day lengths and day starts ----

#[test]
fn berlin_has_a_23_hour_day_in_march_and_a_25_hour_day_in_october() {
    assert_eq!(
        day_lengths("Europe/Berlin", "2025-03-29", "2025-03-31"),
        [24 * H, 23 * H, 24 * H]
    );
    assert_eq!(
        day_lengths("Europe/Berlin", "2025-10-25", "2025-10-27"),
        [24 * H, 25 * H, 24 * H]
    );
    // 01:30 CET to 03:30 CEST is one real hour, across the gap from 02:00 to 03:00.
    let session = (
        at("2025-03-30T01:30:00+01:00"),
        at("2025-03-30T03:30:00+02:00"),
    );
    assert_eq!(
        split_in("Europe/Berlin", "2025-03-30", "2025-03-30", &[session]),
        [H]
    );
    // 02:30 CEST to 02:30 CET is one real hour, inside the repeated hour.
    let session = (
        at("2025-10-26T02:30:00+02:00"),
        at("2025-10-26T02:30:00+01:00"),
    );
    assert_eq!(
        split_in("Europe/Berlin", "2025-10-26", "2025-10-26", &[session]),
        [H]
    );
}

#[test]
fn new_york_has_a_23_hour_day_in_march_and_a_25_hour_day_in_november() {
    assert_eq!(
        day_lengths("America/New_York", "2025-03-08", "2025-03-10"),
        [24 * H, 23 * H, 24 * H]
    );
    assert_eq!(
        day_lengths("America/New_York", "2025-11-01", "2025-11-03"),
        [24 * H, 25 * H, 24 * H]
    );
    assert_eq!(
        start("America/New_York", "2025-03-09"),
        at("2025-03-09T00:00:00-05:00")
    );
    assert_eq!(
        start("America/New_York", "2025-11-03"),
        at("2025-11-03T00:00:00-05:00")
    );
}

#[test]
fn santiago_september_day_has_no_midnight_and_starts_at_one() {
    // On 2025-09-07 the clocks jump from 00:00 to 01:00.
    assert_eq!(
        start("America/Santiago", "2025-09-07"),
        at("2025-09-07T01:00:00-03:00")
    );
    assert_eq!(
        day_lengths("America/Santiago", "2025-09-06", "2025-09-08"),
        [24 * H, 23 * H, 24 * H]
    );
    // 22:00 on the 6th to 03:00 on the 7th is 4 real hours: 2 h, then 01:00 to 03:00.
    let session = (
        at("2025-09-06T22:00:00-04:00"),
        at("2025-09-07T03:00:00-03:00"),
    );
    let split = split_in("America/Santiago", "2025-09-06", "2025-09-07", &[session]);
    assert_eq!(split, [2 * H, 2 * H]);
    assert_eq!(split.iter().sum::<i64>(), session.1 - session.0);
}

#[test]
fn santiago_april_day_before_the_midnight_fold_is_25_hours() {
    // On 2025-04-06 at 00:00 -03 the clocks go back to 23:00 -04 on the 5th.
    assert_eq!(
        day_lengths("America/Santiago", "2025-04-04", "2025-04-06"),
        [24 * H, 25 * H, 24 * H]
    );
    assert_eq!(
        start("America/Santiago", "2025-04-06"),
        at("2025-04-06T00:00:00-04:00")
    );
    // From 23:30 -03 to 00:30 -04: 2 h, both on the 5th, then 30 min on the 6th.
    let session = (
        at("2025-04-05T23:30:00-03:00"),
        at("2025-04-06T00:30:00-04:00"),
    );
    assert_eq!(
        split_in("America/Santiago", "2025-04-05", "2025-04-06", &[session]),
        [3 * H / 2, H / 2]
    );
}

#[test]
fn lord_howe_has_half_hour_changes() {
    assert_eq!(
        day_lengths("Australia/Lord_Howe", "2025-04-05", "2025-04-07"),
        [24 * H, 24 * H + 30 * MIN, 24 * H]
    );
    assert_eq!(
        day_lengths("Australia/Lord_Howe", "2025-10-04", "2025-10-06"),
        [24 * H, 23 * H + 30 * MIN, 24 * H]
    );
}

#[test]
fn utc_days_are_always_24_hours() {
    assert!(
        day_lengths("UTC", "2024-01-01", "2024-12-31")
            .iter()
            .all(|&ms| ms == 24 * H)
    );
}

// ---- The split ----

#[test]
fn session_from_22_to_03_gives_2_and_3_hours() {
    let session = (
        at("2025-06-10T22:00:00+02:00"),
        at("2025-06-11T03:00:00+02:00"),
    );
    assert_eq!(
        split_in("Europe/Berlin", "2025-06-10", "2025-06-11", &[session]),
        [2 * H, 3 * H]
    );
}

#[test]
fn session_across_midnight_and_a_dst_change() {
    // New York, the night of the fall-back: 22:00 EDT to 03:00 EST is 6 real hours.
    let session = (
        at("2025-11-01T22:00:00-04:00"),
        at("2025-11-02T03:00:00-05:00"),
    );
    let split = split_in("America/New_York", "2025-11-01", "2025-11-02", &[session]);
    assert_eq!(split, [2 * H, 4 * H]);
    assert_eq!(split.iter().sum::<i64>(), session.1 - session.0);

    // Berlin, the night of the spring-forward: 23:00 CET to 04:00 CEST is 4 real hours.
    let session = (
        at("2025-03-29T23:00:00+01:00"),
        at("2025-03-30T04:00:00+02:00"),
    );
    let split = split_in("Europe/Berlin", "2025-03-29", "2025-03-30", &[session]);
    assert_eq!(split, [H, 3 * H]);
    assert_eq!(split.iter().sum::<i64>(), session.1 - session.0);
}

#[test]
fn session_of_several_days_fills_each_day_in_between() {
    let session = (
        at("2025-03-28T12:00:00+01:00"),
        at("2025-04-01T12:00:00+02:00"),
    );
    let split = split_in("Europe/Berlin", "2025-03-27", "2025-04-02", &[session]);
    assert_eq!(split, [0, 12 * H, 24 * H, 23 * H, 24 * H, 12 * H, 0]);
    assert_eq!(split.iter().sum::<i64>(), session.1 - session.0);
}

#[test]
fn session_ending_exactly_at_a_day_start_adds_nothing_to_that_day() {
    let session = (
        at("2025-06-10T20:00:00+02:00"),
        at("2025-06-11T00:00:00+02:00"),
    );
    assert_eq!(
        split_in("Europe/Berlin", "2025-06-10", "2025-06-11", &[session]),
        [4 * H, 0]
    );
    // And one that starts exactly at a day start belongs to that day only.
    let session = (
        at("2025-06-11T00:00:00+02:00"),
        at("2025-06-11T01:00:00+02:00"),
    );
    assert_eq!(
        split_in("Europe/Berlin", "2025-06-10", "2025-06-11", &[session]),
        [0, H]
    );
}

#[test]
fn parts_outside_the_range_and_empty_or_reversed_sessions_add_nothing() {
    let sessions = [
        // Starts a year before the range and ends in it.
        (at("2024-06-10T00:00:00Z"), at("2025-06-10T01:00:00Z")),
        // Ends after the range.
        (at("2025-06-11T23:00:00Z"), at("2025-06-12T05:00:00Z")),
        // Empty, reversed, and all before or all after.
        (at("2025-06-10T05:00:00Z"), at("2025-06-10T05:00:00Z")),
        (at("2025-06-10T06:00:00Z"), at("2025-06-10T05:00:00Z")),
        (at("2025-01-01T00:00:00Z"), at("2025-01-01T05:00:00Z")),
        (at("2026-01-01T00:00:00Z"), at("2026-01-01T05:00:00Z")),
        // Far in the future, up to the largest timestamp.
        (i64::MAX - H, i64::MAX),
        (at("2025-06-11T22:00:00Z"), i64::MAX),
        (i64::MIN, at("2025-06-10T00:30:00Z")),
    ];
    assert_eq!(
        split_in("UTC", "2025-06-10", "2025-06-11", &sessions),
        [H + 30 * MIN, 3 * H]
    );
}

#[test]
fn many_overlapping_sessions_sum_exactly() {
    // 1000 sessions of 10 min 0.001 s each, one every 7 min, across a DST night and several
    // midnights (as several games running at once).
    let begin = at("2025-03-29T12:00:00+01:00");
    let sessions: Vec<_> = (0..1000)
        .map(|i| (begin + i * 7 * MIN, begin + i * 7 * MIN + 10 * MIN + 1))
        .collect();
    let split = split_in("Europe/Berlin", "2025-03-28", "2025-04-05", &sessions);
    assert_eq!(split.iter().sum::<i64>(), 1000 * (10 * MIN + 1));
}

// ---- Input checks ----

#[test]
fn bad_dates_are_refused() {
    for bad in [
        "",
        "2025-02-29",
        "2025-13-01",
        "2025-00-10",
        "2025-01-00",
        "2025-01-32",
        "2025-1-01",
        "25-01-01",
        "02025-01-01",
        "+2025-01-01",
        "-2025-01-01",
        "2025-01-01T00:00",
        "2025-01-01Z",
        "2025-01-01+02:00",
        "2025-W01-1",
        "2025-001",
        "2025/01/01",
        " 2025-01-01",
        "2025-01-01 ",
        "2025-01-01\0",
        "\u{ff12}\u{ff10}\u{ff12}\u{ff15}-01-01",
        "2025-0١-01",
    ] {
        assert_invalid(days::parse_date("from", bad), "from");
    }
    assert!(days::parse_date("from", "2024-02-29").is_ok());
    assert!(days::parse_date("from", "0000-01-01").is_ok());
    assert_eq!(
        days::format_date(days::parse_date("from", "0042-03-04").expect("date")),
        "0042-03-04"
    );
}

#[test]
fn bad_zone_names_are_refused() {
    let long = "A".repeat(65);
    let long_valid_looking = format!("Europe/{}", "B".repeat(60));
    for bad in [
        "",
        "EST5EDT,M3.2.0,M11.1.0",
        "CET-1CEST,M3.5.0,M10.5.0/3",
        "+02:00",
        "-05:00",
        "+0200",
        "UTC+2",
        "../../etc/passwd",
        "../etc",
        "Europe/../Europe/Berlin",
        "/etc/localtime",
        "/usr/share/zoneinfo/Europe/Berlin",
        "Europe\\Berlin",
        "C:\\Windows\\System32",
        "Europe/Berlin\0",
        "Europe/Berlin\n",
        "Europe/Berlin\u{7f}",
        "Europe/Berlin ",
        " Europe/Berlin",
        "Europe/Berlín",
        "Europe/Nowhere",
        "Europe/",
        "Etc/Unknown",
        long.as_str(),
        long_valid_looking.as_str(),
    ] {
        assert_invalid(days::parse_time_zone(bad), "time_zone");
    }
    for good in [
        "UTC",
        "Europe/Berlin",
        "europe/berlin",
        "America/Argentina/Buenos_Aires",
        "America/Port-au-Prince",
        "Etc/GMT+2",
    ] {
        assert!(days::parse_time_zone(good).is_ok(), "{good}");
    }
}

#[test]
fn range_checks() {
    let zone = days::parse_time_zone("UTC").expect("zone");
    let date = |text| days::parse_date("from", text).expect("date");
    let (dates, starts) =
        days::day_starts(date("2024-01-01"), date("2024-12-31"), &zone).expect("366 days");
    assert_eq!(dates.len(), MAX_DAYS);
    assert_eq!(starts.len(), MAX_DAYS + 1);
    assert_invalid(
        days::day_starts(date("2024-01-01"), date("2025-01-01"), &zone),
        "to",
    );
    assert_invalid(
        days::day_starts(date("2025-01-02"), date("2025-01-01"), &zone),
        "from",
    );
    assert_invalid(
        days::day_starts(date("0000-01-01"), date("9999-12-31"), &zone),
        "to",
    );
    // The last date has no next day to end it.
    assert_invalid(
        days::day_starts(date("9999-12-31"), date("9999-12-31"), &zone),
        "to",
    );
    let (dates, _) = days::day_starts(date("2025-06-10"), date("2025-06-10"), &zone).expect("one");
    assert_eq!(dates.len(), 1);
}

// ---- The service ----

async fn core() -> Core {
    Core::open_temporary().await.expect("open core")
}

async fn add_session(
    core: &Core,
    game_id: GameId,
    started_at: Timestamp,
    ended_at: Option<Timestamp>,
) {
    sqlx::query(
        "INSERT INTO game_session (id, game_id, local_user_id, started_at, ended_at, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 0)",
    )
    .bind(SessionId::generate())
    .bind(game_id)
    .bind(core.local_user_id())
    .bind(started_at)
    .bind(ended_at)
    .execute(core.pool())
    .await
    .expect("insert session");
}

async fn set_imported(core: &Core, game_id: GameId, seconds: i64) {
    sqlx::query("UPDATE game SET imported_seconds = ?2 WHERE id = ?1")
        .bind(game_id)
        .bind(seconds)
        .execute(core.pool())
        .await
        .expect("set imported_seconds");
}

fn ms_of(stats: &DailyStats) -> Vec<i64> {
    stats.days.iter().map(|d| d.ms).collect()
}

#[tokio::test]
async fn daily_lists_every_date_also_with_no_playtime() {
    let core = core().await;
    let now = at("2025-06-20T12:00:00Z");
    let stats = core
        .stats()
        .daily_as_of("2025-06-10", "2025-06-12", "Europe/Berlin", None, now)
        .await
        .expect("daily");
    assert_eq!(stats.as_of, now);
    let dates: Vec<&str> = stats.days.iter().map(|d| d.date.as_str()).collect();
    assert_eq!(dates, ["2025-06-10", "2025-06-11", "2025-06-12"]);
    assert_eq!(ms_of(&stats), [0, 0, 0]);
}

#[tokio::test]
async fn daily_sums_games_counts_running_sessions_and_skips_imported_seconds() {
    let core = core().await;
    let a = insert_game(&core, "A").await;
    let b = insert_game(&core, "B").await;
    set_imported(&core, a, 100 * 3600).await;
    // A: 22:00 to 03:00 Berlin time.
    add_session(
        &core,
        a,
        at("2025-06-10T22:00:00+02:00"),
        Some(at("2025-06-11T03:00:00+02:00")),
    )
    .await;
    // B: running since 23:00 on the 11th; now is 01:30 on the 12th.
    add_session(&core, b, at("2025-06-11T23:00:00+02:00"), None).await;
    // B: running, but it starts after `now` (a clock that moved back): nothing.
    add_session(&core, b, at("2025-06-12T05:00:00+02:00"), None).await;
    // A: a long tracked session that started weeks before the range (no 7-day bound).
    add_session(
        &core,
        a,
        at("2025-05-01T00:00:00+02:00"),
        Some(at("2025-06-10T01:00:00+02:00")),
    )
    .await;
    // A: far in the future, and long before.
    add_session(&core, a, i64::MAX - H, Some(i64::MAX)).await;
    add_session(&core, a, 0, Some(H)).await;

    let now = at("2025-06-12T01:30:00+02:00");
    let stats = core
        .stats()
        .daily_as_of("2025-06-10", "2025-06-13", "Europe/Berlin", None, now)
        .await
        .expect("daily");
    assert_eq!(stats.as_of, now);
    assert_eq!(ms_of(&stats), [3 * H, 4 * H, 3 * H / 2, 0]);

    // The game filter.
    let only_b = core
        .stats()
        .daily_as_of("2025-06-10", "2025-06-13", "Europe/Berlin", Some(b), now)
        .await
        .expect("daily for B");
    assert_eq!(ms_of(&only_b), [0, H, 3 * H / 2, 0]);

    // The same instants in another zone fall on other dates.
    let tokyo = core
        .stats()
        .daily_as_of("2025-06-10", "2025-06-13", "Asia/Tokyo", Some(b), now)
        .await
        .expect("daily in Tokyo");
    // 23:00 CEST is 06:00 JST on the 12th; now is 08:30 JST.
    assert_eq!(ms_of(&tokyo), [0, 0, 5 * H / 2, 0]);
}

#[tokio::test]
async fn soft_deleted_games_count_only_with_their_own_filter() {
    let core = core().await;
    let kept = insert_game(&core, "Kept").await;
    let gone = insert_game(&core, "Gone").await;
    let session_at = |hour: i64| at("2025-06-10T00:00:00Z") + hour * H;
    add_session(&core, kept, session_at(1), Some(session_at(2))).await;
    add_session(&core, gone, session_at(3), Some(session_at(6))).await;
    core.games().delete(gone).await.expect("delete");

    let now = at("2025-06-20T00:00:00Z");
    let all = core
        .stats()
        .daily_as_of("2025-06-10", "2025-06-10", "UTC", None, now)
        .await
        .expect("all");
    assert_eq!(ms_of(&all), [H]);
    let deleted = core
        .stats()
        .daily_as_of("2025-06-10", "2025-06-10", "UTC", Some(gone), now)
        .await
        .expect("deleted game");
    assert_eq!(ms_of(&deleted), [3 * H]);

    let totals = core.stats().totals().await.expect("totals");
    assert_eq!(totals.games.len(), 1);
    assert_eq!(totals.games[0].game_id, kept);
    assert_eq!(totals.total_seconds, 3600);
}

#[tokio::test]
async fn daily_refuses_bad_input() {
    let core = core().await;
    let stats = core.stats();
    let now = at("2025-06-20T00:00:00Z");
    assert_invalid(
        stats
            .daily_as_of("2025-6-10", "2025-06-10", "UTC", None, now)
            .await,
        "from",
    );
    assert_invalid(
        stats
            .daily_as_of("2025-06-10", "2025-02-30", "UTC", None, now)
            .await,
        "to",
    );
    assert_invalid(
        stats
            .daily_as_of("2025-06-11", "2025-06-10", "UTC", None, now)
            .await,
        "from",
    );
    assert_invalid(
        stats
            .daily_as_of("2024-01-01", "2025-01-01", "UTC", None, now)
            .await,
        "to",
    );
    assert_invalid(
        stats
            .daily_as_of("2025-06-10", "2025-06-10", "../../etc/passwd", None, now)
            .await,
        "time_zone",
    );
    assert_invalid(
        stats
            .daily_as_of(
                "2025-06-10",
                "2025-06-10",
                "EST5EDT,M3.2.0,M11.1.0",
                None,
                now,
            )
            .await,
        "time_zone",
    );
    let error = stats
        .daily_as_of(
            "2025-06-10",
            "2025-06-10",
            "UTC",
            Some(GameId::generate()),
            now,
        )
        .await
        .expect_err("unknown game");
    assert_eq!(error.code(), "game.not_found");

    // The field reaches the UI in the details.
    let error = stats
        .daily_as_of("2025-06-10", "2025-06-10", "Europe/Nowhere", None, now)
        .await
        .expect_err("unknown zone");
    let payload = ErrorPayload::from(error);
    assert_eq!(payload.code, "validation.invalid");
    assert_eq!(
        payload.details,
        Some(serde_json::json!({ "field": "time_zone" }))
    );
}

#[tokio::test]
async fn daily_with_the_real_clock_reports_its_as_of() {
    let core = core().await;
    let before = db::now();
    let stats = core
        .stats()
        .daily("2025-06-10", "2025-06-10", "UTC", None)
        .await
        .expect("daily");
    assert!(stats.as_of >= before && stats.as_of <= db::now());
}

#[tokio::test]
async fn totals_come_from_the_view_with_imported_seconds_and_without_running_sessions() {
    let core = core().await;
    let a = insert_game(&core, "A").await;
    let b = insert_game(&core, "B").await;
    let c = insert_game(&core, "C").await;
    set_imported(&core, a, 1000).await;
    // 1.5 s + 2.5 s: summed in milliseconds first, then truncated once.
    add_session(&core, a, 10_000, Some(11_500)).await;
    add_session(&core, a, 20_000, Some(22_500)).await;
    add_session(&core, a, 30_000, None).await;
    add_session(&core, b, 0, Some(7_200_999)).await;

    let totals = core.stats().totals().await.expect("totals");
    let rows: Vec<_> = totals
        .games
        .iter()
        .map(|g| {
            (
                g.game_id,
                g.total_seconds,
                g.session_seconds,
                g.imported_seconds,
            )
        })
        .collect();
    assert_eq!(rows, [(a, 1004, 4, 1000), (b, 7200, 7200, 0), (c, 0, 0, 0)]);
    assert_eq!(totals.total_seconds, 8204);
    assert_eq!(totals.session_seconds, 7204);
    assert_eq!(totals.imported_seconds, 1000);

    // The daily chart never shows imported seconds.
    let stats = core
        .stats()
        .daily_as_of("1970-01-01", "1970-01-01", "UTC", Some(a), 40_000)
        .await
        .expect("daily");
    assert_eq!(ms_of(&stats), [4_000 + 10_000]);
}

#[tokio::test]
async fn totals_of_an_empty_library() {
    let core = core().await;
    let totals = core.stats().totals().await.expect("totals");
    assert_eq!(
        totals,
        StatsTotals {
            total_seconds: 0,
            session_seconds: 0,
            imported_seconds: 0,
            games: Vec::new(),
        }
    );
}

#[tokio::test]
async fn session_queries_use_a_started_at_index() {
    let core = core().await;
    for sql in [ALL_SESSIONS, GAME_SESSIONS] {
        let plan: Vec<(i64, i64, i64, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
                .fetch_all(core.pool())
                .await
                .expect("query plan");
        let session_step = plan
            .iter()
            .map(|row| row.3.as_str())
            .find(|step| step.contains("game_session"))
            .expect("a step on game_session");
        assert!(
            session_step.contains("game_session_user_started")
                || session_step.contains("game_session_game_started"),
            "{plan:?}"
        );
        assert!(session_step.contains("started_at<?"), "{plan:?}");
    }
}
