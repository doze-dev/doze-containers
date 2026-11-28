//! Path arithmetic on text, with `/` as the separator. Nothing here touches a disk.

/// Whether `p` is absolute: `/x`, a Windows drive (`C:\x`, `C:/x`) or a UNC path (`\\host\share`).
#[must_use]
pub fn is_absolute(p: &str) -> bool {
    if p.starts_with('/') || p.starts_with(r"\\") {
        return true;
    }
    let b = p.as_bytes();
    matches!(b, [drive, b':', sep, ..] if drive.is_ascii_alphabetic() && (*sep == b'/' || *sep == b'\\'))
}

/// The shortest equivalent path: no `.` parts, no doubled or trailing `/`, and `..` resolved where it can be.
/// An empty path is `.`. This is Go's `path.Clean`, which Compose applies to mount targets.
#[must_use]
pub fn clean(p: &str) -> String {
    let rooted = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => match parts.last() {
                Some(last) if *last != ".." => {
                    parts.pop();
                }
                _ if rooted => {}
                _ => parts.push(".."),
            },
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_owned(),
        (false, false) => joined,
    }
}

/// `rel` seen from the directory `base`, cleaned. An absolute `rel` is returned cleaned, without `base`.
#[must_use]
pub fn join(base: &str, rel: &str) -> String {
    if is_absolute(rel) || base.is_empty() {
        return clean(rel);
    }
    clean(&format!("{base}/{rel}"))
}

/// The directory a path is in: `/a/b.yaml` gives `/a`, `b.yaml` gives `.`.
#[must_use]
pub fn parent(p: &str) -> String {
    match p.rfind('/') {
        Some(0) => "/".to_owned(),
        Some(at) => clean(p.get(..at).unwrap_or(".")),
        None => ".".to_owned(),
    }
}

/// The last part of a path: `/a/my app/` gives `my app`.
#[must_use]
pub fn base_name(p: &str) -> &str {
    p.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
}

/// A path from a Compose file made absolute: `~` and `~/x` become the home directory (when one is given),
/// absolute paths are kept as written, and anything else is joined to `base_dir`. An empty path stays empty.
#[must_use]
pub fn resolve_path(base_dir: &str, p: &str, home: Option<&str>) -> String {
    let expanded = match (home, p) {
        (Some(home), "~") => home.to_owned(),
        (Some(home), _) if p.starts_with("~/") => {
            format!(
                "{}/{}",
                home.trim_end_matches('/'),
                p.get(2..).unwrap_or("")
            )
        }
        _ => p.to_owned(),
    };
    if expanded.is_empty() || is_absolute(&expanded) || expanded.starts_with('~') {
        return expanded;
    }
    join(base_dir, &expanded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaning() {
        assert_eq!(clean(""), ".");
        assert_eq!(clean("/"), "/");
        assert_eq!(clean("/a//b/./c/"), "/a/b/c");
        assert_eq!(clean("/a/../.."), "/");
        assert_eq!(clean("a/../../b"), "../b");
        assert_eq!(clean("./a"), "a");
        assert_eq!(clean("/var/lib/data/"), "/var/lib/data");
    }

    #[test]
    fn joining_and_parents() {
        assert_eq!(join("/proj", "./data"), "/proj/data");
        assert_eq!(join("/proj", "../shared"), "/shared");
        assert_eq!(join("/proj", "/etc/x"), "/etc/x");
        assert_eq!(join("/proj/sub", "."), "/proj/sub");
        assert_eq!(parent("/a/b.yaml"), "/a");
        assert_eq!(parent("/b.yaml"), "/");
        assert_eq!(parent("b.yaml"), ".");
        assert_eq!(parent("sub/b.yaml"), "sub");
        assert_eq!(base_name("/home/me/My App/"), "My App");
        assert_eq!(base_name("C:\\work\\shop"), "shop");
        assert_eq!(base_name("/"), "");
    }

    #[test]
    fn resolving() {
        assert_eq!(resolve_path("/proj", "./x", None), "/proj/x");
        assert_eq!(resolve_path("/proj", "x/y", None), "/proj/x/y");
        assert_eq!(resolve_path("/proj", "/abs//kept", None), "/abs//kept");
        assert_eq!(resolve_path("/proj", "~/x", Some("/home/me")), "/home/me/x");
        assert_eq!(resolve_path("/proj", "~", Some("/home/me/")), "/home/me/");
        assert_eq!(resolve_path("/proj", "~/x", None), "~/x");
        assert_eq!(resolve_path("/proj", "C:\\data", None), "C:\\data");
        assert_eq!(resolve_path("/proj", "", None), "");
        assert!(is_absolute("C:/x") && is_absolute(r"\\host\share") && !is_absolute("C:x"));
    }
}
