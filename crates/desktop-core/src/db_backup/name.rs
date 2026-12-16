//! Backup file names: `<prefix><UTC time>.db`, or `<prefix><UTC time>-<n>.db` when two backups
//! fall in one second. The time has no `:`, which Windows forbids: `2026-12-16T21-30-05Z`.

/// The two kinds of backup. Each has its own prefix and its own rotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The backup on exit, at most once a day: `gtt-<time>.db`.
    Exit,
    /// The backup before an import: `pre-import-<time>.db`.
    PreImport,
}

impl Kind {
    pub(crate) const fn prefix(self) -> &'static str {
        match self {
            Self::Exit => "gtt-",
            Self::PreImport => "pre-import-",
        }
    }

    /// How many backups of this kind are kept.
    pub(crate) const fn keep(self) -> usize {
        match self {
            Self::Exit => 7,
            Self::PreImport => 5,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Exit => "exit",
            Self::PreImport => "pre-import",
        }
    }
}

/// The extension of backups and of temporary files.
const EXTENSION: &str = ".db";

/// The start of a temporary file's name: `.tmp-<random>.db`.
pub(crate) const TEMP_PREFIX: &str = ".tmp-";

/// The length of the time in a name: `2026-12-16T21-30-05Z`.
const STAMP_LEN: usize = 20;

/// The name of a backup made at `epoch_s` (UTC seconds). `counter` 1 is the plain name; 2 and up
/// add `-<counter>`.
pub(crate) fn file_name(kind: Kind, epoch_s: i64, counter: u32) -> String {
    let stamp = utc_stamp(epoch_s);
    if counter <= 1 {
        format!("{}{stamp}{EXTENSION}", kind.prefix())
    } else {
        format!("{}{stamp}-{counter}{EXTENSION}", kind.prefix())
    }
}

/// A temporary file's name, from a random hex text.
pub(crate) fn temp_name(random: &str) -> String {
    format!("{TEMP_PREFIX}{random}{EXTENSION}")
}

/// True for a name of the form `.tmp-<anything>.db`.
pub(crate) fn is_temp_name(name: &str) -> bool {
    name.len() > TEMP_PREFIX.len() + EXTENSION.len()
        && name.starts_with(TEMP_PREFIX)
        && name.ends_with(EXTENSION)
}

/// The time and counter of a backup name, or `None` when `name` is not exactly a backup name of
/// this kind. Only names that parse are ever rotated.
pub(crate) fn parse(kind: Kind, name: &str) -> Option<(i64, u32)> {
    let rest = name.strip_prefix(kind.prefix())?.strip_suffix(EXTENSION)?;
    let stamp = rest.get(..STAMP_LEN)?;
    let counter = match rest.get(STAMP_LEN..)? {
        "" => 1,
        suffix => {
            let digits = suffix.strip_prefix('-')?;
            let n: u32 = digits.parse().ok()?;
            // No leading zeros or signs, and 1 is never written.
            if n < 2 || n.to_string() != digits {
                return None;
            }
            n
        }
    };
    let epoch_s = parse_stamp(stamp)?;
    Some((epoch_s, counter))
}

/// `2026-12-16T21-30-05Z` to UTC seconds. Strict: the text must be exactly what
/// [`utc_stamp`] writes for that time, so `2026-02-30…` or `…T24-00-00Z` do not parse.
fn parse_stamp(stamp: &str) -> Option<i64> {
    let bytes = stamp.as_bytes();
    if bytes.len() != STAMP_LEN {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = &bytes[range];
        if part.iter().all(u8::is_ascii_digit) {
            std::str::from_utf8(part).ok()?.parse().ok()
        } else {
            None
        }
    };
    let year = number(0..4)?;
    let month = number(5..7)?;
    let day = number(8..10)?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    if second > 59 {
        return None;
    }
    let epoch_s = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second;
    (utc_stamp(epoch_s) == stamp).then_some(epoch_s)
}

/// UTC seconds as `2026-12-16T21-30-05Z`.
pub(crate) fn utc_stamp(epoch_s: i64) -> String {
    let days = epoch_s.div_euclid(86_400);
    let secs = epoch_s.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}-{:02}-{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Days since 1970-01-01 to a civil date (Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// A civil date to days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-16T21:30:05Z.
    const T: i64 = 1_797_456_605;

    #[test]
    fn names_carry_the_utc_time_without_colons() {
        assert_eq!(file_name(Kind::Exit, T, 1), "gtt-2026-12-16T21-30-05Z.db");
        assert_eq!(
            file_name(Kind::PreImport, T, 1),
            "pre-import-2026-12-16T21-30-05Z.db"
        );
        assert_eq!(file_name(Kind::Exit, T, 2), "gtt-2026-12-16T21-30-05Z-2.db");
        assert_eq!(file_name(Kind::Exit, 0, 1), "gtt-1970-01-01T00-00-00Z.db");
        for name in [
            file_name(Kind::Exit, T, 3),
            file_name(Kind::PreImport, T, 1),
        ] {
            // Characters that Windows forbids in a file name.
            assert!(
                !name.contains([':', '<', '>', '"', '/', '\\', '|', '?', '*']),
                "{name}"
            );
        }
    }

    #[test]
    fn names_round_trip() {
        for t in [0, 1, T, 951_782_400 /* 2000-02-29 */, 253_402_300_799] {
            for kind in [Kind::Exit, Kind::PreImport] {
                for counter in [1, 2, 17] {
                    assert_eq!(
                        parse(kind, &file_name(kind, t, counter)),
                        Some((t, counter)),
                        "{t}"
                    );
                }
            }
        }
    }

    #[test]
    fn names_that_do_not_parse_are_none() {
        let bad = [
            "gtt-.db",
            "gtt-2026-12-16T21-30-05Z",
            "gtt-2026-12-16T21-30-05Z.db.bak",
            "gtt-2026-12-16T21:30:05Z.db",
            "gtt-2026-12-16 21-30-05Z.db",
            "gtt-2026-12-16T21-30-05.db",
            "gtt-2026-02-30T00-00-00Z.db",
            "gtt-2026-13-01T00-00-00Z.db",
            "gtt-2026-12-16T24-00-00Z.db",
            "gtt-2026-12-16T23-60-00Z.db",
            "gtt-2026-12-16T23-59-60Z.db",
            "gtt-2026-12-16T21-30-05Z-1.db",
            "gtt-2026-12-16T21-30-05Z-02.db",
            "gtt-2026-12-16T21-30-05Z-+2.db",
            "gtt-2026-12-16T21-30-05Z-x.db",
            "gtt-2026-12-16T21-30-05Z-99999999999.db",
            "gtt-+026-12-16T21-30-05Z.db",
            "gtt-２026-12-16T21-30-05Z.db",
            "GTT-2026-12-16T21-30-05Z.db",
            "pre-import-2026-12-16T21-30-05Z.db",
            "gtt.db",
            "",
        ];
        for name in bad {
            assert_eq!(parse(Kind::Exit, name), None, "{name}");
        }
        assert_eq!(parse(Kind::PreImport, "gtt-2026-12-16T21-30-05Z.db"), None);
    }

    #[test]
    fn temporary_names() {
        assert!(is_temp_name(&temp_name("abc")));
        assert!(!is_temp_name(".tmp-.db"));
        assert!(!is_temp_name(".tmp-abc.db-journal"));
        assert!(!is_temp_name("tmp-abc.db"));
        assert_eq!(parse(Kind::Exit, &temp_name("abc")), None);
    }
}
