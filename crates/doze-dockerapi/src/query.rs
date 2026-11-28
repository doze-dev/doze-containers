use crate::error::ApiError;
use crate::filters::Filters;

/// The longest request target the router reads. `filters` can be long; nothing real comes near this.
pub const MAX_TARGET_BYTES: usize = 64 * 1024;

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Undoes `%XX` escapes. In a query string `+` is a space; in a path it is a plus.
///
/// # Errors
/// A 400 when an escape is cut short or not hex, or the result is not UTF-8.
pub fn percent_decode(s: &str, plus_is_space: bool) -> Result<String, ApiError> {
    let bad = || {
        ApiError::bad_request(format!(
            "invalid URL escape in {:?}",
            s.chars().take(80).collect::<String>()
        ))
    };
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'%' => {
                let hi = bytes.next().and_then(hex_value).ok_or_else(bad)?;
                let lo = bytes.next().and_then(hex_value).ok_or_else(bad)?;
                out.push((hi << 4) | lo);
            }
            b'+' if plus_is_space => out.push(b' '),
            _ => out.push(b),
        }
    }
    String::from_utf8(out).map_err(|_| bad())
}

/// A decoded query string. Lookups read it the way Docker's handlers read a Go form: the first value of a name wins.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pairs: Vec<(String, String)>,
}

impl Query {
    /// Splits and decodes what follows the `?`.
    ///
    /// # Errors
    /// A 400 when a name or value has a broken escape.
    pub fn parse(raw: &str) -> Result<Self, ApiError> {
        let mut pairs = Vec::new();
        for part in raw.split('&').filter(|p| !p.is_empty()) {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            pairs.push((percent_decode(name, true)?, percent_decode(value, true)?));
        }
        Ok(Self { pairs })
    }

    /// The first value of `name`, if it was sent at all.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Every value of `name`, in order (`t=a&t=b`).
    #[must_use]
    pub fn all(&self, name: &str) -> Vec<String> {
        self.pairs
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .collect()
    }

    /// The first value of `name`, or `None` when it is absent or empty.
    #[must_use]
    pub fn opt(&self, name: &str) -> Option<String> {
        self.get(name).filter(|v| !v.is_empty()).map(str::to_owned)
    }

    /// The first value of `name`, or the empty string.
    #[must_use]
    pub fn text(&self, name: &str) -> String {
        self.get(name).unwrap_or_default().to_owned()
    }

    /// A boolean as Docker reads one: absent, empty, `0`, `no`, `false` and `none` (in any case) are false; anything else is true.
    #[must_use]
    pub fn flag(&self, name: &str) -> bool {
        self.flag_or(name, false)
    }

    /// A boolean that is `default` when the parameter was not sent.
    #[must_use]
    pub fn flag_or(&self, name: &str, default: bool) -> bool {
        match self.get(name) {
            None => default,
            Some(v) => {
                let v = v.trim().to_ascii_lowercase();
                !matches!(v.as_str(), "" | "0" | "no" | "false" | "none")
            }
        }
    }

    /// A whole number, or `None` when absent or empty.
    ///
    /// # Errors
    /// A 400 when the value is not a number.
    pub fn int(&self, name: &str) -> Result<Option<i64>, ApiError> {
        match self.get(name) {
            None | Some("") => Ok(None),
            Some(v) => v.parse::<i64>().map(Some).map_err(|_| {
                ApiError::bad_request(format!(
                    "invalid value for {name}: {:?}",
                    v.chars().take(40).collect::<String>()
                ))
            }),
        }
    }

    /// The `filters` parameter.
    ///
    /// # Errors
    /// A 400 when it is not JSON in one of the two shapes Docker accepts.
    pub fn filters(&self) -> Result<Filters, ApiError> {
        Filters::parse(self.get("filters").unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_escapes() {
        assert_eq!(percent_decode("a%2Fb%3a1", false).unwrap(), "a/b:1");
        assert_eq!(percent_decode("a+b", false).unwrap(), "a+b");
        assert_eq!(percent_decode("a+b%2B", true).unwrap(), "a b+");
        assert_eq!(percent_decode("%E2%9C%93", true).unwrap(), "✓");
        for bad in ["%", "%2", "%zz", "a%2", "%ff"] {
            assert_eq!(
                percent_decode(bad, true).unwrap_err().status(),
                400,
                "{bad}"
            );
        }
    }

    #[test]
    fn booleans_as_docker_reads_them() {
        let q =
            Query::parse("a=1&b=true&c=True&d=0&e=false&f=&g=no&h=NONE&i=yes&j=False&k").unwrap();
        for name in ["a", "b", "c", "i"] {
            assert!(q.flag(name), "{name}");
        }
        for name in ["d", "e", "f", "g", "h", "j", "k", "absent"] {
            assert!(!q.flag(name), "{name}");
        }
        assert!(q.flag_or("absent", true));
        assert!(!q.flag_or("d", true));
    }

    #[test]
    fn values() {
        let q = Query::parse("t=a%3A1&t=b&n=12&bad=1x&empty=&&x=a=b").unwrap();
        assert_eq!(q.all("t"), ["a:1", "b"]);
        assert_eq!(q.get("t"), Some("a:1"));
        assert_eq!(q.int("n").unwrap(), Some(12));
        assert_eq!(q.int("empty").unwrap(), None);
        assert_eq!(q.int("absent").unwrap(), None);
        assert!(q.int("bad").is_err());
        assert_eq!(q.opt("empty"), None);
        assert_eq!(q.text("x"), "a=b");
        assert_eq!(Query::parse("").unwrap(), Query::default());
    }
}
