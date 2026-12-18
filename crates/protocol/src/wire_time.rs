//! [`WireTime`]: the one timestamp format of the protocol ([ADR 0047]).
//!
//! The parser is the `time` crate's RFC 3339 format. `time` and `jiff` are both in the workspace; `protocol` takes
//! `time` because it needs no time zone database (an RFC 3339 string carries its offset), it is already a direct
//! dependency of `cloud-server` (for `timestamptz`), and it is already in the desktop binary through Tauri, so neither
//! side builds a new crate for it. `jiff`, as the workspace configures it, would bring its time zone features along.
//!
//! [ADR 0047]: ../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md

use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use specta::{Type, Types, datatype::DataType};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// A UTC instant with millisecond precision, as unix milliseconds.
///
/// On the wire it is an RFC 3339 UTC string with exactly three fraction digits, always in the form
/// `YYYY-MM-DDTHH:MM:SS.mmmZ` (`2026-12-18T10:00:00.000Z`). The TypeScript type is `string`.
///
/// Parsing accepts any RFC 3339 timestamp: any offset (converted to UTC), any number of fraction digits, and a space
/// for the `T` (RFC 3339 § 5.6 allows it). A timestamp without an offset is refused.
/// **Sub-millisecond digits are dropped toward the past** (floor): `…00.0019Z` is `…00.001Z`, and before 1970 the
/// result is also the earlier millisecond. A value outside [`WireTime::MIN`] to [`WireTime::MAX`] (the years 0000 to
/// 9999 in UTC) is refused, also when only the conversion to UTC moves it out of range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WireTime(i64);

/// Why a timestamp was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireTimeError {
    /// The text is not an RFC 3339 timestamp with an offset.
    Invalid,
    /// The instant is before [`WireTime::MIN`] or after [`WireTime::MAX`].
    OutOfRange,
}

impl fmt::Display for WireTimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "not an RFC 3339 timestamp",
            Self::OutOfRange => "timestamp out of range (years 0000 to 9999 UTC)",
        })
    }
}

impl std::error::Error for WireTimeError {}

impl WireTime {
    /// `0000-01-01T00:00:00.000Z`.
    pub const MIN: Self = Self(-62_167_219_200_000);
    /// `9999-12-31T23:59:59.999Z`.
    pub const MAX: Self = Self(253_402_300_799_999);
    /// `1970-01-01T00:00:00.000Z`.
    pub const UNIX_EPOCH: Self = Self(0);

    /// The instant `ms` milliseconds after the unix epoch, if it is in range.
    pub const fn from_unix_ms(ms: i64) -> Option<Self> {
        if ms >= Self::MIN.0 && ms <= Self::MAX.0 {
            Some(Self(ms))
        } else {
            None
        }
    }

    /// Milliseconds after the unix epoch (negative before it).
    pub const fn unix_ms(self) -> i64 {
        self.0
    }

    /// The current time, truncated to the millisecond.
    pub fn now() -> Self {
        Self::try_from(OffsetDateTime::now_utc()).unwrap_or(Self::MAX)
    }
}

impl TryFrom<i64> for WireTime {
    type Error = WireTimeError;

    fn try_from(ms: i64) -> Result<Self, Self::Error> {
        Self::from_unix_ms(ms).ok_or(WireTimeError::OutOfRange)
    }
}

impl From<WireTime> for i64 {
    fn from(value: WireTime) -> Self {
        value.0
    }
}

impl TryFrom<OffsetDateTime> for WireTime {
    type Error = WireTimeError;

    /// Drops sub-millisecond digits toward the past, as the parser does.
    fn try_from(value: OffsetDateTime) -> Result<Self, Self::Error> {
        let ms = value.unix_timestamp_nanos().div_euclid(1_000_000);
        i64::try_from(ms)
            .ok()
            .and_then(Self::from_unix_ms)
            .ok_or(WireTimeError::OutOfRange)
    }
}

impl From<WireTime> for OffsetDateTime {
    fn from(value: WireTime) -> Self {
        // In range by construction: `time` covers the years -9999 to 9999.
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(value.0) * 1_000_000)
            .expect("WireTime is within the range of OffsetDateTime")
    }
}

impl FromStr for WireTime {
    type Err = WireTimeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parsed = OffsetDateTime::parse(s, &Rfc3339).map_err(|_| WireTimeError::Invalid)?;
        Self::try_from(parsed)
    }
}

impl fmt::Display for WireTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let utc = OffsetDateTime::from(*self);
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            utc.year(),
            u8::from(utc.month()),
            utc.day(),
            utc.hour(),
            utc.minute(),
            utc.second(),
            utc.millisecond()
        )
    }
}

impl Serialize for WireTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for WireTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl de::Visitor<'_> for Visitor {
            type Value = WireTime;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an RFC 3339 timestamp")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<WireTime, E> {
                v.parse().map_err(E::custom)
            }
        }

        deserializer.deserialize_str(Visitor)
    }
}

impl Type for WireTime {
    fn definition(types: &mut Types) -> DataType {
        String::definition(types)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<WireTime, WireTimeError> {
        s.parse()
    }

    #[test]
    fn writes_the_fixed_form_and_reads_it_back() {
        for ms in [
            0,
            1,
            1_797_242_400_000,
            1_797_242_400_123,
            -1,
            WireTime::MIN.unix_ms(),
            WireTime::MAX.unix_ms(),
        ] {
            let t = WireTime::from_unix_ms(ms).unwrap();
            let text = t.to_string();
            assert_eq!(text.len(), 24, "{text}");
            assert_eq!(parse(&text), Ok(t), "{text}");
        }
        assert_eq!(
            WireTime::from_unix_ms(1_797_242_400_000)
                .unwrap()
                .to_string(),
            "2026-12-14T10:00:00.000Z"
        );
        assert_eq!(WireTime::UNIX_EPOCH.to_string(), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            WireTime::from_unix_ms(-1).unwrap().to_string(),
            "1969-12-31T23:59:59.999Z"
        );
        assert_eq!(WireTime::MIN.to_string(), "0000-01-01T00:00:00.000Z");
        assert_eq!(WireTime::MAX.to_string(), "9999-12-31T23:59:59.999Z");
    }

    #[test]
    fn serde_uses_the_string_form() {
        let t = WireTime::from_unix_ms(1_797_242_400_123).unwrap();
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(json, "\"2026-12-14T10:00:00.123Z\"");
        assert_eq!(serde_json::from_str::<WireTime>(&json).unwrap(), t);
        assert!(serde_json::from_str::<WireTime>("1797242400123").is_err());
        assert!(serde_json::from_str::<WireTime>("\"yesterday\"").is_err());
    }

    #[test]
    fn converts_any_offset_to_utc() {
        let utc = parse("2026-12-18T10:00:00.000Z").unwrap();
        assert_eq!(parse("2026-12-18T11:00:00+01:00"), Ok(utc));
        assert_eq!(parse("2026-12-18T05:30:00-04:30"), Ok(utc));
        assert_eq!(parse("2026-12-18T10:00:00+00:00"), Ok(utc));
        assert_eq!(
            parse("2026-12-18T11:00:00+01:00").unwrap().to_string(),
            "2026-12-18T10:00:00.000Z"
        );
        // RFC 3339 allows a space for the `T`; so does the parser.
        assert_eq!(parse("2026-12-18 10:00:00Z"), Ok(utc));
        // No fraction, or a short one.
        assert_eq!(
            parse("2026-12-18T10:00:00.5Z").unwrap().unix_ms() - utc.unix_ms(),
            500
        );
    }

    #[test]
    fn drops_sub_millisecond_digits_toward_the_past() {
        let base = parse("2026-12-18T10:00:00Z").unwrap().unix_ms();
        assert_eq!(
            parse("2026-12-18T10:00:00.0019Z").unwrap().unix_ms(),
            base + 1
        );
        assert_eq!(
            parse("2026-12-18T10:00:00.999999999Z").unwrap().unix_ms(),
            base + 999
        );
        // Before 1970 the floor is the earlier millisecond, not the one nearer to zero.
        assert_eq!(parse("1969-12-31T23:59:59.9995Z").unwrap().unix_ms(), -1);
        assert_eq!(
            parse("1969-12-31T23:59:59.9995Z").unwrap().to_string(),
            "1969-12-31T23:59:59.999Z"
        );
    }

    #[test]
    fn refuses_invalid_text() {
        for bad in [
            "",
            "2026-12-18",
            "2026-12-18T10:00:00",      // no offset
            "2026-13-01T00:00:00Z",     // month 13
            "2026-02-30T00:00:00Z",     // no such day
            "2026-12-18T25:00:00Z",     // hour 25
            "2026-12-18T10:00:00.Z",    // empty fraction
            "2026-12-18T10:00:00+0100", // offset without a colon
            "1797242400000",
            " 2026-12-18T10:00:00Z",
        ] {
            assert_eq!(parse(bad), Err(WireTimeError::Invalid), "{bad:?}");
        }
    }

    #[test]
    fn refuses_out_of_range_instants() {
        // In range as written, out of range in UTC.
        assert_eq!(
            parse("9999-12-31T23:00:00-01:00"),
            Err(WireTimeError::OutOfRange)
        );
        assert_eq!(
            parse("0000-01-01T00:30:00+01:00"),
            Err(WireTimeError::OutOfRange)
        );
        assert_eq!(WireTime::from_unix_ms(WireTime::MAX.unix_ms() + 1), None);
        assert_eq!(WireTime::from_unix_ms(WireTime::MIN.unix_ms() - 1), None);
        assert_eq!(WireTime::try_from(i64::MAX), Err(WireTimeError::OutOfRange));
        assert_eq!(i64::from(WireTime::MAX), 253_402_300_799_999);
    }
}
