//! The `.env` format, as Compose reads it for the project environment and for `env_file`.

/// A line of an environment file that could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("line {line}: {message}")]
pub struct DotenvError {
    /// The line the problem is on, from 1.
    pub line: usize,
    /// What is wrong with it.
    pub message: String,
}

/// Reads an environment file into its variables, in file order (a later line for the same name comes later).
///
/// The rules are Compose's: blank lines and lines starting with `#` are skipped; a leading `export ` is
/// dropped; `NAME=value` or `NAME: value`; an unquoted value ends at the end of the line or at ` #` (a space
/// then a hash) and loses trailing spaces; a single-quoted value is taken literally and may span lines; a
/// double-quoted value may span lines and understands `\n`, `\t`, `\"`, `\\`, `\$` and `\0NNN` (octal). Unquoted and
/// double-quoted values are interpolated, first from `lookup` and then from the variables earlier in the file.
/// A name with no `=` takes its value from `lookup`, and is left out when `lookup` does not have it.
///
/// # Errors
/// [`DotenvError`] for a bad character in a name, an unterminated quote, or a failed interpolation.
pub fn parse_dotenv(
    text: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<(String, String)>, DotenvError> {
    parse_dotenv_reporting(text, lookup, &mut Vec::new())
}

/// [`parse_dotenv`], also giving the names of the variables that values referred to and that were not set
/// (they read as empty), so the caller can warn about them.
///
/// # Errors
/// As [`parse_dotenv`].
pub fn parse_dotenv_reporting(
    text: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
    unset: &mut Vec<String>,
) -> Result<Vec<(String, String)>, DotenvError> {
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut line = 1usize;
    let mut out: Vec<(String, String)> = Vec::new();
    loop {
        rest = statement_start(rest, &mut line);
        if rest.is_empty() {
            return Ok(out);
        }
        let key = key_name(rest, line)?;
        if key.inherited {
            line += 1;
            if let Some(value) = lookup(key.name) {
                out.push((key.name.to_owned(), value));
            }
            rest = key.rest;
            continue;
        }
        let (value, after) = value(key.rest, &mut line, &out, lookup, unset)?;
        out.push((key.name.to_owned(), value));
        rest = after;
    }
}

/// The blanks Compose skips inside a line. A newline is not one of them.
fn is_blank(c: char) -> bool {
    matches!(
        c,
        '\t' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{85}' | '\u{a0}'
    )
}

/// Skips blank lines and comment lines.
fn statement_start<'a>(mut src: &'a str, line: &mut usize) -> &'a str {
    loop {
        let trimmed = src.trim_start();
        let skipped = src.len() - trimmed.len();
        *line += src.get(..skipped).unwrap_or("").matches('\n').count();
        if !trimmed.starts_with('#') {
            return trimmed;
        }
        match trimmed.find('\n') {
            Some(at) => src = trimmed.get(at..).unwrap_or(""),
            None => return "",
        }
    }
}

struct Key<'a> {
    name: &'a str,
    rest: &'a str,
    /// No `=` on the line: the value comes from the environment.
    inherited: bool,
}

fn key_name(src: &str, line: usize) -> Result<Key<'_>, DotenvError> {
    let src = match src.strip_prefix("export") {
        Some(after) if after.starts_with(char::is_whitespace) => after.trim_start_matches(is_blank),
        _ => src,
    };
    let mut end = None;
    for (i, c) in src.char_indices() {
        match c {
            '=' | ':' | '\n' => {
                end = Some((i, c == '\n'));
                break;
            }
            '_' | '.' | '-' | '[' | ']' => {}
            c if is_blank(c) || c.is_alphanumeric() => {}
            c => {
                let shown: String = src.lines().next().unwrap_or("").chars().take(60).collect();
                let message = format!("unexpected character {c:?} in variable name {shown:?}");
                return Err(DotenvError { line, message });
            }
        }
    }
    let (name, rest, inherited) = match end {
        Some((i, newline)) => (src.get(..i), src.get(i + 1..), newline),
        None => (Some(src), Some(""), true),
    };
    let name = name.unwrap_or("").trim_end();
    let rest = rest.unwrap_or("").trim_start_matches(is_blank);
    if name.is_empty() {
        return Err(DotenvError {
            line,
            message: "a variable name cannot be empty".to_owned(),
        });
    }
    if name.contains(' ') {
        let message = format!("the variable name {name:?} cannot contain a space");
        return Err(DotenvError { line, message });
    }
    Ok(Key {
        name,
        rest,
        inherited,
    })
}

fn value<'a>(
    src: &'a str,
    line: &mut usize,
    earlier: &[(String, String)],
    lookup: &dyn Fn(&str) -> Option<String>,
    unset: &mut Vec<String>,
) -> Result<(String, &'a str), DotenvError> {
    let start_line = *line;
    let mut expand = |text: &str| {
        let both = |name: &str| {
            lookup(name).or_else(|| {
                earlier
                    .iter()
                    .rev()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.clone())
            })
        };
        let mut missing = Vec::new();
        let expanded =
            crate::interp::interpolate(text, &both, &mut missing).map_err(|e| DotenvError {
                line: start_line,
                message: e.to_string(),
            });
        for name in missing {
            if !unset.contains(&name) {
                unset.push(name);
            }
        }
        expanded
    };
    let quote = match src.chars().next() {
        Some(q @ ('"' | '\'')) => q,
        _ => {
            let (raw, rest) = src.split_once('\n').unwrap_or((src, ""));
            *line += 1;
            let raw = raw.split_once(" #").map_or(raw, |(before, _)| before);
            return Ok((expand(raw.trim_end())?, rest));
        }
    };
    let mut text = String::new();
    let mut escape = false;
    for (i, c) in src.char_indices().skip(1) {
        if c == '\n' {
            *line += 1;
        }
        if c == quote && !escape {
            let rest = src.get(i + 1..).unwrap_or("");
            let value = if quote == '"' {
                expand(&expand_escapes(&text))?
            } else {
                text
            };
            return Ok((value, rest));
        }
        if c == '\\' && !escape {
            escape = true;
            continue;
        }
        if escape && c != quote {
            text.push('\\');
        }
        escape = false;
        text.push(c);
    }
    let shown: String = src.lines().next().unwrap_or("").chars().take(60).collect();
    Err(DotenvError {
        line: start_line,
        message: format!("unterminated quoted value {shown}"),
    })
}

/// The escapes of a double-quoted value. `\$` becomes `$$`, which interpolation then reads as a literal `$`.
fn expand_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let replacement = match chars.peek() {
            Some('a') => "\u{7}",
            Some('b') => "\u{8}",
            Some('c') => "\\c",
            Some('f') => "\u{c}",
            Some('n') => "\n",
            Some('r') => "\r",
            Some('t') => "\t",
            Some('v') => "\u{b}",
            Some('$') => "$$",
            Some('"') => "\"",
            Some('\\') => "\\",
            Some('0') => {
                // `\0` and exactly three octal digits is that byte; anything else is left as written.
                let digits: String = chars.clone().skip(1).take(3).collect();
                match u8::from_str_radix(&digits, 8) {
                    Ok(byte) if digits.len() == 3 && digits.bytes().all(|b| b.is_ascii_digit()) => {
                        chars.nth(3);
                        out.push(char::from(byte));
                    }
                    _ => out.push('\\'),
                }
                continue;
            }
            _ => {
                out.push('\\');
                continue;
            }
        };
        chars.next();
        out.push_str(replacement);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<(String, String)> {
        let lookup = |name: &str| (name == "HOST_VAR").then(|| "from-host".to_owned());
        parse_dotenv(text, &lookup).unwrap()
    }

    fn one(text: &str) -> String {
        let all = parse(text);
        assert_eq!(all.len(), 1, "{all:?}");
        all.into_iter().next().unwrap().1
    }

    #[test]
    fn plain_lines_comments_and_export() {
        let got = parse("# a comment\n\nA=1\n  B = two words  \nexport C=3\nD: 4\nE=\n");
        let want = [
            ("A", "1"),
            ("B", "two words"),
            ("C", "3"),
            ("D", "4"),
            ("E", ""),
        ];
        let want: Vec<_> = want
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn inline_comments_need_a_space_before_the_hash() {
        assert_eq!(one("A=value # comment"), "value");
        assert_eq!(one("A=value#not-a-comment"), "value#not-a-comment");
        assert_eq!(one("A=\"quoted # kept\" # dropped"), "quoted # kept");
        assert_eq!(one("A='single # kept'"), "single # kept");
    }

    #[test]
    fn quotes() {
        assert_eq!(one("A='lit $HOST_VAR \\n'"), "lit $HOST_VAR \\n");
        assert_eq!(one("A=\"tab\\there\\nnext\""), "tab\there\nnext");
        assert_eq!(one("A=\"say \\\"hi\\\"\""), "say \"hi\"");
        assert_eq!(one("A=\"price \\$5\""), "price $5");
        assert_eq!(one("A=\"line one\nline two\""), "line one\nline two");
        assert_eq!(one("A='it\\'s'"), "it's");
        assert_eq!(one("A=\"\""), "");
        assert_eq!(one("A=\"a\\0101b\\01c\""), "aAb\\01c");
    }

    #[test]
    fn interpolation_uses_the_lookup_then_earlier_lines() {
        let got = parse(
            "BASE=/srv\nDATA=${BASE}/data\nH=$HOST_VAR\nD=${NOPE:-dflt}\nHOST_VAR=x\nZ=$HOST_VAR",
        );
        assert_eq!(got[1].1, "/srv/data");
        assert_eq!(got[2].1, "from-host");
        assert_eq!(got[3].1, "dflt");
        assert_eq!(got[5].1, "from-host");
    }

    #[test]
    fn a_bare_name_is_inherited_or_left_out() {
        let got = parse("HOST_VAR\nMISSING\nA=1");
        assert_eq!(
            got,
            [
                ("HOST_VAR".to_owned(), "from-host".to_owned()),
                ("A".to_owned(), "1".to_owned())
            ]
        );
    }

    #[test]
    fn windows_line_endings_and_a_byte_order_mark() {
        let got = parse("\u{feff}A=1\r\nB=2\r\n");
        assert_eq!(
            got,
            [
                ("A".to_owned(), "1".to_owned()),
                ("B".to_owned(), "2".to_owned())
            ]
        );
    }

    #[test]
    fn errors_name_the_line() {
        let none = |_: &str| None;
        let e = parse_dotenv("A=1\nB=\"open\n", &none).unwrap_err();
        assert_eq!(e.line, 2);
        assert!(e.message.contains("unterminated"));
        let e = parse_dotenv("A=1\n\nB%D=2\n", &none).unwrap_err();
        assert_eq!(e.line, 3);
        assert!(parse_dotenv("=x\n", &none).is_err());
        assert!(
            parse_dotenv("A=${B:?needed}\n", &none)
                .unwrap_err()
                .message
                .contains("needed")
        );
    }
}
