//! Dates and times written without quotes.
//!
//! YAML reads `2024-01-01` as a timestamp, not as text, and Compose then hands the program Go's rendering of
//! it: `2024-01-01 00:00:00 +0000 UTC`. That is what the container gets, so that is what this module gives.

/// The fields of a timestamp as written.
struct Stamp {
    year: u32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    /// The fraction of a second, as up to nine digits without trailing zeros.
    fraction: String,
    /// The zone offset in minutes east of UTC.
    offset: i32,
}

/// Go's rendering of `text` when it is one of the timestamp forms Compose's YAML reader takes, else `None`.
///
/// The forms: `YYYY-M-D`; `YYYY-M-DTh:m:s[.fraction]` followed by `Z` or `+hh:mm` or `-hh:mm`; and
/// `YYYY-M-D h:m:s[.fraction]` (no zone). Months, days and the parts of the time may be one or two digits.
/// A date that does not exist (`2023-02-29`) is not a timestamp and stays text.
pub(crate) fn go_time(text: &str) -> Option<String> {
    let stamp = parse(text)?;
    let mut out = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        stamp.year, stamp.month, stamp.day, stamp.hour, stamp.minute, stamp.second
    );
    if !stamp.fraction.is_empty() {
        out.push('.');
        out.push_str(&stamp.fraction);
    }
    let sign = if stamp.offset < 0 { '-' } else { '+' };
    let (hours, minutes) = (stamp.offset.abs() / 60, stamp.offset.abs() % 60);
    let zone = format!("{sign}{hours:02}{minutes:02}");
    // Go names the zone only when it is UTC; any other offset is printed twice.
    let name = if stamp.offset == 0 {
        "UTC"
    } else {
        zone.as_str()
    };
    Some(format!("{out} {zone} {name}"))
}

/// Takes one or two digits (or exactly `width` digits when it is given) from the front of `s`.
fn number(s: &str, width: Option<usize>) -> Option<(u32, &str)> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    let take = match width {
        Some(width) if digits >= width => width,
        Some(_) => return None,
        None if digits == 0 => return None,
        None => digits.min(2),
    };
    let (head, rest) = s.split_at_checked(take)?;
    Some((head.parse().ok()?, rest))
}

fn parse(text: &str) -> Option<Stamp> {
    let (year, rest) = number(text, Some(4))?;
    let (month, rest) = number(rest.strip_prefix('-')?, None)?;
    let (day, rest) = number(rest.strip_prefix('-')?, None)?;
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if day == 0 || day > days {
        return None;
    }
    let mut stamp = Stamp {
        year,
        month,
        day,
        hour: 0,
        minute: 0,
        second: 0,
        fraction: String::new(),
        offset: 0,
    };
    if rest.is_empty() {
        return Some(stamp);
    }
    let (with_zone, rest) = match rest.strip_prefix(['T', 't']) {
        Some(rest) => (true, rest),
        None => (false, rest.strip_prefix(' ')?.trim_start_matches(' ')),
    };
    let (hour, rest) = number(rest, None)?;
    let (minute, rest) = number(rest.strip_prefix(':')?, None)?;
    let (second, mut rest) = number(rest.strip_prefix(':')?, None)?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    (stamp.hour, stamp.minute, stamp.second) = (hour, minute, second);
    if let Some(after) = rest.strip_prefix(['.', ',']) {
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let (fraction, after) = after.split_at_checked(digits)?;
        if fraction.is_empty() {
            return None;
        }
        let kept: String = fraction.chars().take(9).collect();
        stamp.fraction = kept.trim_end_matches('0').to_owned();
        rest = after;
    }
    if !with_zone {
        return rest.is_empty().then_some(stamp);
    }
    if rest == "Z" {
        return Some(stamp);
    }
    let sign = match rest.bytes().next()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (hours, rest) = number(rest.get(1..)?, Some(2))?;
    let (minutes, rest) = number(rest.strip_prefix(':')?, Some(2))?;
    if !rest.is_empty() || hours > 24 || minutes > 59 {
        return None;
    }
    stamp.offset = sign * i32::try_from(hours * 60 + minutes).ok()?;
    Some(stamp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_as_go_prints_them() {
        let cases = [
            ("2024-01-01", "2024-01-01 00:00:00 +0000 UTC"),
            ("2024-1-2", "2024-01-02 00:00:00 +0000 UTC"),
            ("2024-01-01T10:20:30Z", "2024-01-01 10:20:30 +0000 UTC"),
            (
                "2024-01-01T10:20:30+05:30",
                "2024-01-01 10:20:30 +0530 +0530",
            ),
            (
                "2024-01-01T10:20:30-08:00",
                "2024-01-01 10:20:30 -0800 -0800",
            ),
            ("2024-01-01 10:20:30", "2024-01-01 10:20:30 +0000 UTC"),
            ("2024-01-01  10:20:30.5", "2024-01-01 10:20:30.5 +0000 UTC"),
            (
                "2024-01-01T10:20:30.1234567891Z",
                "2024-01-01 10:20:30.123456789 +0000 UTC",
            ),
            ("2024-01-01T10:20:30.000Z", "2024-01-01 10:20:30 +0000 UTC"),
            ("2024-01-01T1:2:3Z", "2024-01-01 01:02:03 +0000 UTC"),
            ("2024-01-01T00:00:00-00:00", "2024-01-01 00:00:00 +0000 UTC"),
            ("2024-02-29", "2024-02-29 00:00:00 +0000 UTC"),
            ("0001-01-01", "0001-01-01 00:00:00 +0000 UTC"),
        ];
        for (written, read) in cases {
            assert_eq!(go_time(written).as_deref(), Some(read), "{written}");
        }
    }

    #[test]
    fn what_is_not_a_timestamp() {
        let texts = [
            "2024-01-01t10:20:30z",
            "2024-01-01 10:20:30 +01:00",
            "2024-01-01T10:20",
            "2024-13-01",
            "2024-02-30",
            "2023-02-29",
            "2024-01-01T25:00:00Z",
            "12-01-2024",
            "2024-01",
            "20240101",
            "2024-01-01T10:20:30",
            "99999-01-01",
            "2024-01-01Z",
            "2024-12-31T23:59:60Z",
            "2024-01-01T10:20:30+0530",
            "2024-01-01T10:20:30 Z",
            "",
            "2024-01-01T10:20:30.Z",
        ];
        for text in texts {
            assert_eq!(go_time(text), None, "{text}");
        }
    }
}
