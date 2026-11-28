//! Durations as Compose writes and prints them (`1m30s`, `-5s`, `500ms`).

use std::fmt;
use std::time::Duration;

use serde::Serialize;

const SECOND: u64 = 1_000_000_000;

/// A length of time in nanoseconds. It can be negative: Compose accepts `-5s` and hands it to the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize)]
pub struct Period(pub i64);

impl Period {
    /// No time at all.
    pub const ZERO: Period = Period(0);

    /// This many nanoseconds.
    #[must_use]
    pub const fn from_nanos(nanos: i64) -> Self {
        Self(nanos)
    }

    /// This many microseconds.
    #[must_use]
    pub const fn from_micros(micros: i64) -> Self {
        Self(micros.saturating_mul(1000))
    }

    /// This many milliseconds.
    #[must_use]
    pub const fn from_millis(millis: i64) -> Self {
        Self(millis.saturating_mul(1_000_000))
    }

    /// This many seconds.
    #[must_use]
    pub const fn from_secs(secs: i64) -> Self {
        Self(secs.saturating_mul(1_000_000_000))
    }

    /// The length in nanoseconds.
    #[must_use]
    pub const fn as_nanos(self) -> i64 {
        self.0
    }

    /// Whether it is below zero.
    #[must_use]
    pub const fn is_negative(self) -> bool {
        self.0 < 0
    }

    /// As a standard duration, which cannot be negative: `None` when this one is.
    #[must_use]
    pub fn to_std(self) -> Option<Duration> {
        u64::try_from(self.0).ok().map(Duration::from_nanos)
    }
}

/// `digits` of a fraction over `scale` (a power of ten), without trailing zeros, with its leading dot.
fn fraction(part: u64, scale: u64) -> String {
    if part == 0 {
        return String::new();
    }
    let width = scale.to_string().len() - 1;
    let digits = format!("{part:0width$}");
    format!(".{}", digits.trim_end_matches('0'))
}

impl fmt::Display for Period {
    /// The way Go prints a duration, which is what `docker compose config` shows: `1m30s`, `1h0m0s`, `1.5s`,
    /// `500ms`, `-5s`, `0s`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let nanos = self.0.unsigned_abs();
        let sign = if self.0 < 0 { "-" } else { "" };
        if nanos == 0 {
            return write!(f, "0s");
        }
        if nanos < SECOND {
            let (unit, scale) = match nanos {
                0..1_000 => ("ns", 1),
                1_000..1_000_000 => ("µs", 1_000),
                _ => ("ms", 1_000_000),
            };
            return write!(
                f,
                "{sign}{}{}{unit}",
                nanos / scale,
                fraction(nanos % scale, scale)
            );
        }
        let (secs, rest) = (nanos / SECOND, fraction(nanos % SECOND, SECOND));
        let (hours, minutes, seconds) = (secs / 3600, (secs / 60) % 60, secs % 60);
        match (hours, minutes) {
            (0, 0) => write!(f, "{sign}{seconds}{rest}s"),
            (0, _) => write!(f, "{sign}{minutes}m{seconds}{rest}s"),
            _ => write!(f, "{sign}{hours}h{minutes}m{seconds}{rest}s"),
        }
    }
}

/// Reads a duration as Compose does: an optional sign, then one or more numbers each with a unit (`ns`, `us`,
/// `ms`, `s`, `m`, `h`, `d`, `w`), as in `90s`, `1m30s`, `1.5h` or `-5s`. A bare `0` is zero. A fraction of a
/// nanosecond is cut off. `None` when the text is not that, or the length does not fit in 64 bits.
#[must_use]
pub fn parse_duration(text: &str) -> Option<Period> {
    let (negative, mut rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if rest == "0" {
        return Some(Period::ZERO);
    }
    if rest.is_empty() {
        return None;
    }
    let mut nanos: u64 = 0;
    while !rest.is_empty() {
        let whole_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        let (whole, after) = rest.split_at_checked(whole_len)?;
        let (part, after) = match after.strip_prefix('.') {
            Some(after) => {
                after.split_at_checked(after.bytes().take_while(u8::is_ascii_digit).count())?
            }
            None => ("", after),
        };
        if whole.is_empty() && part.is_empty() {
            return None;
        }
        let unit_len: usize = after
            .chars()
            .take_while(|c| !c.is_ascii_digit() && *c != '.')
            .map(char::len_utf8)
            .sum();
        let (unit, next) = after.split_at_checked(unit_len)?;
        let per_unit: u64 = match unit {
            "ns" => 1,
            "us" | "µs" | "μs" => 1_000,
            "ms" => 1_000_000,
            "s" => SECOND,
            "m" => 60 * SECOND,
            "h" => 3600 * SECOND,
            "d" => 86_400 * SECOND,
            "w" => 604_800 * SECOND,
            _ => return None,
        };
        let whole: u64 = if whole.is_empty() {
            0
        } else {
            whole.parse().ok()?
        };
        nanos = nanos.checked_add(whole.checked_mul(per_unit)?)?;
        // The fraction, digit by digit, so that nothing overflows and what is left over is cut off.
        let mut scale = per_unit;
        let mut extra: u64 = 0;
        for digit in part.bytes().take(18) {
            extra = extra.checked_add(u64::from(digit - b'0').checked_mul(scale / 10)?)?;
            extra += u64::from(digit - b'0') * (scale % 10) / 10;
            scale /= 10;
        }
        nanos = nanos.checked_add(extra)?;
        rest = next;
    }
    let nanos = i64::try_from(nanos).ok()?;
    Some(Period(if negative { -nanos } else { nanos }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading() {
        assert_eq!(parse_duration("90s"), Some(Period::from_secs(90)));
        assert_eq!(parse_duration("1m30s"), Some(Period::from_secs(90)));
        assert_eq!(parse_duration("1.5h"), Some(Period::from_secs(5400)));
        assert_eq!(parse_duration("250ms"), Some(Period::from_millis(250)));
        assert_eq!(
            parse_duration("1h2m3s4ms"),
            Some(Period::from_millis(3_723_004))
        );
        assert_eq!(parse_duration("2d"), Some(Period::from_secs(172_800)));
        assert_eq!(parse_duration("1w"), Some(Period::from_secs(604_800)));
        assert_eq!(parse_duration("0"), Some(Period::ZERO));
        assert_eq!(parse_duration("-0"), Some(Period::ZERO));
        assert_eq!(parse_duration("10us"), Some(Period::from_micros(10)));
        assert_eq!(parse_duration("-1m30s"), Some(Period::from_secs(-90)));
        assert_eq!(parse_duration("+5s"), Some(Period::from_secs(5)));
        assert_eq!(parse_duration(".5s"), Some(Period::from_millis(500)));
        assert_eq!(parse_duration("5.s"), Some(Period::from_secs(5)));
        assert_eq!(parse_duration("1.5ns"), Some(Period::from_nanos(1)));
        assert_eq!(parse_duration("1s1h"), Some(Period::from_secs(3601)));
        assert_eq!(
            parse_duration("2562047h"),
            Some(Period::from_secs(2_562_047 * 3600))
        );
        let bad = [
            "", "30", "s", "1x", "1m 30s", "1.s.", ".s", "1e3s", "-5", "- 5s", "--5s", "1h-5m",
            "1H", "1y", "2562048h", "9999999h", "-", "+",
        ];
        for text in bad {
            assert_eq!(parse_duration(text), None, "{text}");
        }
    }

    #[test]
    fn printing_as_go_does() {
        let cases = [
            ("0s", "0s"),
            ("5s", "5s"),
            ("90s", "1m30s"),
            ("1h", "1h0m0s"),
            ("1.5s", "1.5s"),
            ("1500ms", "1.5s"),
            ("500ms", "500ms"),
            ("0.5ms", "500µs"),
            ("1500ns", "1.5µs"),
            ("1ns", "1ns"),
            ("-5s", "-5s"),
            ("-1.5h", "-1h30m0s"),
            ("1d", "24h0m0s"),
            ("1w2d", "216h0m0s"),
            ("1m0.25s", "1m0.25s"),
        ];
        for (written, printed) in cases {
            assert_eq!(
                parse_duration(written).unwrap().to_string(),
                printed,
                "{written}"
            );
        }
        assert_eq!(Period::from_secs(-5).to_std(), None);
        assert_eq!(Period::from_secs(5).to_std(), Some(Duration::from_secs(5)));
    }
}
