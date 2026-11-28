use crate::body::HealthConfig;
use crate::error::ApiError;

/// The shortest interval, timeout or start period a healthcheck may have: one millisecond. Zero means "inherit".
pub const MIN_HEALTH_DURATION_NANOS: i64 = 1_000_000;

fn unit_nanos(unit: &str) -> Option<i128> {
    match unit {
        "ns" => Some(1),
        "us" | "\u{b5}s" | "\u{3bc}s" => Some(1_000),
        "ms" => Some(1_000_000),
        "s" => Some(1_000_000_000),
        "m" => Some(60_000_000_000),
        "h" => Some(3_600_000_000_000),
        _ => None,
    }
}

fn split_digits(s: &str) -> (&str, &str) {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    s.split_at_checked(n).unwrap_or((s, ""))
}

/// One `1.5h` term: its nanoseconds and what follows it.
fn term(s: &str) -> Option<(i128, &str)> {
    let (int, after) = split_digits(s);
    let (frac, after) = match after.strip_prefix('.') {
        Some(a) => split_digits(a),
        None => ("", after),
    };
    if (int.is_empty() && frac.is_empty()) || int.len() > 19 {
        return None;
    }
    let unit_len = after
        .find(|c: char| c == '.' || c.is_ascii_digit())
        .unwrap_or(after.len());
    let (unit, rest) = after.split_at_checked(unit_len)?;
    let scale = unit_nanos(unit)?;
    let whole = if int.is_empty() {
        0
    } else {
        int.parse::<i128>().ok()?
    };
    let frac = frac.get(..frac.len().min(18)).unwrap_or_default();
    let part = if frac.is_empty() {
        0
    } else {
        let digits = u32::try_from(frac.len()).ok()?;
        frac.parse::<i128>().ok()? * scale / 10_i128.pow(digits)
    };
    Some((whole * scale + part, rest))
}

/// Reads a duration the way Go's `time.ParseDuration` does: `300ms`, `10m`, `1h30m`, `1.5h`, `-2s`, `0`.
///
/// # Errors
/// A 400 when the text is not a Go duration or does not fit 64 bits of nanoseconds.
pub fn parse_go_duration(s: &str) -> Result<i64, ApiError> {
    let bad = || ApiError::bad_request(format!("invalid duration {:?}", super::excerpt(s)));
    let (negative, body) = match s.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    if body == "0" {
        return Ok(0);
    }
    if body.is_empty() {
        return Err(bad());
    }
    let mut total: i128 = 0;
    let mut rest = body;
    while !rest.is_empty() {
        let (nanos, next) = term(rest).ok_or_else(bad)?;
        total += nanos;
        if total > i128::from(i64::MAX) {
            return Err(bad());
        }
        rest = next;
    }
    i64::try_from(if negative { -total } else { total }).map_err(|_| bad())
}

/// Checks a healthcheck the way Docker's create does.
///
/// # Errors
/// A 400 in Docker's words: a duration between zero and one millisecond, a negative one, negative retries, or a
/// `Test` that does not start with `NONE`, `CMD` or `CMD-SHELL`.
pub fn validate_healthcheck(h: &HealthConfig) -> Result<(), ApiError> {
    let durations = [
        ("Interval", h.interval),
        ("Timeout", h.timeout),
        ("StartPeriod", h.start_period),
        ("StartInterval", h.start_interval),
    ];
    for (name, nanos) in durations {
        if nanos != 0 && nanos < MIN_HEALTH_DURATION_NANOS {
            return Err(ApiError::bad_request(format!(
                "{name} in Healthcheck cannot be less than 1ms"
            )));
        }
    }
    if h.retries < 0 {
        return Err(ApiError::bad_request(
            "Retries in Healthcheck cannot be negative",
        ));
    }
    match h.test.first().map(String::as_str) {
        None | Some("NONE" | "CMD" | "CMD-SHELL") => Ok(()),
        Some(other) => Err(ApiError::bad_request(format!(
            "Unknown type {:?} in Healthcheck test (expected NONE, CMD or CMD-SHELL)",
            super::excerpt(other)
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_durations() {
        let cases = [
            ("0", 0),
            ("10m", 600_000_000_000),
            ("1h30m", 5_400_000_000_000),
            ("1.5h", 5_400_000_000_000),
            ("300ms", 300_000_000),
            ("-2s", -2_000_000_000),
            ("+2s", 2_000_000_000),
            ("1h2m3s4ms5us6ns", 3_723_004_005_006),
            (".5s", 500_000_000),
            ("5.s", 5_000_000_000),
            ("1µs", 1_000),
            ("1μs", 1_000),
            ("2562047h", 2_562_047 * 3_600_000_000_000),
        ];
        for (text, nanos) in cases {
            assert_eq!(parse_go_duration(text).unwrap(), nanos, "{text}");
        }
        for bad in [
            "",
            "-",
            "10",
            "1d",
            "m",
            ".s",
            "1 s",
            "s1",
            "1h-2m",
            "9999999999h",
            "1e3s",
            "99999999999999999999s",
        ] {
            assert_eq!(parse_go_duration(bad).unwrap_err().status(), 400, "{bad}");
        }
    }

    #[test]
    fn healthchecks() {
        let ok = HealthConfig {
            test: vec!["CMD-SHELL".into(), "true".into()],
            interval: 1_000_000,
            retries: 3,
            ..HealthConfig::default()
        };
        validate_healthcheck(&ok).unwrap();
        validate_healthcheck(&HealthConfig::default()).unwrap();
        let short = HealthConfig {
            timeout: 999_999,
            ..ok.clone()
        };
        assert_eq!(
            validate_healthcheck(&short).unwrap_err().to_string(),
            "Timeout in Healthcheck cannot be less than 1ms"
        );
        let negative = HealthConfig {
            interval: -1,
            ..ok.clone()
        };
        assert!(validate_healthcheck(&negative).is_err());
        let retries = HealthConfig {
            retries: -1,
            ..ok.clone()
        };
        assert!(validate_healthcheck(&retries).is_err());
        let test = HealthConfig {
            test: vec!["true".into()],
            ..ok
        };
        assert!(validate_healthcheck(&test).is_err());
    }
}
