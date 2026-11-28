//! Variable interpolation: `$VAR`, `${VAR}`, defaults, required values and alternatives, as Compose does it.

/// How deep `${A:-${B:-...}}` may nest.
const MAX_DEPTH: usize = 32;

/// Why a text could not be interpolated.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InterpolateError {
    /// A `${` that is not a valid expression: not closed, no name, or an operator Compose does not have.
    #[error(
        "invalid interpolation format in {0:?}: expected ${{VAR}}, ${{VAR:-default}}, ${{VAR:?error}} or ${{VAR:+value}}; write $$ for a literal $"
    )]
    Invalid(String),
    /// `${VAR:?message}` or `${VAR?message}` and the variable is missing (or empty, for the `:?` form).
    #[error("required variable {name} is missing a value{}", reason_suffix(.reason))]
    Required {
        /// The variable.
        name: String,
        /// The message the file gave, possibly empty.
        reason: String,
    },
    /// Defaults nested deeper than this reader follows.
    #[error("interpolation expressions are nested more than {MAX_DEPTH} deep")]
    TooDeep,
}

fn reason_suffix(reason: &str) -> String {
    if reason.is_empty() {
        String::new()
    } else {
        format!(": {reason}")
    }
}

/// Replaces the variable expressions in `input` with values from `lookup`.
///
/// `$VAR` and `${VAR}` become the value, or an empty string when unset (the name is then added to `unset`, so
/// the caller can warn). `${VAR:-x}` and `${VAR-x}` give a default when unset (or empty, with the colon);
/// `${VAR:?msg}` and `${VAR?msg}` fail; `${VAR:+x}` and `${VAR+x}` give `x` when set (and not empty, with the
/// colon). Defaults may themselves contain expressions. `$$` is a literal `$`; a `$` followed by anything else
/// is left alone.
///
/// # Errors
/// [`InterpolateError`] when an expression is malformed or a required variable is missing.
pub fn interpolate(
    input: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
    unset: &mut Vec<String>,
) -> Result<String, InterpolateError> {
    let mut cx = Cx { lookup, unset };
    cx.substitute(input, 0)
}

struct Cx<'a> {
    lookup: &'a dyn Fn(&str) -> Option<String>,
    unset: &'a mut Vec<String>,
}

impl Cx<'_> {
    fn substitute(&mut self, input: &str, depth: usize) -> Result<String, InterpolateError> {
        if !input.contains('$') {
            return Ok(input.to_owned());
        }
        if depth > MAX_DEPTH {
            return Err(InterpolateError::TooDeep);
        }
        let bytes = input.as_bytes();
        let mut out = String::with_capacity(input.len());
        let mut at = 0;
        while let Some(found) = input.get(at..).and_then(|rest| rest.find('$')) {
            let dollar = at + found;
            out.push_str(input.get(at..dollar).unwrap_or(""));
            match bytes.get(dollar + 1) {
                Some(b'$') => {
                    out.push('$');
                    at = dollar + 2;
                }
                Some(b'{') => {
                    let (body, next) = braced_span(input, dollar)
                        .ok_or_else(|| InterpolateError::Invalid(crate::node::clip(input)))?;
                    out.push_str(&self.braced(body, input, depth)?);
                    at = next;
                }
                Some(b) if is_name_start(*b) => {
                    let end = name_end(bytes, dollar + 1);
                    let name = input.get(dollar + 1..end).unwrap_or("");
                    out.push_str(&self.plain(name));
                    at = end;
                }
                _ => {
                    out.push('$');
                    at = dollar + 1;
                }
            }
        }
        out.push_str(input.get(at..).unwrap_or(""));
        Ok(out)
    }

    fn plain(&mut self, name: &str) -> String {
        (self.lookup)(name).unwrap_or_else(|| {
            if !self.unset.iter().any(|n| n == name) {
                self.unset.push(name.to_owned());
            }
            String::new()
        })
    }

    fn braced(
        &mut self,
        body: &str,
        whole: &str,
        depth: usize,
    ) -> Result<String, InterpolateError> {
        let invalid = || InterpolateError::Invalid(crate::node::clip(whole));
        let bytes = body.as_bytes();
        if !bytes.first().is_some_and(|b| is_name_start(*b)) {
            return Err(invalid());
        }
        let end = name_end(bytes, 0);
        let (name, rest) = body.split_at_checked(end).ok_or_else(invalid)?;
        if rest.is_empty() {
            return Ok(self.plain(name));
        }
        let (colon, rest) = match rest.strip_prefix(':') {
            Some(r) => (true, r),
            None => (false, rest),
        };
        let mut chars = rest.chars();
        let operator = chars.next().ok_or_else(invalid)?;
        let argument = chars.as_str();
        let value = (self.lookup)(name);
        let present = match &value {
            Some(v) => !colon || !v.is_empty(),
            None => false,
        };
        match operator {
            '-' if present => Ok(value.unwrap_or_default()),
            '-' => self.substitute(argument, depth + 1),
            '?' if present => Ok(value.unwrap_or_default()),
            '?' => {
                let reason = self.substitute(argument, depth + 1)?;
                Err(InterpolateError::Required {
                    name: name.to_owned(),
                    reason,
                })
            }
            '+' if present => self.substitute(argument, depth + 1),
            '+' => Ok(value.unwrap_or_default()),
            _ => Err(invalid()),
        }
    }
}

fn is_name_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn name_end(bytes: &[u8], from: usize) -> usize {
    let len = bytes
        .iter()
        .skip(from)
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
        .count();
    from + len
}

/// Finds the expression that starts with the `${` at `dollar`: its body (between the braces) and the index
/// where the text after it starts. `None` when it is not a valid expression.
///
/// This follows Compose step by step, quirks included. First the expression must have the form `${NAME}` or
/// `${NAME<operator>...}`, where the dots run to the **last** `}` on the line. Then, inside that, a counter of
/// braces looks for the `}` that closes the first `{`; it skips the character after every `{`, so it can miss.
/// When it finds one the expression ends there, and when it does not the expression runs to that last `}`.
/// So `${A:-x}}` is `x` then `}`, `${A:-{}}` is `{}`, and `${A:-{x}` is `{x`.
fn braced_span(input: &str, dollar: usize) -> Option<(&str, usize)> {
    let bytes = input.as_bytes();
    let name_start = dollar + 2;
    let after_name = name_end(bytes, name_start);
    if after_name == name_start || !bytes.get(name_start).is_some_and(|b| is_name_start(*b)) {
        return None;
    }
    let last = if bytes.get(after_name) == Some(&b'}') {
        after_name
    } else {
        let operator = if bytes.get(after_name) == Some(&b':') {
            after_name + 1
        } else {
            after_name
        };
        if !matches!(bytes.get(operator), Some(b'-' | b'+' | b'?')) {
            return None;
        }
        let line = input.get(operator + 1..)?.split('\n').next()?;
        operator + 1 + line.rfind('}')?
    };
    let close = first_closing_brace(bytes.get(dollar..=last)?).map_or(last, |i| dollar + i);
    Some((input.get(name_start..close)?, close + 1))
}

/// Compose's brace counter over `${...}`: the index of the `}` that brings the count back to zero. The
/// character after each `{` is not looked at.
fn first_closing_brace(expression: &[u8]) -> Option<usize> {
    let mut open = 0i32;
    let mut i = 0;
    while let Some(b) = expression.get(i) {
        if *b == b'}' {
            open -= 1;
            if open == 0 {
                return Some(i);
            }
        }
        if *b == b'{' {
            open += 1;
            i += 1;
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &str) -> Result<String, InterpolateError> {
        let lookup = |name: &str| match name {
            "SET" => Some("value".to_owned()),
            "EMPTY" => Some(String::new()),
            "OTHER" => Some("other".to_owned()),
            _ => None,
        };
        interpolate(input, &lookup, &mut Vec::new())
    }

    fn ok(input: &str) -> String {
        run(input).unwrap()
    }

    #[test]
    fn plain_and_braced_names() {
        assert_eq!(ok("a $SET b"), "a value b");
        assert_eq!(ok("a ${SET}b"), "a valueb");
        assert_eq!(ok("$SET$OTHER"), "valueother");
        assert_eq!(ok("$UNSET|${UNSET}|"), "||");
        assert_eq!(ok("$SET_x"), "");
        assert_eq!(ok("no variables"), "no variables");
    }

    #[test]
    fn unset_names_are_reported_once() {
        let mut unset = Vec::new();
        let out = interpolate("$A ${B} $A ${C:-x}", &|_| None, &mut unset).unwrap();
        assert_eq!(out, "   x");
        assert_eq!(unset, ["A", "B"]);
    }

    #[test]
    fn the_dollar_escape_and_lone_dollars() {
        assert_eq!(ok("$$SET"), "$SET");
        assert_eq!(ok("$${SET}"), "${SET}");
        assert_eq!(ok("cost: 5$"), "cost: 5$");
        assert_eq!(ok("$ $1 $-"), "$ $1 $-");
        assert_eq!(ok("$$$SET"), "$value");
    }

    #[test]
    fn defaults() {
        assert_eq!(ok("${SET:-d}"), "value");
        assert_eq!(ok("${EMPTY:-d}"), "d");
        assert_eq!(ok("${UNSET:-d}"), "d");
        assert_eq!(ok("${SET-d}"), "value");
        assert_eq!(ok("${EMPTY-d}"), "");
        assert_eq!(ok("${UNSET-d}"), "d");
        assert_eq!(ok("${UNSET:-}"), "");
        assert_eq!(ok("${UNSET:-a b:c/d}"), "a b:c/d");
    }

    #[test]
    fn alternatives() {
        assert_eq!(ok("${SET:+alt}"), "alt");
        assert_eq!(ok("${EMPTY:+alt}"), "");
        assert_eq!(ok("${UNSET:+alt}"), "");
        assert_eq!(ok("${SET+alt}"), "alt");
        assert_eq!(ok("${EMPTY+alt}"), "alt");
        assert_eq!(ok("${UNSET+alt}"), "");
    }

    #[test]
    fn required() {
        assert_eq!(ok("${SET:?no}"), "value");
        assert_eq!(ok("${EMPTY?no}"), "");
        let e = run("${EMPTY:?must be set}").unwrap_err();
        assert_eq!(
            e.to_string(),
            "required variable EMPTY is missing a value: must be set"
        );
        let e = run("${UNSET?}").unwrap_err();
        assert_eq!(e.to_string(), "required variable UNSET is missing a value");
        assert!(
            run("${UNSET:?see $OTHER}")
                .unwrap_err()
                .to_string()
                .ends_with("see other")
        );
    }

    #[test]
    fn nested_expressions() {
        assert_eq!(ok("${UNSET:-${SET}}"), "value");
        assert_eq!(ok("${UNSET:-${ALSO_UNSET:-deep}}!"), "deep!");
        assert_eq!(
            ok("${UNSET:-pre-${OTHER}-post} and ${SET}"),
            "pre-other-post and value"
        );
        assert_eq!(ok("${SET:+${OTHER}}"), "other");
        assert_eq!(ok("${UNSET:-{}}"), "{}");
        assert_eq!(ok("${UNSET:-$$x}"), "$x");
        // As Compose reads braces that do not pair up.
        assert_eq!(ok("${UNSET:-x}}"), "x}");
        assert_eq!(ok("${UNSET:-a}b}"), "ab}");
        assert_eq!(ok("${UNSET:-{x}"), "{x");
        assert_eq!(ok("${UNSET:-{}"), "{");
        assert_eq!(
            ok("${UNSET:-{\"a\": 1}} and ${SET}"),
            "{\"a\": 1} and value"
        );
    }

    #[test]
    fn what_is_invalid() {
        for bad in [
            "${",
            "${SET",
            "${}",
            "${ SET}",
            "${1A}",
            "${SET:}",
            "${SET/x}",
            "${SET:=x}",
            "${UNSET:-a\nb}",
            "${A:-a} ${B:-{b} ${C:-c}",
        ] {
            assert!(
                matches!(run(bad), Err(InterpolateError::Invalid(_))),
                "{bad}"
            );
        }
        let deep = "${A:-".repeat(40) + &"}".repeat(40);
        assert_eq!(run(&deep), Err(InterpolateError::TooDeep));
    }
}
