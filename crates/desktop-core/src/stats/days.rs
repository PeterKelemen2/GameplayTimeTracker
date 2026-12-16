//! The pure part of the daily stats ([ADR 0022]): the input checks, the start of each local day in
//! a time zone, and the split of sessions into days. Nothing here reads the database or the clock.
//!
//! [ADR 0022]: ../../../docs/decisions/0022-time-zones-and-dst-for-stats.md

use jiff::civil::Date;
use jiff::tz::TimeZone;

use crate::error::{CoreError, CoreResult};
use crate::model::Timestamp;

/// The longest range of `stats_daily`, both ends included: a year view in a leap year.
pub const MAX_DAYS: usize = 366;

/// The longest zone name that `stats_daily` accepts. The longest IANA name is 32 characters.
pub const MAX_ZONE_NAME_LEN: usize = 64;

/// Parses a civil date in the exact form `YYYY-MM-DD`: no time, no offset, no week date, no sign,
/// no other year width. `field` names the input in the error.
pub fn parse_date(field: &str, text: &str) -> CoreResult<Date> {
    let invalid = || CoreError::invalid_field(field, "The date is not a valid YYYY-MM-DD date");
    let bytes = text.as_bytes();
    let shape_ok = bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, &b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        });
    if !shape_ok {
        return Err(invalid());
    }
    // The shape check above makes these parses infallible; the range check is jiff's.
    let number = |range: std::ops::Range<usize>| text[range].parse::<i16>().map_err(|_| invalid());
    let year = number(0..4)?;
    let month = i8::try_from(number(5..7)?).map_err(|_| invalid())?;
    let day = i8::try_from(number(8..10)?).map_err(|_| invalid())?;
    Date::new(year, month, day).map_err(|_| invalid())
}

/// Formats a date as `YYYY-MM-DD`. Only for dates that [`parse_date`] accepts (years 0 to 9999).
#[must_use]
pub fn format_date(date: Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

/// Checks a zone name from the page and looks it up in the time zone database.
///
/// The character check runs first, so no name that could look like a file path (`..`, a leading
/// `/`, a backslash, a NUL) reaches the lookup. POSIX TZ strings (`EST5EDT,M3.2.0,M11.1.0`) and
/// fixed offsets (`+02:00`) fail it too: they need `,`, `.` or `:`. `UTC` is allowed;
/// `Etc/Unknown`, jiff's marker for an unknown zone, is not.
pub fn parse_time_zone(name: &str) -> CoreResult<TimeZone> {
    let invalid =
        || CoreError::invalid_field("time_zone", "The time zone is not a known IANA name");
    let chars_ok = (1..=MAX_ZONE_NAME_LEN).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-' | b'/'))
        && !name.contains("..")
        && !name.starts_with('/');
    if !chars_ok {
        return Err(invalid());
    }
    let zone = jiff::tz::db().get(name).map_err(|_| invalid())?;
    if zone.is_unknown() {
        return Err(invalid());
    }
    Ok(zone)
}

/// The dates from `from` to `to`, both included, and the start of each of them in `zone` plus the
/// start of the day after `to`: `starts.len() == dates.len() + 1`, and day `i` is
/// `[starts[i], starts[i + 1])`.
///
/// Fails with `validation.invalid` when `from > to`, when the range is longer than [`MAX_DAYS`],
/// or when a day start cannot be computed (a date at the very edge of jiff's range).
pub fn day_starts(
    from: Date,
    to: Date,
    zone: &TimeZone,
) -> CoreResult<(Vec<Date>, Vec<Timestamp>)> {
    if from > to {
        return Err(CoreError::invalid_field(
            "from",
            "The first date is after the last date",
        ));
    }
    let too_long =
        || CoreError::invalid_field("to", format!("The range is longer than {MAX_DAYS} days"));
    let mut dates = Vec::new();
    let mut date = from;
    loop {
        if dates.len() == MAX_DAYS {
            return Err(too_long());
        }
        dates.push(date);
        if date == to {
            break;
        }
        // `date < to`, so the next date exists.
        date = date
            .tomorrow()
            .map_err(|_| CoreError::invalid_field("to", "The date is out of range"))?;
    }
    let after_last = to
        .tomorrow()
        .map_err(|_| CoreError::invalid_field("to", "The date is out of range"))?;
    let mut starts = Vec::with_capacity(dates.len() + 1);
    for (index, &date) in dates.iter().chain(std::iter::once(&after_last)).enumerate() {
        let field = if index == 0 { "from" } else { "to" };
        starts.push(
            start_of(date, zone)
                .ok_or_else(|| CoreError::invalid_field(field, "The date is out of range"))?,
        );
    }
    Ok((dates, starts))
}

/// The first instant whose local date in `zone` is `date`, in epoch milliseconds. jiff's
/// "compatible" rule gives local 00:00, the first instant after a gap at 00:00, or the first of
/// two 00:00s in a fold (ADR 0022 § What a day is).
fn start_of(date: Date, zone: &TimeZone) -> Option<Timestamp> {
    let start = date.to_zoned_datetime(zone.clone()).ok()?;
    Some(start.timestamp().as_millisecond())
}

/// Splits half-open intervals `[start, end)` (epoch milliseconds) into the days that `starts`
/// bounds (from [`day_starts`]) and sums them per day. An empty or reversed interval adds nothing,
/// and so does any part outside the range.
#[must_use]
pub fn split(
    starts: &[Timestamp],
    intervals: impl IntoIterator<Item = (Timestamp, Timestamp)>,
) -> Vec<i64> {
    let days = starts.len().saturating_sub(1);
    let mut totals = vec![0_i64; days];
    let (Some(&first), Some(&last)) = (starts.first(), starts.last()) else {
        return totals;
    };
    for (start, end) in intervals {
        let start = start.max(first);
        let end = end.min(last);
        if end <= start {
            continue;
        }
        // The last day that starts at or before `start`. `start >= first`, so there is one.
        let mut day = starts.partition_point(|&s| s <= start) - 1;
        while day < days && starts[day] < end {
            let part = end.min(starts[day + 1]) - start.max(starts[day]);
            if part > 0 {
                totals[day] = totals[day].saturating_add(part);
            }
            day += 1;
        }
    }
    totals
}
