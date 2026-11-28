use crate::error::ApiError;

/// A Linux signal number, 1 to 64.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Signal(pub u8);

impl Signal {
    /// `SIGTERM`, what `docker stop` sends first.
    pub const TERM: Self = Self(15);
    /// `SIGKILL`, what `docker kill` sends when no signal is named.
    pub const KILL: Self = Self(9);

    /// The name with its `SIG` prefix, for the signals that have one.
    #[must_use]
    pub fn name(self) -> Option<String> {
        if let Some((name, _)) = NAMES
            .iter()
            .find(|(name, n)| *n == self.0 && *name != "IOT" && *name != "POLL")
        {
            return Some(format!("SIG{name}"));
        }
        match self.0 {
            34 => Some("SIGRTMIN".to_owned()),
            35..=49 => Some(format!("SIGRTMIN+{}", self.0 - 34)),
            50..=63 => Some(format!("SIGRTMAX-{}", 64 - self.0)),
            64 => Some("SIGRTMAX".to_owned()),
            _ => None,
        }
    }
}

/// Linux signal numbers on x86-64 and arm64 (they agree).
const NAMES: &[(&str, u8)] = &[
    ("HUP", 1),
    ("INT", 2),
    ("QUIT", 3),
    ("ILL", 4),
    ("TRAP", 5),
    ("ABRT", 6),
    ("IOT", 6),
    ("BUS", 7),
    ("FPE", 8),
    ("KILL", 9),
    ("USR1", 10),
    ("SEGV", 11),
    ("USR2", 12),
    ("PIPE", 13),
    ("ALRM", 14),
    ("TERM", 15),
    ("STKFLT", 16),
    ("CHLD", 17),
    ("CONT", 18),
    ("STOP", 19),
    ("TSTP", 20),
    ("TTIN", 21),
    ("TTOU", 22),
    ("URG", 23),
    ("XCPU", 24),
    ("XFSZ", 25),
    ("VTALRM", 26),
    ("PROF", 27),
    ("WINCH", 28),
    ("IO", 29),
    ("POLL", 29),
    ("PWR", 30),
    ("SYS", 31),
];

fn realtime(name: &str) -> Option<u8> {
    let offset = |s: &str| {
        s.parse::<u8>()
            .ok()
            .filter(|n| *n <= 15 && !s.starts_with('+'))
    };
    match name {
        "RTMIN" => Some(34),
        "RTMAX" => Some(64),
        _ => {
            if let Some(n) = name.strip_prefix("RTMIN+") {
                offset(n).map(|n| 34 + n)
            } else {
                name.strip_prefix("RTMAX-")
                    .and_then(offset)
                    .filter(|n| *n <= 14)
                    .map(|n| 64 - n)
            }
        }
    }
}

/// Reads a signal as `docker kill --signal` and `StopSignal` take it: `SIGTERM`, `TERM`, `term`, or `15`.
///
/// # Errors
/// A 400 for an unknown name, zero, or a number over 64.
pub fn parse_signal(raw: &str) -> Result<Signal, ApiError> {
    let bad = || ApiError::bad_request(format!("invalid signal: {}", super::excerpt(raw)));
    if raw
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_digit() || b == b'-' || b == b'+')
    {
        return match raw.parse::<u8>() {
            Ok(n) if (1..=64).contains(&n) && !raw.starts_with('+') => Ok(Signal(n)),
            _ => Err(bad()),
        };
    }
    let upper = raw.to_ascii_uppercase();
    let name = upper.strip_prefix("SIG").unwrap_or(&upper);
    NAMES
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, n)| *n)
        .or_else(|| realtime(name))
        .map(Signal)
        .ok_or_else(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_numbers() {
        for (text, n) in [
            ("SIGTERM", 15),
            ("TERM", 15),
            ("term", 15),
            ("sigterm", 15),
            ("15", 15),
            ("SIGKILL", 9),
            ("9", 9),
            ("SIGHUP", 1),
            ("SIGINT", 2),
            ("SIGQUIT", 3),
            ("SIGUSR1", 10),
            ("SIGUSR2", 12),
            ("SIGWINCH", 28),
            ("SIGIOT", 6),
            ("SIGPOLL", 29),
            ("SIGRTMIN", 34),
            ("SIGRTMIN+3", 37),
            ("RTMAX-14", 50),
            ("SIGRTMAX", 64),
            ("64", 64),
        ] {
            assert_eq!(parse_signal(text).unwrap(), Signal(n), "{text}");
        }
        assert_eq!(Signal::TERM, Signal(15));
        assert_eq!(Signal::KILL, Signal(9));
    }

    #[test]
    fn refuses() {
        for bad in [
            "",
            "0",
            "65",
            "-9",
            "+9",
            "SIGNOPE",
            "SIG",
            "SIGRTMIN+16",
            "SIGRTMAX-15",
            "SIGRTMIN++1",
            "1 5",
            "999",
        ] {
            let e = parse_signal(bad).unwrap_err();
            assert_eq!(e.status(), 400, "{bad}");
        }
        assert_eq!(
            parse_signal("NOPE").unwrap_err().to_string(),
            "invalid signal: NOPE"
        );
    }

    #[test]
    fn every_number_names_itself() {
        for n in 1..=64 {
            if n == 32 || n == 33 {
                assert_eq!(Signal(n).name(), None);
                continue;
            }
            let name = Signal(n).name().unwrap();
            assert_eq!(parse_signal(&name).unwrap(), Signal(n), "{name}");
        }
    }
}
