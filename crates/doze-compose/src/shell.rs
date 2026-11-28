//! Splitting a command string into words, the way Compose does for `command`, `entrypoint` and string
//! health checks. Compose uses the Go library `go-shellwords`; this follows its rules, which are not a shell's.

/// A command string that cannot be split.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{0:?} is not a valid command line: a quote, a backslash or a $( is left open, or a parenthesis stands alone"
)]
pub struct ShellSplitError(pub String);

/// Whether a word is in progress.
#[derive(Clone, Copy, PartialEq)]
enum Got {
    Nothing,
    /// Some characters.
    Word,
    /// A quoted part was closed, so the word counts even when it is empty (`""`).
    Quoted,
}

struct State {
    args: Vec<String>,
    buf: String,
    got: Got,
    escaped: bool,
    single: bool,
    double: bool,
    backtick: bool,
    dollar_paren: bool,
    /// Whether the previous character was an unquoted `$`.
    after_dollar: bool,
}

impl State {
    fn quoted(&self) -> bool {
        self.single || self.double || self.backtick || self.dollar_paren
    }

    fn flush(&mut self) {
        if self.got == Got::Quoted || (self.got == Got::Word && !self.buf.is_empty()) {
            self.args.push(std::mem::take(&mut self.buf));
        }
        self.buf.clear();
        self.got = Got::Nothing;
    }

    fn keep(&mut self, c: char) {
        self.buf.push(c);
        if self.got == Got::Nothing {
            self.got = Got::Word;
        }
    }
}

/// What to do with one character once escapes and spaces are dealt with.
enum Step {
    /// Add it to the word.
    Keep,
    /// It changed the quoting state and is not part of the word.
    Skip,
    /// An unquoted `;`, `&`, `|`, `<` or `>`: the command ends here.
    Stop,
    /// The line is invalid.
    Fail,
}

/// Splits `line` into words.
///
/// Single quotes keep everything; double quotes keep spaces; a backslash outside single quotes takes the next
/// character literally, except that `\n` and `\t` become a newline and a tab. Backticks and `$( )` keep their
/// spaces and are not run. As in `go-shellwords`, the line ends at the first unquoted `;`, `&`, `|`, `<` or
/// `>`: what follows is dropped, not passed on (and so is a file descriptor number just before `>`).
///
/// # Errors
/// [`ShellSplitError`] when a quote, an escape or a `$(` is left open, or a parenthesis appears outside `$( )`.
pub fn shell_split(line: &str) -> Result<Vec<String>, ShellSplitError> {
    let bad = || ShellSplitError(crate::node::clip(line));
    let mut st = State {
        args: Vec::new(),
        buf: String::new(),
        got: Got::Nothing,
        escaped: false,
        single: false,
        double: false,
        backtick: false,
        dollar_paren: false,
        after_dollar: false,
    };
    for c in line.chars() {
        let previous_dollar = std::mem::take(&mut st.after_dollar);
        if st.escaped {
            st.escaped = false;
            escaped_char(&mut st, c);
            continue;
        }
        if c == '\\' {
            if st.single {
                st.buf.push(c);
            } else {
                st.escaped = true;
            }
            continue;
        }
        if matches!(c, ' ' | '\t' | '\r' | '\n') {
            if st.quoted() {
                st.buf.push(c);
            } else {
                st.flush();
            }
            continue;
        }
        match special(&mut st, c, previous_dollar) {
            Step::Keep => st.keep(c),
            Step::Skip => {}
            Step::Stop => break,
            Step::Fail => return Err(bad()),
        }
        st.after_dollar = c == '$' && !st.single;
    }
    st.flush();
    if st.escaped || st.quoted() {
        return Err(bad());
    }
    Ok(st.args)
}

fn escaped_char(st: &mut State, c: char) {
    if st.backtick || st.dollar_paren {
        st.buf.push('\\');
        st.keep(c);
        return;
    }
    st.keep(match c {
        't' => '\t',
        'n' => '\n',
        other => other,
    });
}

fn special(st: &mut State, c: char, previous_dollar: bool) -> Step {
    match c {
        '`' if !st.single && !st.double && !st.dollar_paren => st.backtick = !st.backtick,
        ')' if !st.single && !st.double && !st.backtick => {
            if !st.dollar_paren {
                return Step::Fail;
            }
            st.dollar_paren = false;
        }
        '(' if !st.single && !st.double && !st.backtick => {
            if st.dollar_paren || !previous_dollar {
                return Step::Fail;
            }
            st.dollar_paren = true;
        }
        '"' if !st.single && !st.dollar_paren && !st.backtick => {
            if st.double {
                st.got = Got::Quoted;
            }
            st.double = !st.double;
            return Step::Skip;
        }
        '\'' if !st.double && !st.dollar_paren && !st.backtick => {
            if st.single {
                st.got = Got::Quoted;
            }
            st.single = !st.single;
            return Step::Skip;
        }
        ';' | '&' | '|' | '<' | '>' if !st.quoted() => {
            // A file descriptor number just before `>` goes with the redirection: `2>` drops the `2`.
            let descriptor = !st.buf.is_empty() && st.buf.bytes().all(|b| b.is_ascii_digit());
            if c == '>' && descriptor {
                st.buf.clear();
                st.got = Got::Nothing;
            }
            return Step::Stop;
        }
        _ => {}
    }
    Step::Keep
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(s: &str) -> Vec<String> {
        shell_split(s).unwrap()
    }

    #[test]
    fn words_and_quotes() {
        assert_eq!(
            split("bundle exec thin -p 3000"),
            ["bundle", "exec", "thin", "-p", "3000"]
        );
        assert_eq!(split("  a\tb\n c  "), ["a", "b", "c"]);
        assert_eq!(
            split(r#"sh -c "echo hi && sleep 1""#),
            ["sh", "-c", "echo hi && sleep 1"]
        );
        assert_eq!(split("sh -c 'a \"b\" $X'"), ["sh", "-c", "a \"b\" $X"]);
        assert_eq!(split(r#"a "" b ''"#), ["a", "", "b", ""]);
        assert_eq!(split(r#"pre"mid dle"post"#), ["premid dlepost"]);
        assert_eq!(split(""), Vec::<String>::new());
    }

    #[test]
    fn backslashes() {
        assert_eq!(split(r"a\ b c"), ["a b", "c"]);
        assert_eq!(split(r#""a\"b""#), ["a\"b"]);
        assert_eq!(split(r"'a\b'"), [r"a\b"]);
        assert_eq!(split(r"a\\b"), [r"a\b"]);
        assert_eq!(split(r#"a\tb "c\nd" 'e\nf'"#), ["a\tb", "c\nd", r"e\nf"]);
    }

    #[test]
    fn substitutions_are_kept_as_text() {
        assert_eq!(split("echo $(date +%s) x"), ["echo", "$(date +%s)", "x"]);
        assert_eq!(split("echo `date +%s` x"), ["echo", "`date +%s`", "x"]);
        assert_eq!(split("echo $HOME"), ["echo", "$HOME"]);
    }

    #[test]
    fn the_line_ends_at_a_shell_operator() {
        assert_eq!(split("echo a && echo b"), ["echo", "a"]);
        assert_eq!(split("echo a; echo b"), ["echo", "a"]);
        assert_eq!(split("run 2>/dev/null"), ["run"]);
        assert_eq!(split("run 22<in"), ["run", "22"]);
        assert_eq!(split("run 2x>out"), ["run", "2x"]);
        assert_eq!(split("run \"2\">out"), ["run"]);
        assert_eq!(split("run >out"), ["run"]);
        assert_eq!(split("echo 'a && b'"), ["echo", "a && b"]);
    }

    #[test]
    fn what_is_invalid() {
        for bad in [
            "\"open",
            "'open",
            "trailing\\",
            "a (b)",
            "a )",
            "$(open",
            "`open",
        ] {
            assert!(shell_split(bad).is_err(), "{bad}");
        }
    }
}
