//! Byte sizes (`512m`, `1gb`), durations (`1m30s`) and the integer spellings YAML allows.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::Serialize;

/// A number of bytes, as Compose writes memory and size limits. `-1` is allowed where Compose means "unlimited".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct ByteSize(pub i64);

/// A byte size that could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{0:?} is not a byte size: expected a number with an optional unit b, k, m, g, t or p (as in 512m or 1gb)"
)]
pub struct ByteSizeError(pub String);

impl ByteSize {
    /// The number of bytes.
    #[must_use]
    pub fn bytes(self) -> i64 {
        self.0
    }
}

impl fmt::Display for ByteSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for ByteSize {
    type Err = ByteSizeError;

    /// Reads a size the way Compose does: a plain integer is bytes; otherwise a decimal number, an optional
    /// space, and a unit (`k`, `kb`, `kib` and so on, any case), all powers of 1024.
    fn from_str(s: &str) -> Result<Self, ByteSizeError> {
        let bad = || ByteSizeError(s.chars().take(40).collect());
        if let Ok(n) = s.parse::<i64>() {
            return Ok(Self(n));
        }
        let unit_at = s.find(|c: char| c.is_ascii_alphabetic() && c != 'e' && c != 'E');
        let (number, unit) = match unit_at {
            Some(at) => s.split_at_checked(at).ok_or_else(bad)?,
            None => (s, ""),
        };
        let number = number.strip_suffix(' ').unwrap_or(number);
        let starts_ok = number
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_digit() || b == b'.');
        let chars_ok = number
            .bytes()
            .all(|b| b.is_ascii_digit() || b".eE+-".contains(&b));
        if !starts_ok || !chars_ok || !unit.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err(bad());
        }
        let multiplier = unit_multiplier(unit).ok_or_else(bad)?;
        let amount: f64 = number.parse().map_err(|_| bad())?;
        let bytes = amount * multiplier;
        let whole_bytes_needed = unit.is_empty() || unit.eq_ignore_ascii_case("b");
        if !bytes.is_finite() || bytes >= 9.223_372_036_854_776e18 {
            return Err(bad());
        }
        if whole_bytes_needed && bytes.fract() != 0.0 {
            return Err(bad());
        }
        #[allow(clippy::cast_possible_truncation)]
        Ok(Self(bytes as i64))
    }
}

fn unit_multiplier(unit: &str) -> Option<f64> {
    let unit = unit.to_ascii_lowercase();
    if unit.is_empty() || unit == "b" {
        return Some(1.0);
    }
    let mut chars = unit.chars();
    let power = match chars.next()? {
        'k' => 1,
        'm' => 2,
        'g' => 3,
        't' => 4,
        'p' => 5,
        _ => return None,
    };
    match chars.as_str() {
        "" | "b" | "ib" => Some(1024f64.powi(power)),
        _ => None,
    }
}

/// Reads a duration as Compose writes them: one or more numbers each with a unit (`ns`, `us`, `ms`, `s`, `m`,
/// `h`, `d`, `w`), as in `90s`, `1m30s` or `1.5h`. A bare `0` is zero. Negative durations are refused.
#[must_use]
pub fn parse_duration(s: &str) -> Option<Duration> {
    if s == "0" {
        return Some(Duration::ZERO);
    }
    let mut rest = s.strip_prefix('+').unwrap_or(s);
    if rest.is_empty() {
        return None;
    }
    let mut nanos: f64 = 0.0;
    while !rest.is_empty() {
        let number_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        let (number, after) = rest.split_at_checked(number_len)?;
        let unit_len = after
            .chars()
            .take_while(|c| !c.is_ascii_digit() && *c != '.')
            .map(char::len_utf8)
            .sum();
        let (unit, next) = after.split_at_checked(unit_len)?;
        let per_unit: f64 = match unit {
            "ns" => 1.0,
            "us" | "µs" | "μs" => 1e3,
            "ms" => 1e6,
            "s" => 1e9,
            "m" => 60e9,
            "h" => 3600e9,
            "d" => 86_400e9,
            "w" => 604_800e9,
            _ => return None,
        };
        if number.is_empty() || number == "." {
            return None;
        }
        nanos += number.parse::<f64>().ok()? * per_unit;
        rest = next;
    }
    if !nanos.is_finite() || nanos >= 1.8e19 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(Duration::from_nanos(nanos.round() as u64))
}

/// Reads an integer the way YAML and Go do: decimal, `0x` hex, `0o` octal, `0b` binary, and a leading `0` as
/// octal (`0644`).
#[must_use]
pub fn parse_int(text: &str) -> Option<i64> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if digits.is_empty() || digits.starts_with(['+', '-']) {
        return None;
    }
    let value = if let Some(hex) = digits.strip_prefix("0x") {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        i64::from_str_radix(hex, 16).ok()?
    } else if let Some(binary) = digits.strip_prefix("0b") {
        if !binary.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        i64::from_str_radix(binary, 2).ok()?
    } else if let Some(octal) = digits.strip_prefix("0o") {
        if !octal.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        i64::from_str_radix(octal, 8).ok()?
    } else if digits.len() > 1
        && digits.starts_with('0')
        && digits.bytes().all(|b| (b'0'..=b'7').contains(&b))
    {
        i64::from_str_radix(digits, 8).ok()?
    } else if digits.bytes().all(|b| b.is_ascii_digit()) {
        // Parsed with its sign, so that the smallest 64-bit integer is read too.
        return format!("{}{digits}", if negative { "-" } else { "" })
            .parse()
            .ok();
    } else {
        return None;
    };
    Some(if negative { -value } else { value })
}

/// A float as Go prints it with `%v`, which is what Compose shows when a YAML number lands where text is
/// wanted: the shortest digits that read back the same, in exponent form when the exponent is below -4 or at
/// least 6 (`1e+06`, `1.5e+10`, `1e-05`), plain otherwise (`0.5`, `100000`).
pub(crate) fn go_float(value: f64) -> String {
    if !value.is_finite() || value == 0.0 {
        return format!("{value}");
    }
    let scientific = format!("{value:e}");
    let Some((mantissa, exponent)) = scientific.split_once('e') else {
        return scientific;
    };
    let Ok(exponent) = exponent.parse::<i32>() else {
        return scientific;
    };
    if (-4..6).contains(&exponent) {
        return format!("{value}");
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{:02}", exponent.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(s: &str) -> i64 {
        s.parse::<ByteSize>().unwrap().0
    }

    #[test]
    fn byte_sizes() {
        assert_eq!(size("1024"), 1024);
        assert_eq!(size("-1"), -1);
        assert_eq!(size("512m"), 512 * 1024 * 1024);
        assert_eq!(size("512M"), 512 * 1024 * 1024);
        assert_eq!(size("1gb"), 1 << 30);
        assert_eq!(size("1GiB"), 1 << 30);
        assert_eq!(size("2 kb"), 2048);
        assert_eq!(size("1.5k"), 1536);
        assert_eq!(size("64b"), 64);
        assert_eq!(size("1e3"), 1000);
        assert_eq!(size("1t"), 1 << 40);
        for bad in [
            "",
            "m",
            "12x",
            "1.5",
            "1.5b",
            "1kbb",
            "ten",
            "1 2",
            "99999999999999999999g",
            "-5m",
        ] {
            assert!(bad.parse::<ByteSize>().is_err(), "{bad}");
        }
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90s"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("1m30s"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("1.5h"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("250ms"), Some(Duration::from_millis(250)));
        assert_eq!(
            parse_duration("1h2m3s4ms"),
            Some(Duration::from_millis(3_723_004))
        );
        assert_eq!(parse_duration("2d"), Some(Duration::from_secs(172_800)));
        assert_eq!(parse_duration("1w"), Some(Duration::from_secs(604_800)));
        assert_eq!(parse_duration("0"), Some(Duration::ZERO));
        assert_eq!(parse_duration("10us"), Some(Duration::from_micros(10)));
        for bad in ["", "30", "s", "1x", "-5s", "1m 30s", "1.s.", ".s", "1e3s"] {
            assert_eq!(parse_duration(bad), None, "{bad}");
        }
    }

    #[test]
    fn integers() {
        assert_eq!(parse_int("12"), Some(12));
        assert_eq!(parse_int("-12"), Some(-12));
        assert_eq!(parse_int("+7"), Some(7));
        assert_eq!(parse_int("0"), Some(0));
        assert_eq!(parse_int("0644"), Some(0o644));
        assert_eq!(parse_int("0o17"), Some(15));
        assert_eq!(parse_int("0x1F"), Some(31));
        assert_eq!(parse_int("089"), Some(89));
        assert_eq!(parse_int("0b101"), Some(5));
        assert_eq!(parse_int("-9223372036854775808"), Some(i64::MIN));
        for bad in ["", "-", "1.0", "1e3", "--1", "0x", "12a", "8080:80"] {
            assert_eq!(parse_int(bad), None, "{bad}");
        }
    }

    #[test]
    fn floats_as_go_prints_them() {
        let cases = [
            (1e6, "1e+06"),
            (1e20, "1e+20"),
            (1.5e10, "1.5e+10"),
            (0.00001, "1e-05"),
            (0.0001, "0.0001"),
            (123_456_789.5, "1.234567895e+08"),
            (100_000.0, "100000"),
            (1.0, "1"),
            (0.5, "0.5"),
            (-0.0, "-0"),
            (1.1, "1.1"),
            (1e-7, "1e-07"),
            (12_345_678.9, "1.23456789e+07"),
            (-2.5e-9, "-2.5e-09"),
        ];
        for (value, want) in cases {
            assert_eq!(go_float(value), want);
        }
    }
}
