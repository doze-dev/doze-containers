use std::fmt;
use std::str::FromStr;

use crate::error::ApiError;

/// A Docker API version, `1.54`. Ordered the way Docker orders them: by number, not as text (`1.9 < 1.10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ApiVersion {
    /// The part before the dot. Always 1 so far.
    pub major: u32,
    /// The part after the dot.
    pub minor: u32,
}

impl ApiVersion {
    /// The version `major.minor`.
    #[must_use]
    pub const fn new(major: u32, minor: u32) -> Self {
        Self { major, minor }
    }
}

impl FromStr for ApiVersion {
    type Err = ApiError;

    fn from_str(s: &str) -> Result<Self, ApiError> {
        let bad = || {
            ApiError::bad_request(format!(
                "not an API version: {:?}",
                s.chars().take(40).collect::<String>()
            ))
        };
        let (major, minor) = s.split_once('.').ok_or_else(bad)?;
        let number = |part: &str| {
            if part.is_empty() || part.len() > 6 || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            part.parse::<u32>().map_err(|_| bad())
        };
        Ok(Self::new(number(major)?, number(minor)?))
    }
}

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// The range of API versions a server speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Supported {
    /// The oldest client version served.
    pub min: ApiVersion,
    /// The newest, which is also what a request without a version prefix means.
    pub max: ApiVersion,
}

impl Supported {
    /// What this crate's types were written against: 1.54 (the engine the requests were recorded on) down to 1.44.
    pub const DEFAULT: Self = Self {
        min: ApiVersion::new(1, 44),
        max: ApiVersion::new(1, 54),
    };

    /// The version to serve a request at: the client's if it is in range, the newest if it named none.
    ///
    /// # Errors
    /// A 400 in Docker's words when the client's version is newer than `max` or older than `min`.
    pub fn negotiate(&self, requested: Option<ApiVersion>) -> Result<ApiVersion, ApiError> {
        let Some(v) = requested else {
            return Ok(self.max);
        };
        if v > self.max {
            return Err(ApiError::BadRequest(format!(
                "client version {v} is too new. Maximum supported API version is {}",
                self.max
            )));
        }
        if v < self.min {
            return Err(ApiError::BadRequest(format!(
                "client version {v} is too old. Minimum supported API version is {}, please upgrade your client to a newer version",
                self.min
            )));
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> ApiVersion {
        s.parse().unwrap()
    }

    #[test]
    fn parses_and_orders_by_number() {
        assert_eq!(v("1.54"), ApiVersion::new(1, 54));
        assert!(v("1.9") < v("1.10"));
        assert!(v("1.54") > v("1.44"));
        assert!(v("2.0") > v("1.99"));
        assert_eq!(v("1.54").to_string(), "1.54");
        for bad in [
            "",
            "1",
            "1.",
            ".5",
            "1.5.1",
            "a.b",
            "1.-5",
            "v1.54",
            "1.5 ",
            "1.99999999999",
        ] {
            assert!(bad.parse::<ApiVersion>().is_err(), "{bad}");
        }
    }

    #[test]
    fn negotiates() {
        let s = Supported::DEFAULT;
        assert_eq!(s.negotiate(None).unwrap(), s.max);
        assert_eq!(s.negotiate(Some(v("1.44"))).unwrap(), v("1.44"));
        assert_eq!(s.negotiate(Some(v("1.54"))).unwrap(), v("1.54"));
        let new = s.negotiate(Some(v("1.99"))).unwrap_err();
        assert_eq!(new.status(), 400);
        assert_eq!(
            new.to_string(),
            "client version 1.99 is too new. Maximum supported API version is 1.54"
        );
        let old = s.negotiate(Some(v("1.24"))).unwrap_err();
        assert_eq!(old.status(), 400);
        assert_eq!(
            old.to_string(),
            "client version 1.24 is too old. Minimum supported API version is 1.44, please upgrade your client to a newer version"
        );
    }
}
