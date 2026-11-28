use crate::error::ApiError;

/// Whether `s` is `[a-zA-Z0-9][a-zA-Z0-9_.-]+`: the rule for container and volume names.
pub(crate) fn is_restricted_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    let first = bytes.next().is_some_and(|b| b.is_ascii_alphanumeric());
    first
        && s.len() >= 2
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Checks a container name (`/?[a-zA-Z0-9][a-zA-Z0-9_.-]+`) and gives it back without the leading slash.
///
/// # Errors
/// A 400 in Docker's words.
pub fn validate_container_name(name: &str) -> Result<&str, ApiError> {
    let bare = name.strip_prefix('/').unwrap_or(name);
    if is_restricted_name(bare) {
        Ok(bare)
    } else {
        Err(ApiError::bad_request(format!(
            "Invalid container name ({}), only [a-zA-Z0-9][a-zA-Z0-9_.-] are allowed",
            super::excerpt(name)
        )))
    }
}

/// Finds what a client meant by an id, an id prefix or a name, in Docker's order: a whole id, then a name, then
/// a prefix that only one id starts with. `items` are `(id, name)` pairs; `kind` is the word for the error (`container`).
///
/// # Errors
/// A 404 (`No such container: x`) when nothing matches; a 400 when several ids start with the prefix.
pub fn resolve_id<'a, I>(kind: &str, needle: &str, items: I) -> Result<&'a str, ApiError>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let wanted_name = needle.strip_prefix('/').unwrap_or(needle);
    let mut by_name = None;
    let mut by_prefix = None;
    let mut prefix_matches = 0_usize;
    for (id, name) in items {
        if id == needle {
            return Ok(id);
        }
        if name.strip_prefix('/').unwrap_or(name) == wanted_name {
            by_name = Some(id);
        }
        if !needle.is_empty() && id.starts_with(needle) {
            prefix_matches += 1;
            by_prefix = Some(id);
        }
    }
    match (by_name, by_prefix, prefix_matches) {
        (Some(id), _, _) | (None, Some(id), 1) => Ok(id),
        (None, Some(_), _) => Err(ApiError::bad_request(format!(
            "multiple IDs found with provided prefix: {}",
            super::excerpt(needle)
        ))),
        _ => Err(ApiError::NotFound(format!(
            "No such {kind}: {}",
            super::excerpt(needle)
        ))),
    }
}

/// A restart policy, checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPolicyKind {
    /// `no` or the empty name: never restart.
    No,
    /// `always`: restart whatever the exit code, and at engine start.
    Always,
    /// `unless-stopped`: like `always`, but not after a person stopped it.
    UnlessStopped,
    /// `on-failure`: restart after a non-zero exit, at most `max_retries` times (zero is no limit).
    OnFailure {
        /// The retry limit.
        max_retries: u32,
    },
}

impl RestartPolicyKind {
    /// The name on the wire.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::No => "no",
            Self::Always => "always",
            Self::UnlessStopped => "unless-stopped",
            Self::OnFailure { .. } => "on-failure",
        }
    }
}

/// Checks a `RestartPolicy` (`Name` and `MaximumRetryCount`).
///
/// # Errors
/// A 400 for an unknown name, a negative count, or a count with a policy other than `on-failure`.
pub fn parse_restart_policy(
    name: &str,
    max_retry_count: i64,
) -> Result<RestartPolicyKind, ApiError> {
    let bad = |why: &str| ApiError::bad_request(format!("invalid restart policy: {why}"));
    let kind = match name {
        "" | "no" => RestartPolicyKind::No,
        "always" => RestartPolicyKind::Always,
        "unless-stopped" => RestartPolicyKind::UnlessStopped,
        "on-failure" => {
            let max_retries = u32::try_from(max_retry_count)
                .map_err(|_| bad("maximum retry count cannot be negative"))?;
            return Ok(RestartPolicyKind::OnFailure { max_retries });
        }
        other => {
            return Err(bad(&format!(
                "unknown policy '{}'; use one of 'no', 'always', 'on-failure', or 'unless-stopped'",
                super::excerpt(other)
            )));
        }
    };
    if max_retry_count < 0 {
        return Err(bad(
            "maximum retry count can only be used with 'on-failure' and cannot be negative",
        ));
    }
    if max_retry_count != 0 {
        return Err(bad(
            "maximum retry count can only be used with 'on-failure'",
        ));
    }
    Ok(kind)
}

/// The bytes of `ctrl-p,ctrl-q`, the sequence that detaches when the client names none.
pub const DEFAULT_DETACH_KEYS: [u8; 2] = [16, 17];

/// The punctuation that has a control code, in code order after `z`: `ctrl-[` is 27 (escape), `ctrl-_` is 31.
const CTRL_PUNCTUATION: &[u8] = b"[\\]^_";

fn ctrl_code(key: &str) -> Option<u8> {
    let &[c] = key.strip_prefix("ctrl-")?.as_bytes() else {
        return None;
    };
    match c {
        b'@' => Some(0),
        b'a'..=b'z' => Some(c - b'a' + 1),
        _ => CTRL_PUNCTUATION
            .iter()
            .position(|p| *p == c)
            .and_then(|i| u8::try_from(27 + i).ok()),
    }
}

/// Reads a detach-key sequence: keys separated by commas, each one character or `ctrl-` and one of `a-z @ [ \ ] ^ _`.
///
/// # Errors
/// A 400 naming the key that is neither.
pub fn parse_detach_keys(keys: &str) -> Result<Vec<u8>, ApiError> {
    keys.split(',')
        .map(|key| match key.as_bytes() {
            &[b] => Ok(b),
            _ if key == "DEL" => Ok(127),
            _ => ctrl_code(key).ok_or_else(|| {
                ApiError::bad_request(format!("Unknown character: '{}'", super::excerpt(key)))
            }),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_names() {
        for good in ["web", "/web", "a1", "my_app.v2-x", "0a"] {
            assert!(validate_container_name(good).is_ok(), "{good}");
        }
        assert_eq!(validate_container_name("/web").unwrap(), "web");
        for bad in [
            "", "/", "a", "/a", "-web", ".web", "_web", "we b", "web/1", "//web", "wéb", "web:1",
        ] {
            assert_eq!(
                validate_container_name(bad).unwrap_err().status(),
                400,
                "{bad}"
            );
        }
        assert_eq!(
            validate_container_name("-x").unwrap_err().to_string(),
            "Invalid container name (-x), only [a-zA-Z0-9][a-zA-Z0-9_.-] are allowed"
        );
    }

    #[test]
    fn id_resolution() {
        let items = [
            ("abc123", "/web"),
            ("abd456", "/db"),
            ("ffff00", "/abd456x"),
            ("eeee11", "ab"),
        ];
        let find = |needle: &str| resolve_id("container", needle, items.iter().copied());
        assert_eq!(find("abc123").unwrap(), "abc123");
        assert_eq!(find("abc").unwrap(), "abc123");
        assert_eq!(find("web").unwrap(), "abc123");
        assert_eq!(find("/web").unwrap(), "abc123");
        assert_eq!(find("f").unwrap(), "ffff00");
        // A name wins over a prefix, and a whole id over both.
        assert_eq!(find("ab").unwrap(), "eeee11");
        assert_eq!(find("abd456").unwrap(), "abd456");
        let ambiguous = find("a").unwrap_err();
        assert_eq!(
            ambiguous.to_string(),
            "multiple IDs found with provided prefix: a"
        );
        assert_eq!(ambiguous.status(), 400);
        let missing = find("zzz").unwrap_err();
        assert_eq!(
            (missing.status(), missing.to_string().as_str()),
            (404, "No such container: zzz")
        );
        assert_eq!(find("").unwrap_err().status(), 404);
    }

    #[test]
    fn restart_policies() {
        assert_eq!(parse_restart_policy("", 0).unwrap(), RestartPolicyKind::No);
        assert_eq!(
            parse_restart_policy("no", 0).unwrap(),
            RestartPolicyKind::No
        );
        assert_eq!(
            parse_restart_policy("always", 0).unwrap(),
            RestartPolicyKind::Always
        );
        assert_eq!(
            parse_restart_policy("unless-stopped", 0).unwrap().name(),
            "unless-stopped"
        );
        assert_eq!(
            parse_restart_policy("on-failure", 3).unwrap(),
            RestartPolicyKind::OnFailure { max_retries: 3 }
        );
        assert_eq!(
            parse_restart_policy("on-failure", 0).unwrap(),
            RestartPolicyKind::OnFailure { max_retries: 0 }
        );
        for (name, count) in [
            ("always", 1),
            ("no", 2),
            ("", 1),
            ("on-failure", -1),
            ("sometimes", 0),
            ("Always", 0),
        ] {
            assert_eq!(
                parse_restart_policy(name, count).unwrap_err().status(),
                400,
                "{name} {count}"
            );
        }
    }

    #[test]
    fn detach_keys() {
        assert_eq!(
            parse_detach_keys("ctrl-p,ctrl-q").unwrap(),
            DEFAULT_DETACH_KEYS
        );
        assert_eq!(parse_detach_keys("ctrl-a,d").unwrap(), [1, b'd']);
        assert_eq!(
            parse_detach_keys("ctrl-@,ctrl-[,ctrl-\\,ctrl-],ctrl-^,ctrl-_,DEL").unwrap(),
            [0, 27, 28, 29, 30, 31, 127]
        );
        assert_eq!(parse_detach_keys("ctrl-z").unwrap(), [26]);
        assert_eq!(parse_detach_keys("a,b,c").unwrap(), b"abc");
        for bad in [
            "", "ctrl-", "ctrl-1", "ctrl-P", "ctrl-pp", "ab", "a,,b", "é", "shift-a",
        ] {
            assert_eq!(parse_detach_keys(bad).unwrap_err().status(), 400, "{bad}");
        }
        assert_eq!(
            parse_detach_keys("ctrl-1").unwrap_err().to_string(),
            "Unknown character: 'ctrl-1'"
        );
    }
}
