use std::fmt;

/// What kind of problem an [`Error`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The text is not YAML, or is YAML this reader refuses (too large, too deep, a duplicate key).
    Yaml,
    /// A value has the wrong shape: a list where a mapping was expected, and so on.
    Shape,
    /// A value has the right shape but says something invalid: a bad port, a bad duration.
    Value,
    /// A `${VAR}` expression is malformed, or a required variable is missing.
    Interpolation,
    /// A file named by `include`, `extends` or `env_file` could not be read.
    File,
    /// Two files cannot be merged at this path.
    Merge,
    /// Something is named that does not exist: a service, a network, a volume, a secret, a config.
    Reference,
    /// `depends_on`, `extends` or `include` forms a loop.
    Cycle,
    /// The project name is missing or not allowed.
    ProjectName,
}

/// A problem a person can act on: which file, where in it, and what was expected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    /// The label of the file the problem is in, as the caller named it.
    pub file: String,
    /// The path inside the document, for example `services.web.ports[1]`. Empty for the document as a whole.
    pub path: String,
    /// The line in the file (from 1), when it is known.
    pub line: Option<u32>,
    /// The kind of problem.
    pub kind: ErrorKind,
    /// What was expected and what was found.
    pub message: String,
}

impl Error {
    pub(crate) fn new(file: &str, path: &str, kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            file: file.to_owned(),
            path: path.to_owned(),
            line: None,
            kind,
            message: message.into(),
        }
    }

    pub(crate) fn at_line(mut self, line: u32) -> Self {
        if line > 0 {
            self.line = Some(line);
        }
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.file)?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
        }
        if !self.path.is_empty() {
            write!(f, ": {}", self.path)?;
        }
        write!(f, ": {}", self.message)
    }
}

impl std::error::Error for Error {}

/// What a [`Warning`] is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarningKind {
    /// A key this reader does not know. It is not in the model.
    UnknownKey(String),
    /// A variable used in the file is not set; an empty string was used.
    UnsetVariable(String),
    /// The top-level `version` key, which Compose no longer reads.
    ObsoleteVersion,
    /// An option in a short syntax (a volume mode, for example) that has no meaning here and was dropped.
    IgnoredOption(String),
    /// `yes`, `on`, `off` and the like where a boolean is wanted: read as one, but YAML 1.2 does not know
    /// them, so `true` or `false` is the safe spelling. The text is the word.
    LegacyBoolean(String),
    /// Something that still works and that Compose asks to write another way, such as `external: {name: x}`.
    /// The text names it.
    Deprecated(String),
    /// A value Compose accepts and then does not use, so the setting is not applied: a size written as a
    /// fraction or with an exponent (`mem_limit: 1.5`). The text is the value as read.
    DroppedValue(String),
}

/// Something in a file that did not stop the load but that a person should see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    /// The label of the file.
    pub file: String,
    /// The path of the mapping or value concerned, for example `services.web`.
    pub path: String,
    /// What it is about.
    pub kind: WarningKind,
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.file)?;
        if !self.path.is_empty() {
            write!(f, "{}: ", self.path)?;
        }
        match &self.kind {
            WarningKind::UnknownKey(k) => write!(f, "unknown key {k:?} was ignored"),
            WarningKind::UnsetVariable(v) => {
                write!(f, "variable {v:?} is not set; using an empty string")
            }
            WarningKind::ObsoleteVersion => write!(f, "`version` is obsolete and was ignored"),
            WarningKind::IgnoredOption(o) => write!(f, "option {o:?} was ignored"),
            WarningKind::LegacyBoolean(w) => {
                write!(f, "{w:?} was read as a boolean; write true or false")
            }
            WarningKind::Deprecated(what) => write!(f, "{what} is deprecated"),
            WarningKind::DroppedValue(v) => write!(
                f,
                "the value {v} was dropped, as Compose does: write a whole number of bytes or a string such as \"512m\""
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_prints_file_line_path_and_message() {
        let e = Error::new(
            "compose.yaml",
            "services.web.ports[1]",
            ErrorKind::Value,
            "bad port",
        )
        .at_line(7);
        assert_eq!(
            e.to_string(),
            "compose.yaml:7: services.web.ports[1]: bad port"
        );
        let e = Error::new("a.yaml", "", ErrorKind::Yaml, "not YAML");
        assert_eq!(e.to_string(), "a.yaml: not YAML");
    }

    #[test]
    fn a_warning_names_the_key() {
        let w = Warning {
            file: "c.yaml".into(),
            path: "services.web".into(),
            kind: WarningKind::UnknownKey("imagee".into()),
        };
        assert_eq!(
            w.to_string(),
            "c.yaml: services.web: unknown key \"imagee\" was ignored"
        );
    }
}
