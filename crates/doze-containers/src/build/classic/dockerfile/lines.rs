//! The Dockerfile's text before its instructions: the parser directives, comments, line continuations, the
//! leading flags of an instruction and its JSON form.

use super::{ParseError, error};

/// The parser directives at the top: the escape character.
pub(super) fn directives(lines: &[&str]) -> Result<char, ParseError> {
    let mut escape = None;
    for (n, line) in lines.iter().enumerate() {
        let Some(body) = line.trim().strip_prefix('#') else {
            break;
        };
        let Some((key, value)) = body.split_once('=') else {
            break;
        };
        let key = key.trim();
        if key.is_empty()
            || !key.starts_with(|c: char| c.is_ascii_alphabetic())
            || !key.chars().all(|c| c.is_ascii_alphanumeric())
        {
            break;
        }
        match key.to_ascii_lowercase().as_str() {
            "escape" => {
                if escape.is_some() {
                    return Err(error(n + 1, "only one escape parser directive can be used"));
                }
                escape = Some(match value.trim() {
                    "\\" => '\\',
                    "`" => '`',
                    other => {
                        return Err(error(
                            n + 1,
                            format!("invalid escape token '{other}' does not match ` or \\"),
                        ));
                    }
                });
            }
            "syntax" | "check" => {}
            _ => break,
        }
    }
    Ok(escape.unwrap_or('\\'))
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

/// A line without its continuation character: the text and whether the instruction ends here.
pub(super) fn continuation(line: &str, escape: char) -> (String, bool) {
    let trimmed = line.trim_end_matches([' ', '\t']);
    match trimmed.strip_suffix(escape) {
        Some(head) => (head.to_owned(), false),
        None => (line.to_owned(), true),
    }
}

/// The logical lines of a Dockerfile: (first line number, joined text, had an empty continuation line).
pub(super) fn logical_lines(lines: &[&str], escape: char) -> Vec<(usize, String, bool)> {
    let mut out = Vec::new();
    let mut n = 0;
    while let Some(raw) = lines.get(n) {
        n += 1;
        let start = n;
        let first = raw.trim_start();
        if first.starts_with('#') {
            continue;
        }
        let (mut line, mut ended) = continuation(first, escape);
        if ended && line.trim().is_empty() {
            continue;
        }
        let mut empty_seen = false;
        while !ended {
            let Some(next) = lines.get(n) else {
                break;
            };
            n += 1;
            if is_comment(next) {
                continue;
            }
            if next.trim_start().is_empty() {
                empty_seen = true;
                continue;
            }
            let (more, end) = continuation(next, escape);
            line.push_str(&more);
            ended = end;
        }
        out.push((start, line, empty_seen));
    }
    out
}

/// BuildKit's `extractBuilderFlags`: the `--name=value` words at the start, unquoted, and the rest.
pub(super) fn split_flags(text: &str) -> (Vec<String>, String) {
    let mut flags = Vec::new();
    let mut rest = text.trim_start();
    loop {
        if !rest.starts_with("--") {
            return (flags, rest.to_owned());
        }
        let mut word = String::new();
        let mut quote: Option<char> = None;
        let mut end = rest.len();
        let mut chars = rest.char_indices();
        while let Some((i, c)) = chars.next() {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) if c == '\\' => {
                    if let Some((_, next)) = chars.next() {
                        word.push(next);
                    }
                }
                Some(_) => word.push(c),
                None if c.is_whitespace() => {
                    end = i;
                    break;
                }
                None if c == '"' || c == '\'' => quote = Some(c),
                None if c == '\\' => {
                    if let Some((_, next)) = chars.next() {
                        word.push(next);
                    }
                }
                None => word.push(c),
            }
        }
        rest = rest.get(end..).unwrap_or_default().trim_start();
        if word == "--" {
            return (flags, rest.to_owned());
        }
        flags.push(word);
    }
}

/// A JSON array of strings; `Err` with Moby's words for an array of something else; `Ok(None)` for not JSON.
pub(super) fn json_form(rest: &str) -> Result<Option<Vec<String>>, String> {
    let text = rest.trim_start();
    if !text.starts_with('[') {
        return Ok(None);
    }
    match serde_json::from_str::<Vec<serde_json::Value>>(text) {
        Err(_) => Ok(None),
        Ok(items) => items
            .into_iter()
            .map(|v| match v {
                serde_json::Value::String(s) => Ok(s),
                _ => Err(
                    "when using JSON array syntax, arrays must be comprised of strings only"
                        .to_owned(),
                ),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
    }
}
