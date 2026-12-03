//! Words of a Dockerfile: BuildKit's `parseWords` (split, quotes kept) and Moby's shell lexer (`ProcessWord`,
//! `ProcessWords`: variables expanded, quotes and escapes removed).

use super::ignore::path_match;

/// Splits `text` into words at blanks outside quotes, keeping quotes and escapes (BuildKit's `parseWords`).
pub(crate) fn split_words(text: &str, escape: char) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut blank_ok = false;
    let mut in_word = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !in_word {
            if c.is_whitespace() {
                continue;
            }
            in_word = true;
        }
        if c.is_whitespace() && quote.is_none() {
            if !word.is_empty() || blank_ok {
                words.push(std::mem::take(&mut word));
            }
            blank_ok = false;
            in_word = false;
            continue;
        }
        if c == '"' || c == '\'' {
            match quote {
                None => {
                    quote = Some(c);
                    blank_ok = true;
                }
                Some(q) if q == c => quote = None,
                Some(_) => {}
            }
        }
        if c == escape {
            if let Some(next) = chars.next() {
                word.push(c);
                word.push(next);
            }
            continue;
        }
        word.push(c);
    }
    if !word.is_empty() || blank_ok {
        words.push(word);
    }
    words
}

/// What a variable is: set to a value, or not set.
pub(crate) type Lookup<'a> = &'a dyn Fn(&str) -> Option<String>;

struct Lexer<'a> {
    chars: Vec<char>,
    at: usize,
    escape: char,
    lookup: Lookup<'a>,
    /// Words so far, for `ProcessWords`; `None` when the result is one word.
    words: Option<Vec<String>>,
    word: String,
    in_word: bool,
}

impl Lexer<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }

    /// Adds text that word splitting may split (an unquoted expansion).
    fn add_split(&mut self, text: &str) {
        if self.words.is_none() {
            self.word.push_str(text);
            return;
        }
        for c in text.chars() {
            if c.is_whitespace() {
                self.end_word();
            } else {
                self.word.push(c);
                self.in_word = true;
            }
        }
    }

    fn add_raw(&mut self, text: &str) {
        self.word.push_str(text);
        self.in_word = true;
    }

    fn end_word(&mut self) {
        if let Some(words) = self.words.as_mut()
            && self.in_word
        {
            words.push(std::mem::take(&mut self.word));
        }
        self.in_word = false;
    }

    fn run(&mut self) -> Result<(), String> {
        while let Some(c) = self.next() {
            match c {
                '\'' => {
                    let text = self.single_quoted()?;
                    self.add_raw(&text);
                }
                '"' => {
                    let text = self.double_quoted()?;
                    self.add_raw(&text);
                }
                '$' => {
                    let value = self.dollar()?;
                    self.add_split(&value);
                }
                c if c == self.escape => match self.next() {
                    Some(next) => self.add_raw(&next.to_string()),
                    None => self.add_raw(&c.to_string()),
                },
                c if c.is_whitespace() && self.words.is_some() => self.end_word(),
                c => self.add_raw(&c.to_string()),
            }
        }
        self.end_word();
        Ok(())
    }

    fn single_quoted(&mut self) -> Result<String, String> {
        let mut out = String::new();
        loop {
            match self.next() {
                None => {
                    return Err(
                        "unexpected end of statement while looking for matching single-quote"
                            .into(),
                    );
                }
                Some('\'') => return Ok(out),
                Some(c) => out.push(c),
            }
        }
    }

    fn double_quoted(&mut self) -> Result<String, String> {
        let mut out = String::new();
        loop {
            match self.next() {
                None => {
                    return Err(
                        "unexpected end of statement while looking for matching double-quote"
                            .into(),
                    );
                }
                Some('"') => return Ok(out),
                Some('$') => out.push_str(&self.dollar()?),
                Some(c) if c == self.escape => match self.next() {
                    Some(next) if next == '"' || next == '$' || next == self.escape => {
                        out.push(next)
                    }
                    Some(next) => {
                        out.push(c);
                        out.push(next);
                    }
                    None => out.push(c),
                },
                Some(c) => out.push(c),
            }
        }
    }

    fn name(&mut self) -> String {
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == '_' {
                name.push(c);
                self.at += 1;
            } else {
                break;
            }
        }
        name
    }

    /// The word inside `${name<op>word}` up to its closing brace, expanded and unquoted.
    fn brace_word(&mut self) -> Result<String, String> {
        let mut depth = 0usize;
        let mut raw = String::new();
        loop {
            let c = self.next().ok_or("syntax error: missing '}'")?;
            match c {
                '}' if depth == 0 => break,
                '}' => depth -= 1,
                '{' if raw.ends_with('$') => depth += 1,
                c if c == self.escape => {
                    raw.push(c);
                    if let Some(next) = self.next() {
                        raw.push(next);
                    }
                    continue;
                }
                _ => {}
            }
            raw.push(c);
        }
        process_word(&raw, self.lookup, self.escape)
    }

    fn dollar(&mut self) -> Result<String, String> {
        if self.peek() != Some('{') {
            let name = self.name();
            if name.is_empty() {
                return Ok("$".to_owned());
            }
            return Ok((self.lookup)(&name).unwrap_or_default());
        }
        self.at += 1;
        let name = self.name();
        if name.is_empty() {
            return Err("bad substitution".into());
        }
        let value = (self.lookup)(&name);
        let op = self.next().ok_or("syntax error: missing '}'")?;
        if op == '}' {
            return Ok(value.unwrap_or_default());
        }
        self.modifier(&name, value, op)
    }

    fn modifier(&mut self, name: &str, value: Option<String>, op: char) -> Result<String, String> {
        let colon = op == ':';
        let op = if colon {
            self.next().ok_or("syntax error: missing '}'")?
        } else {
            op
        };
        let set = if colon {
            value.as_ref().is_some_and(|v| !v.is_empty())
        } else {
            value.is_some()
        };
        match op {
            '-' => {
                let word = self.brace_word()?;
                Ok(if set { value.unwrap_or_default() } else { word })
            }
            '+' => {
                let word = self.brace_word()?;
                Ok(if set { word } else { String::new() })
            }
            '?' => {
                let word = self.brace_word()?;
                if set {
                    Ok(value.unwrap_or_default())
                } else if word.is_empty() {
                    Err(format!("{name}: is not allowed to be unset"))
                } else {
                    Err(format!("{name}: {word}"))
                }
            }
            '#' | '%' if !colon => self.trim(value.unwrap_or_default(), op),
            _ => Err(format!("unsupported modifier ({op}) in substitution")),
        }
    }

    /// `${name#pattern}`, `${name##pattern}`, `${name%pattern}`, `${name%%pattern}`.
    fn trim(&mut self, value: String, op: char) -> Result<String, String> {
        let longest = self.peek() == Some(op);
        if longest {
            self.at += 1;
        }
        let pattern = self.brace_word()?;
        let cuts: Vec<usize> = value
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(value.len()))
            .collect();
        let prefix = op == '#';
        let mut order: Vec<usize> = cuts.clone();
        if prefix == longest {
            order.reverse();
        }
        for cut in order {
            let (head, tail) = value.split_at(cut);
            let (part, kept) = if prefix { (head, tail) } else { (tail, head) };
            if path_match(&pattern, part) || (pattern.is_empty() && part.is_empty()) {
                return Ok(kept.to_owned());
            }
        }
        Ok(value)
    }
}

/// Moby's `ProcessWord`: one word, variables expanded, quotes and escapes taken away.
///
/// # Errors
/// An unmatched quote or brace, a bad substitution, or a `${name:?}` that is not set.
pub(crate) fn process_word(text: &str, lookup: Lookup<'_>, escape: char) -> Result<String, String> {
    let mut lexer = Lexer {
        chars: text.chars().collect(),
        at: 0,
        escape,
        lookup,
        words: None,
        word: String::new(),
        in_word: false,
    };
    lexer.run()?;
    Ok(lexer.word)
}

/// Moby's `ProcessWords`: the same, then split into words at blanks that are not quoted.
///
/// # Errors
/// As [`process_word`].
pub(crate) fn process_words(
    text: &str,
    lookup: Lookup<'_>,
    escape: char,
) -> Result<Vec<String>, String> {
    let mut lexer = Lexer {
        chars: text.chars().collect(),
        at: 0,
        escape,
        lookup,
        words: Some(Vec::new()),
        word: String::new(),
        in_word: false,
    };
    lexer.run()?;
    Ok(lexer.words.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str) -> Option<String> {
        match name {
            "A" => Some("one".into()),
            "SPACE" => Some("a b".into()),
            "EMPTY" => Some(String::new()),
            "FILE" => Some("dir/name.tar.gz".into()),
            _ => None,
        }
    }

    fn word(text: &str) -> String {
        process_word(text, &env, '\\').unwrap()
    }

    #[test]
    fn variables_expand_as_the_shell_lexer_does() {
        assert_eq!(word("$A"), "one");
        assert_eq!(word("${A}x"), "onex");
        assert_eq!(word("$Ax"), "");
        assert_eq!(word("${NOPE:-def}"), "def");
        assert_eq!(word("${EMPTY:-def}"), "def");
        assert_eq!(word("${EMPTY-def}"), "");
        assert_eq!(word("${A:+alt}"), "alt");
        assert_eq!(word("${NOPE:+alt}"), "");
        assert_eq!(word("${NOPE:-$A}"), "one");
        assert_eq!(word("${FILE#*/}"), "name.tar.gz");
        assert_eq!(word("${FILE%.*}"), "dir/name.tar");
        assert_eq!(word("${FILE%%.*}"), "dir/name");
        assert_eq!(word("cost$"), "cost$");
        assert!(process_word("${NOPE:?must be set}", &env, '\\').is_err());
    }

    #[test]
    fn quotes_and_escapes_are_taken_away() {
        assert_eq!(word("\"hello world\""), "hello world");
        assert_eq!(word("'$A'"), "$A");
        assert_eq!(word("\"$A\""), "one");
        assert_eq!(word("\\$A"), "$A");
        assert_eq!(word("\"a\\\"b\""), "a\"b");
        assert_eq!(word("\"a\\nb\""), "a\\nb");
        assert_eq!(word("me\\ you"), "me you");
        assert_eq!(process_word("`$A", &env, '`').unwrap(), "$A");
        assert!(process_word("'open", &env, '\\').is_err());
    }

    #[test]
    fn words_split_after_expansion_but_not_in_quotes() {
        let words = process_words("x $SPACE \"$SPACE\" ''", &env, '\\').unwrap();
        assert_eq!(words, vec!["x", "a", "b", "a b", ""]);
    }

    #[test]
    fn split_words_keeps_quotes_for_later() {
        assert_eq!(
            split_words(r#"A=1 B="two words" C='x y' D=a\ b"#, '\\'),
            vec!["A=1", "B=\"two words\"", "C='x y'", "D=a\\ b"]
        );
        assert_eq!(split_words("  a   b  ", '\\'), vec!["a", "b"]);
        assert_eq!(split_words("a \"\"", '\\'), vec!["a", "\"\""]);
    }
}
