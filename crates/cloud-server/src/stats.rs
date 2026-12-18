//! The pure part of the user's own stats ([ADR 0048]): the overlap rule of [ADR 0010], the input checks of the daily
//! stats, the start of each local day in a time zone, and the split of intervals into days ([ADR 0022]). Nothing here
//! reads the database or the clock.
//!
//! - **Overlaps** ([`attribute`]): within one user game, the union of the sessions counts, whatever their device or
//!   source. A stretch covered by several sources goes to one of them: tracked, then manual, then imported.
//! - **Days** ([`day_starts`], [`split`]): day `D` in zone `Z` is `[start(D), start(D + 1))`, with `start(D)` the first
//!   instant whose local date is `D` (jiff's "compatible" rule: local 00:00, the first instant after a gap, the first
//!   of two 00:00s in a fold). A day is 23, 24 or 25 hours long; nothing assumes 86 400 s. Intervals are half-open.
//! - **Zones** come from jiff's bundled database ([`time_zone`]): the server image has no `/usr/share/zoneinfo`, and
//!   the bundled copy makes the answer the same on every host.
//!
//! The algorithms follow the desktop's (`desktop-core/src/stats/days.rs`), with the server's error codes.
//!
//! [ADR 0010]: ../../../docs/decisions/0010-rankings-count-every-source.md
//! [ADR 0022]: ../../../docs/decisions/0022-time-zones-and-dst-for-stats.md
//! [ADR 0048]: ../../../docs/decisions/0048-the-m6-web-ui-games-sessions-stats-devices-consent.md

use std::sync::OnceLock;

use jiff::{
    civil::Date,
    tz::{TimeZone, TimeZoneDatabase},
};
use protocol::{STATS_DAILY_MAX_DAYS, SessionSource};

use crate::error::FieldError;

/// Epoch milliseconds.
pub type Millis = i64;

/// The longest zone name accepted. The longest IANA name is 32 characters.
pub const MAX_ZONE_NAME_LEN: usize = 64;

/// One session's interval `[start, end)` and its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    pub start: Millis,
    pub end: Millis,
    pub source: SessionSource,
}

/// Milliseconds by source after the overlap rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceMillis {
    pub tracked: Millis,
    pub manual: Millis,
    pub imported: Millis,
}

impl SourceMillis {
    pub fn total(&self) -> Millis {
        self.tracked + self.manual + self.imported
    }
}

fn rank(source: SessionSource) -> usize {
    match source {
        SessionSource::Tracked => 0,
        SessionSource::Manual => 1,
        SessionSource::Imported => 2,
    }
}

/// The overlap rule of [ADR 0010] for the intervals of one user game: their union, each stretch attributed to the
/// highest-ranked source that covers it (tracked, manual, imported). Empty or reversed intervals add nothing. A sweep
/// over the sorted ends: `O(n log n)`.
///
/// [ADR 0010]: ../../../docs/decisions/0010-rankings-count-every-source.md
pub fn attribute(intervals: &[Interval]) -> SourceMillis {
    // (time, +1/-1, source rank); at the same instant the ends come first, which changes nothing for the lengths.
    let mut events: Vec<(Millis, i8, usize)> = Vec::with_capacity(intervals.len() * 2);
    for interval in intervals.iter().filter(|i| i.end > i.start) {
        events.push((interval.start, 1, rank(interval.source)));
        events.push((interval.end, -1, rank(interval.source)));
    }
    events.sort_unstable();
    let mut active = [0usize; 3];
    let mut totals = [0 as Millis; 3];
    let mut previous: Option<Millis> = None;
    for (time, delta, source) in events {
        if let Some(previous) = previous
            && let Some(top) = active.iter().position(|&count| count > 0)
        {
            totals[top] += time - previous;
        }
        if delta > 0 {
            active[source] += 1;
        } else {
            active[source] -= 1;
        }
        previous = Some(time);
    }
    SourceMillis {
        tracked: totals[0],
        manual: totals[1],
        imported: totals[2],
    }
}

/// The union of intervals `[start, end)`, as sorted intervals that do not touch.
pub fn union(intervals: impl IntoIterator<Item = (Millis, Millis)>) -> Vec<(Millis, Millis)> {
    let mut sorted: Vec<(Millis, Millis)> = intervals.into_iter().filter(|(s, e)| e > s).collect();
    sorted.sort_unstable();
    let mut merged: Vec<(Millis, Millis)> = Vec::with_capacity(sorted.len());
    for (start, end) in sorted {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// Whole seconds of a millisecond count, rounded down, saturating at `u32::MAX`.
pub fn seconds(ms: Millis) -> u32 {
    u32::try_from(ms.max(0) / 1000).unwrap_or(u32::MAX)
}

/// Parses a civil date in the exact form `YYYY-MM-DD`: no time, no offset, no sign, no other year width.
pub fn parse_date(text: &str) -> Result<Date, FieldError> {
    let bytes = text.as_bytes();
    let shape_ok = bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, &b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        });
    if !shape_ok {
        return Err(FieldError::InvalidBody);
    }
    let number = |range: std::ops::Range<usize>| {
        text[range]
            .parse::<i16>()
            .map_err(|_| FieldError::InvalidBody)
    };
    let year = number(0..4)?;
    let month = i8::try_from(number(5..7)?).map_err(|_| FieldError::InvalidBody)?;
    let day = i8::try_from(number(8..10)?).map_err(|_| FieldError::InvalidBody)?;
    Date::new(year, month, day).map_err(|_| FieldError::InvalidBody)
}

/// Formats a date as `YYYY-MM-DD`.
pub fn format_date(date: Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

fn database() -> &'static TimeZoneDatabase {
    static DATABASE: OnceLock<TimeZoneDatabase> = OnceLock::new();
    DATABASE.get_or_init(TimeZoneDatabase::bundled)
}

/// A zone name from the browser, looked up in the bundled database. The character check runs first, so nothing that
/// looks like a path, a POSIX TZ string or a fixed offset reaches the lookup. `UTC` is allowed.
pub fn time_zone(name: &str) -> Result<TimeZone, FieldError> {
    let chars_ok = (1..=MAX_ZONE_NAME_LEN).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-' | b'/'))
        && !name.contains("..")
        && !name.starts_with('/');
    if !chars_ok {
        return Err(FieldError::TimeZoneUnknown);
    }
    let zone = database()
        .get(name)
        .map_err(|_| FieldError::TimeZoneUnknown)?;
    if zone.is_unknown() {
        return Err(FieldError::TimeZoneUnknown);
    }
    Ok(zone)
}

/// Why [`day_starts`] refused a range: the field and its code.
pub type RangeError = (&'static str, FieldError);

/// The dates from `from` to `to`, both included, and the start of each in `zone` plus the start of the day after
/// `to`: `starts.len() == dates.len() + 1`, and day `i` is `[starts[i], starts[i + 1])`. `from > to` or more than
/// [`STATS_DAILY_MAX_DAYS`] days is `validation.out_of_range`.
pub fn day_starts(
    from: Date,
    to: Date,
    zone: &TimeZone,
) -> Result<(Vec<Date>, Vec<Millis>), RangeError> {
    if from > to {
        return Err(("from", FieldError::OutOfRange));
    }
    let max = STATS_DAILY_MAX_DAYS as usize;
    let mut dates = Vec::new();
    let mut date = from;
    loop {
        if dates.len() == max {
            return Err(("to", FieldError::OutOfRange));
        }
        dates.push(date);
        if date == to {
            break;
        }
        date = date
            .tomorrow()
            .map_err(|_| ("to", FieldError::OutOfRange))?;
    }
    let after_last = to.tomorrow().map_err(|_| ("to", FieldError::OutOfRange))?;
    let mut starts = Vec::with_capacity(dates.len() + 1);
    for &date in dates.iter().chain(std::iter::once(&after_last)) {
        let start = date
            .to_zoned_datetime(zone.clone())
            .map_err(|_| ("to", FieldError::OutOfRange))?;
        starts.push(start.timestamp().as_millisecond());
    }
    Ok((dates, starts))
}

/// Splits half-open intervals into the days that `starts` bounds and sums them per day, in milliseconds. Parts outside
/// the range add nothing.
pub fn split(
    starts: &[Millis],
    intervals: impl IntoIterator<Item = (Millis, Millis)>,
) -> Vec<Millis> {
    let days = starts.len().saturating_sub(1);
    let mut totals = vec![0; days];
    let (Some(&first), Some(&last)) = (starts.first(), starts.last()) else {
        return totals;
    };
    for (start, end) in intervals {
        let (start, end) = (start.max(first), end.min(last));
        if end <= start {
            continue;
        }
        let mut day = starts.partition_point(|&s| s <= start) - 1;
        while day < days && starts[day] < end {
            let part = end.min(starts[day + 1]) - start.max(starts[day]);
            if part > 0 {
                totals[day] += part;
            }
            day += 1;
        }
    }
    totals
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: Millis = 3_600_000;

    fn i(start: Millis, end: Millis, source: SessionSource) -> Interval {
        Interval { start, end, source }
    }

    use SessionSource::{Imported, Manual, Tracked};

    #[test]
    fn overlaps_count_once_and_go_to_the_best_source() {
        assert_eq!(attribute(&[]), SourceMillis::default());
        // Tracked 0–10, manual 5–15, imported 12–20 and 30–40.
        let totals = attribute(&[
            i(0, 10, Tracked),
            i(5, 15, Manual),
            i(12, 20, Imported),
            i(30, 40, Imported),
        ]);
        assert_eq!(
            totals,
            SourceMillis {
                tracked: 10,
                manual: 5,
                imported: 15
            }
        );
        // Imported over tracked: tracked wins the shared part.
        let totals = attribute(&[i(0, 10, Imported), i(2, 4, Tracked)]);
        assert_eq!(
            totals,
            SourceMillis {
                tracked: 2,
                manual: 0,
                imported: 8
            }
        );
        // Touching intervals, empty and reversed ones.
        let totals = attribute(&[
            i(0, 5, Tracked),
            i(5, 10, Tracked),
            i(7, 7, Manual),
            i(9, 3, Manual),
        ]);
        assert_eq!(
            totals,
            SourceMillis {
                tracked: 10,
                manual: 0,
                imported: 0
            }
        );
    }

    /// A small deterministic generator: no extra crate for the property tests.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % below
        }
    }

    #[test]
    fn the_overlap_rule_holds_for_random_intervals() {
        let mut rng = Lcg(7);
        for _ in 0..500 {
            let count = rng.next(12) as usize;
            let intervals: Vec<Interval> = (0..count)
                .map(|_| {
                    let start = rng.next(200) as Millis;
                    let source = [Tracked, Manual, Imported][rng.next(3) as usize];
                    i(start, start + rng.next(60) as Millis, source)
                })
                .collect();
            // Brute force on a grid of 1 ms cells: the best source of each covered cell.
            let mut expected = [0 as Millis; 3];
            for cell in 0..300 {
                let best = intervals
                    .iter()
                    .filter(|iv| iv.start <= cell && cell < iv.end)
                    .map(|iv| rank(iv.source))
                    .min();
                if let Some(best) = best {
                    expected[best] += 1;
                }
            }
            let totals = attribute(&intervals);
            assert_eq!(
                [totals.tracked, totals.manual, totals.imported],
                expected,
                "{intervals:?}"
            );
            // The total is the length of the union.
            let union_len: Millis = union(intervals.iter().map(|iv| (iv.start, iv.end)))
                .iter()
                .map(|(s, e)| e - s)
                .sum();
            assert_eq!(totals.total(), union_len);
            // Duplicates change nothing.
            let doubled: Vec<Interval> =
                intervals.iter().chain(intervals.iter()).copied().collect();
            assert_eq!(attribute(&doubled), totals);
        }
    }

    #[test]
    fn the_union_merges_overlapping_and_touching_intervals() {
        assert_eq!(
            union([(5, 10), (0, 3), (3, 4), (8, 12), (20, 20), (15, 14)]),
            [(0, 4), (5, 12)]
        );
        assert!(union([]).is_empty());
        assert_eq!(seconds(1999), 1);
        assert_eq!(seconds(-5), 0);
    }

    #[test]
    fn dates_and_zones_are_checked() {
        assert_eq!(format_date(parse_date("2026-03-29").unwrap()), "2026-03-29");
        for bad in [
            "2026-3-29",
            "2026-02-30",
            "26-03-29",
            "2026-03-29T00:00",
            "+2026-03-29",
            "2026/03/29",
            "",
        ] {
            assert_eq!(parse_date(bad), Err(FieldError::InvalidBody), "{bad}");
        }
        assert!(time_zone("Europe/Budapest").is_ok());
        assert!(time_zone("UTC").is_ok());
        assert!(time_zone("America/Argentina/Buenos_Aires").is_ok());
        for bad in [
            "",
            "Europe/Nowhere",
            "../etc/passwd",
            "/etc/localtime",
            "EST5EDT,M3.2.0,M11.1.0",
            "+02:00",
            &"A".repeat(65),
        ] {
            assert_eq!(
                time_zone(bad).err(),
                Some(FieldError::TimeZoneUnknown),
                "{bad}"
            );
        }
    }

    fn budapest() -> TimeZone {
        time_zone("Europe/Budapest").unwrap()
    }

    fn at(zone: &TimeZone, date: &str, hour: i8, minute: i8) -> Millis {
        parse_date(date)
            .unwrap()
            .at(hour, minute, 0, 0)
            .to_zoned_datetime(zone.clone())
            .unwrap()
            .timestamp()
            .as_millisecond()
    }

    #[test]
    fn budapest_has_a_23_hour_and_a_25_hour_day() {
        let zone = budapest();
        let (dates, starts) = day_starts(
            parse_date("2026-03-28").unwrap(),
            parse_date("2026-03-30").unwrap(),
            &zone,
        )
        .unwrap();
        assert_eq!(dates.len(), 3);
        let lengths: Vec<Millis> = starts.windows(2).map(|w| w[1] - w[0]).collect();
        assert_eq!(lengths, [24 * H, 23 * H, 24 * H]);
        let (_, starts) = day_starts(
            parse_date("2026-10-24").unwrap(),
            parse_date("2026-10-26").unwrap(),
            &zone,
        )
        .unwrap();
        let lengths: Vec<Millis> = starts.windows(2).map(|w| w[1] - w[0]).collect();
        assert_eq!(lengths, [24 * H, 25 * H, 24 * H]);

        // A session over the whole DST day counts 23 h; one from 01:00 to 04:00 local is 2 real hours.
        let day = [(starts[0], starts[3])];
        assert_eq!(split(&starts, day), [24 * H, 25 * H, 24 * H]);
        let (_, march) = day_starts(
            parse_date("2026-03-29").unwrap(),
            parse_date("2026-03-29").unwrap(),
            &zone,
        )
        .unwrap();
        let session = (at(&zone, "2026-03-29", 1, 0), at(&zone, "2026-03-29", 4, 0));
        assert_eq!(split(&march, [session]), [2 * H]);
    }

    #[test]
    fn a_session_across_midnight_is_split_between_the_days() {
        let zone = budapest();
        let (_, starts) = day_starts(
            parse_date("2026-12-17").unwrap(),
            parse_date("2026-12-19").unwrap(),
            &zone,
        )
        .unwrap();
        let session = (
            at(&zone, "2026-12-17", 22, 0),
            at(&zone, "2026-12-18", 3, 0),
        );
        assert_eq!(split(&starts, [session]), [2 * H, 3 * H, 0]);
        // Ending exactly at a day start adds nothing to that day; parts outside the range are dropped.
        let session = (
            at(&zone, "2026-12-16", 20, 0),
            at(&zone, "2026-12-18", 0, 0),
        );
        assert_eq!(split(&starts, [session]), [24 * H, 0, 0]);
        // Across midnight and the October change: 22:00 on the 24th to 03:00 on the 26th.
        let (_, starts) = day_starts(
            parse_date("2026-10-24").unwrap(),
            parse_date("2026-10-26").unwrap(),
            &zone,
        )
        .unwrap();
        let session = (
            at(&zone, "2026-10-24", 22, 0),
            at(&zone, "2026-10-26", 3, 0),
        );
        let parts = split(&starts, [session]);
        assert_eq!(parts, [2 * H, 25 * H, 3 * H]);
        assert_eq!(parts.iter().sum::<Millis>(), session.1 - session.0);
    }

    #[test]
    fn ranges_are_limited_to_366_days() {
        let zone = budapest();
        let from = parse_date("2024-01-01").unwrap();
        assert_eq!(
            day_starts(from, parse_date("2024-12-31").unwrap(), &zone)
                .unwrap()
                .0
                .len(),
            366
        );
        assert_eq!(
            day_starts(from, parse_date("2025-01-01").unwrap(), &zone).err(),
            Some(("to", FieldError::OutOfRange))
        );
        assert_eq!(
            day_starts(parse_date("2024-01-02").unwrap(), from, &zone).err(),
            Some(("from", FieldError::OutOfRange))
        );
    }
}
