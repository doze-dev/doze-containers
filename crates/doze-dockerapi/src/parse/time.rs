use super::duration::parse_go_duration;
use crate::error::ApiError;

/// A point in time: seconds and nanoseconds since 1970 UTC. Ordered by time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp {
    /// Whole seconds since the epoch.
    pub secs: i64,
    /// Nanoseconds past the second, below one thousand million.
    pub nanos: u32,
}

impl Timestamp {
    /// From whole seconds.
    #[must_use]
    pub const fn from_secs(secs: i64) -> Self {
        Self { secs, nanos: 0 }
    }

    /// From nanoseconds since the epoch, the unit of an event's `timeNano`.
    #[must_use]
    pub fn from_nanos(nanos: i64) -> Self {
        let sub = u32::try_from(nanos.rem_euclid(1_000_000_000)).unwrap_or(0);
        Self {
            secs: nanos.div_euclid(1_000_000_000),
            nanos: sub,
        }
    }

    /// Nanoseconds since the epoch, saturating at the ends of 64 bits.
    #[must_use]
    pub fn as_nanos(self) -> i64 {
        self.secs
            .saturating_mul(1_000_000_000)
            .saturating_add(i64::from(self.nanos))
    }
}

fn number(s: &str) -> Option<i64> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

fn days_in_month(year: i64, month: i64) -> i64 {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to a date of the proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y.rem_euclid(400);
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// `HH:MM:SS[.fraction]` at the start of `s`: seconds of the day, nanoseconds, and what follows.
fn clock(s: &str) -> Option<(i64, u32, &str)> {
    let hour = number(s.get(0..2)?)?;
    let minute = number(s.get(3..5)?)?;
    let second = number(s.get(6..8)?)?;
    if s.get(2..3)? != ":" || s.get(5..6)? != ":" || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let rest = s.get(8..)?;
    let (nanos, rest) = match rest.strip_prefix('.') {
        None => (0, rest),
        Some(after) => {
            let digits = after.bytes().take_while(u8::is_ascii_digit).count();
            let (frac, rest) = after.split_at_checked(digits)?;
            (fraction_nanos(frac)?, rest)
        }
    };
    Some((hour * 3600 + minute * 60 + second, nanos, rest))
}

/// `5` is half a second: pad to nine digits.
fn fraction_nanos(frac: &str) -> Option<u32> {
    if frac.is_empty() || frac.len() > 9 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    format!("{frac:0<9}").parse().ok()
}

/// `Z`, `+HH:MM`, `-HH:MM` or nothing, as seconds east of UTC.
fn zone(s: &str) -> Option<i64> {
    if s.is_empty() || s == "Z" {
        return Some(0);
    }
    let sign = match s.get(0..1)? {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let hours = number(s.get(1..3)?)?;
    let minutes = number(s.get(4..6)?)?;
    (s.len() == 6 && s.get(3..4)? == ":" && hours <= 23 && minutes <= 59)
        .then_some(sign * (hours * 3600 + minutes * 60))
}

fn rfc3339(s: &str) -> Option<Timestamp> {
    let year = number(s.get(0..4)?)?;
    let month = number(s.get(5..7)?)?;
    let day = number(s.get(8..10)?)?;
    if s.get(4..5)? != "-" || s.get(7..8)? != "-" {
        return None;
    }
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    let rest = s.get(10..)?;
    let (second_of_day, nanos, rest) = match rest.strip_prefix('T') {
        Some(t) => clock(t)?,
        None => (0, 0, rest),
    };
    let east = zone(rest)?;
    let secs = days_from_civil(year, month, day) * 86_400 + second_of_day - east;
    Some(Timestamp { secs, nanos })
}

fn unix(s: &str) -> Option<Timestamp> {
    let (negative, body) = match s.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, s),
    };
    let (whole, frac) = body.split_once('.').unwrap_or((body, ""));
    if whole.len() > 18 {
        return None;
    }
    let secs = number(whole)?;
    let nanos = if frac.is_empty() && !body.contains('.') {
        0
    } else {
        fraction_nanos(frac)?
    };
    if !negative {
        return Some(Timestamp { secs, nanos });
    }
    // -1.25 is a quarter of a second before -1.
    Some(if nanos == 0 {
        Timestamp {
            secs: -secs,
            nanos: 0,
        }
    } else {
        Timestamp {
            secs: -secs - 1,
            nanos: 1_000_000_000 - nanos,
        }
    })
}

/// Reads a `since` or `until` value in any of the forms the Docker CLI accepts:
/// a duration back from `now` (`10m`, `1h30m`), an RFC 3339 time or date (`2026-01-02T15:04:05.5Z`,
/// `2026-01-02T15:04:05+02:00`, `2026-01-02`), or unix seconds with an optional fraction (`1700000000.123456789`).
///
/// A time without a zone is read as UTC.
///
/// # Errors
/// A 400 when the text is none of these.
pub fn parse_timestamp(value: &str, now: Timestamp) -> Result<Timestamp, ApiError> {
    if value != "0"
        && let Ok(back) = parse_go_duration(value)
    {
        return Ok(Timestamp::from_nanos(now.as_nanos().saturating_sub(back)));
    }
    rfc3339(value).or_else(|| unix(value)).ok_or_else(|| {
        ApiError::bad_request(format!("invalid timestamp {:?}", super::excerpt(value)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = Timestamp {
        secs: 1_700_000_000,
        nanos: 500,
    };

    fn at(s: &str) -> Timestamp {
        parse_timestamp(s, NOW).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    #[test]
    fn unix_seconds() {
        assert_eq!(at("1700000000"), Timestamp::from_secs(1_700_000_000));
        assert_eq!(
            at("1700000000.123456789"),
            Timestamp {
                secs: 1_700_000_000,
                nanos: 123_456_789
            }
        );
        assert_eq!(
            at("1700000000.5"),
            Timestamp {
                secs: 1_700_000_000,
                nanos: 500_000_000
            }
        );
        assert_eq!(at("0"), Timestamp::from_secs(0));
        assert_eq!(
            at("-1.25"),
            Timestamp {
                secs: -2,
                nanos: 750_000_000
            }
        );
        assert!(at("-1.25") < at("-1"));
    }

    #[test]
    fn relative() {
        assert_eq!(
            at("10m"),
            Timestamp {
                secs: 1_700_000_000 - 600,
                nanos: 500
            }
        );
        assert_eq!(
            at("1h30m"),
            Timestamp {
                secs: 1_700_000_000 - 5400,
                nanos: 500
            }
        );
        assert_eq!(
            at("1ns"),
            Timestamp {
                secs: 1_700_000_000,
                nanos: 499
            }
        );
        assert_eq!(
            at("-1s"),
            Timestamp {
                secs: 1_700_000_001,
                nanos: 500
            }
        );
    }

    #[test]
    fn rfc_3339() {
        assert_eq!(at("1970-01-01T00:00:00Z"), Timestamp::from_secs(0));
        assert_eq!(
            at("2023-11-14T22:13:20Z"),
            Timestamp::from_secs(1_700_000_000)
        );
        assert_eq!(
            at("2023-11-14T22:13:20"),
            Timestamp::from_secs(1_700_000_000)
        );
        assert_eq!(
            at("2023-11-15T00:13:20.25+02:00"),
            Timestamp {
                secs: 1_700_000_000,
                nanos: 250_000_000
            }
        );
        assert_eq!(
            at("2023-11-14T17:13:20-05:00"),
            Timestamp::from_secs(1_700_000_000)
        );
        assert_eq!(at("2023-11-14"), Timestamp::from_secs(1_699_920_000));
        assert_eq!(
            at("2024-02-29T00:00:00Z"),
            Timestamp::from_secs(1_709_164_800)
        );
        assert_eq!(
            at("2000-03-01T00:00:00Z"),
            Timestamp::from_secs(951_868_800)
        );
        assert_eq!(at("1969-12-31T23:59:59Z"), Timestamp::from_secs(-1));
    }

    #[test]
    fn refuses() {
        for bad in [
            "",
            "yesterday",
            "2023-02-29",
            "2023-13-01",
            "2023-11-14T24:00:00Z",
            "2023-11-14T22:13:20+2",
            "2023-11-14T22:13",
            "1.2.3",
            "1.",
            "1.1234567890",
            "2023-11-14 22:13:20",
            "١٢٣",
            "2023-11-14T22:13:20.Z",
            "9999999999999999999",
        ] {
            assert_eq!(
                parse_timestamp(bad, NOW).unwrap_err().status(),
                400,
                "{bad}"
            );
        }
    }

    #[test]
    fn nanos_round_trip() {
        for n in [0, 1, -1, 1_700_000_000_123_456_789, -1_500_000_000] {
            assert_eq!(Timestamp::from_nanos(n).as_nanos(), n);
        }
    }
}
