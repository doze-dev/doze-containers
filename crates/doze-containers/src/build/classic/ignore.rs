//! Patterns: Go's `filepath.Match` (COPY and ADD wildcards) and `.dockerignore` (Moby's `patternmatcher`, with
//! `**`, `!` exceptions and a pattern that names a directory excluding what is under it).

/// One piece of a compiled pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Char(char),
    /// `?`: one character but `/`.
    One,
    /// `*`: any run of characters but `/`.
    Star,
    /// `**/` or `**` in the middle: any run of whole directories, none included (`(.*/)?`).
    Dirs,
    /// `**` at the end: anything at all (`.*`).
    Rest,
    /// `[...]`: the ranges, and whether they are negated.
    Class(Vec<(char, char)>, bool),
}

fn class(chars: &[char], mut i: usize) -> Option<(Token, usize)> {
    let mut negated = false;
    if matches!(chars.get(i), Some('^' | '!')) {
        negated = true;
        i += 1;
    }
    let mut ranges = Vec::new();
    let mut first = true;
    loop {
        let c = *chars.get(i)?;
        if c == ']' && !first {
            return Some((Token::Class(ranges, negated), i + 1));
        }
        first = false;
        let (lo, next) = if c == '\\' {
            (*chars.get(i + 1)?, i + 2)
        } else {
            (c, i + 1)
        };
        i = next;
        if chars.get(i) == Some(&'-') && chars.get(i + 1).is_some_and(|c| *c != ']') {
            let (hi, next) = if chars.get(i + 1) == Some(&'\\') {
                (*chars.get(i + 2)?, i + 3)
            } else {
                (*chars.get(i + 1)?, i + 2)
            };
            ranges.push((lo, hi));
            i = next;
        } else {
            ranges.push((lo, lo));
        }
    }
}

/// Compiles a pattern; `double_star` gives `**` its `.dockerignore` meaning (in `filepath.Match` it is two `*`).
fn compile(pattern: &str, double_star: bool) -> Option<Vec<Token>> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        i += 1;
        match c {
            '*' if double_star && chars.get(i) == Some(&'*') => {
                i += 1;
                if chars.get(i) == Some(&'/') {
                    i += 1;
                }
                tokens.push(if i >= chars.len() {
                    Token::Rest
                } else {
                    Token::Dirs
                });
            }
            '*' => tokens.push(Token::Star),
            '?' => tokens.push(Token::One),
            '[' => {
                let (token, next) = class(&chars, i)?;
                tokens.push(token);
                i = next;
            }
            '\\' => {
                tokens.push(Token::Char(*chars.get(i)?));
                i += 1;
            }
            c => tokens.push(Token::Char(c)),
        }
    }
    Some(tokens)
}

fn matches(tokens: &[Token], name: &[char]) -> bool {
    let Some((first, rest)) = tokens.split_first() else {
        return name.is_empty();
    };
    match first {
        Token::Char(c) => {
            name.first() == Some(c) && matches(rest, name.get(1..).unwrap_or_default())
        }
        Token::One => {
            name.first().is_some_and(|c| *c != '/')
                && matches(rest, name.get(1..).unwrap_or_default())
        }
        Token::Class(ranges, negated) => {
            name.first().is_some_and(|c| {
                *c != '/' && ranges.iter().any(|(lo, hi)| lo <= c && c <= hi) != *negated
            }) && matches(rest, name.get(1..).unwrap_or_default())
        }
        Token::Star => {
            let run = name.iter().take_while(|c| **c != '/').count();
            (0..=run).any(|n| matches(rest, name.get(n..).unwrap_or_default()))
        }
        Token::Dirs => {
            matches(rest, name)
                || (0..name.len()).any(|n| {
                    name.get(n) == Some(&'/')
                        && matches(rest, name.get(n + 1..).unwrap_or_default())
                })
        }
        // `**` at the end: anything (`.*`).
        Token::Rest => rest.is_empty(),
    }
}

/// Go's `filepath.Match` on slash paths. A malformed pattern matches nothing.
pub(crate) fn path_match(pattern: &str, name: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    compile(pattern, false).is_some_and(|t| matches(&t, &name))
}

/// Whether a pattern has a wildcard in it.
pub(crate) fn has_wildcard(pattern: &str) -> bool {
    pattern.contains(['*', '?', '['])
}

/// Go's `path.Clean` without the leading slash rules: `.` for nothing.
pub(crate) fn clean(path: &str) -> String {
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            p => parts.push(p),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_owned(),
        (false, false) => joined,
    }
}

#[derive(Debug, Clone)]
struct Rule {
    tokens: Vec<Token>,
    exclusion: bool,
}

/// A `.dockerignore`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Ignore {
    rules: Vec<Rule>,
}

impl Ignore {
    /// Reads a `.dockerignore` as Moby's `ignorefile.ReadAll` does.
    pub(crate) fn parse(text: &str) -> Self {
        let mut rules = Vec::new();
        for line in text.lines() {
            if line.starts_with('#') {
                continue;
            }
            let mut pattern = line.trim();
            if pattern.is_empty() {
                continue;
            }
            let exclusion = pattern.starts_with('!');
            if exclusion {
                pattern = pattern.get(1..).unwrap_or_default().trim();
            }
            if pattern.is_empty() {
                continue;
            }
            let mut cleaned = clean(pattern);
            if cleaned.len() > 1 && cleaned.starts_with('/') {
                cleaned.remove(0);
            }
            if let Some(tokens) = compile(&cleaned, true) {
                rules.push(Rule { tokens, exclusion });
            }
        }
        Self { rules }
    }

    /// Whether there is no rule at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Whether a path of the context (slashes, no leading slash) is left out: Moby's `MatchesOrParentMatches`.
    pub(crate) fn excludes(&self, path: &str) -> bool {
        let name: Vec<char> = path.chars().collect();
        let parents: Vec<&str> = path.split('/').collect();
        let mut matched = false;
        for rule in &self.rules {
            if rule.exclusion != matched {
                continue;
            }
            let mut hit = matches(&rule.tokens, &name);
            if !hit && parents.len() > 1 {
                hit = (1..parents.len()).any(|n| {
                    let parent: Vec<char> = parents
                        .get(..n)
                        .unwrap_or_default()
                        .join("/")
                        .chars()
                        .collect();
                    matches(&rule.tokens, &parent)
                });
            }
            if hit {
                matched = !rule.exclusion;
            }
        }
        matched
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filepath_match_is_gos() {
        assert!(path_match("*.txt", "a.txt"));
        assert!(!path_match("*.txt", "dir/a.txt"));
        assert!(path_match("dir/*.txt", "dir/a.txt"));
        assert!(path_match("a?c", "abc"));
        assert!(!path_match("a?c", "a/c"));
        assert!(path_match("[a-c]x", "bx"));
        assert!(!path_match("[^a-c]x", "bx"));
        assert!(path_match("\\*", "*"));
        assert!(!path_match("[", "["));
    }

    #[test]
    fn dockerignore_is_mobys() {
        let ignore = Ignore::parse(
            "# comment\n*.log\n!keep.log\nnode_modules\n**/*.tmp\n/build/\nsecret*\n",
        );
        assert!(ignore.excludes("x.log"));
        assert!(!ignore.excludes("keep.log"));
        assert!(!ignore.excludes("dir/x.log"), "*.log is only the top level");
        assert!(ignore.excludes("node_modules"));
        assert!(
            ignore.excludes("node_modules/a/b.js"),
            "a parent that matches"
        );
        assert!(ignore.excludes("a/b/c.tmp"));
        assert!(ignore.excludes("c.tmp"));
        assert!(ignore.excludes("build/out"));
        assert!(ignore.excludes("secret.key"));
        assert!(!ignore.excludes("src/main.rs"));
    }

    #[test]
    fn double_star_alone_and_at_the_end() {
        let all = Ignore::parse("**\n!src\n");
        assert!(all.excludes("anything/deep"));
        assert!(!all.excludes("src"));
        let tail = Ignore::parse("docs/**\n");
        assert!(tail.excludes("docs/a/b"));
        assert!(!tail.excludes("docsx"));
    }

    #[test]
    fn exceptions_apply_in_order() {
        let ignore = Ignore::parse("*\n!README.md\nREADME.md\n");
        assert!(ignore.excludes("README.md"));
        let ignore = Ignore::parse("*.md\n!README*.md\nREADME-secret.md\n");
        assert!(!ignore.excludes("README.md"));
        assert!(ignore.excludes("README-secret.md"));
        assert!(ignore.excludes("other.md"));
    }

    #[test]
    fn paths_clean_as_go_cleans_them() {
        assert_eq!(clean("a//b/./c/.."), "a/b");
        assert_eq!(clean("/../a"), "/a");
        assert_eq!(clean("../a"), "../a");
        assert_eq!(clean(""), ".");
        assert_eq!(clean("./"), ".");
        assert_eq!(clean("/"), "/");
    }
}
