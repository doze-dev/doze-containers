//! Loading: files in, a [`Project`] and its warnings out. Everything from outside comes through [`Options`].

mod extends;
mod include;
mod interpolate;
mod tree_paths;

use std::collections::BTreeMap;
use std::fmt::Debug;

use crate::error::{Error, ErrorKind, Warning};
use crate::merge::{merge, strip_tags};
use crate::model::Project;
use crate::node::{Node, Val};
use crate::parse::{self, Cx};
use crate::resolve;

/// Where the loader reads the files that Compose files point at (`include`, `extends`, `.env`, `env_file`).
/// Paths are absolute, with `/` separators, already joined to the project directory.
pub trait Files: Debug {
    /// The bytes of the file at `path`, or `None` when there is no such file.
    fn read(&self, path: &str) -> Option<Vec<u8>>;
}

/// A file system with nothing in it.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoFiles;

impl Files for NoFiles {
    fn read(&self, _path: &str) -> Option<Vec<u8>> {
        None
    }
}

/// Files held in memory, by absolute path. Handy for tests and for callers that have read the disk already.
impl Files for BTreeMap<String, String> {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.get(path).map(|text| text.clone().into_bytes())
    }
}

/// One Compose file given to [`load`].
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    /// What to call the file in errors and warnings; usually its path.
    pub label: &'a str,
    /// Its content.
    pub text: &'a str,
}

/// What [`load`] needs besides the files themselves.
#[derive(Debug, Clone, Copy)]
pub struct Options<'a> {
    /// The project directory, absolute. Relative paths in the files are resolved against it.
    pub project_dir: &'a str,
    /// A project name given from outside (`-p`). It wins over `COMPOSE_PROJECT_NAME` and the files' `name`.
    pub project_name: Option<&'a str>,
    /// The project environment: the process environment over the `.env` file (see
    /// [`project_environment`](crate::project_environment)). Used for interpolation; `HOME` expands `~`.
    pub env: &'a BTreeMap<String, String>,
    /// Where `include`, `extends`, included projects' `.env` files and `label_file` files are read from.
    pub files: &'a dyn Files,
}

/// The result of a load.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// The project, with every service on. Apply profiles with [`Project::select`].
    pub project: Project,
    /// Unknown keys, unset variables and the like. Never empty silently: what was dropped is listed here.
    pub warnings: Vec<Warning>,
}

/// What one set of files is loaded with: its directory, its environment and the includes that led to it.
#[derive(Debug, Clone)]
struct Scope {
    dir: String,
    env: BTreeMap<String, String>,
    including: Vec<String>,
}

#[derive(Debug)]
struct Loader<'a> {
    files: &'a dyn Files,
    labels: Vec<String>,
    warnings: Vec<Warning>,
    home: Option<String>,
}

/// Loads a project from one or more Compose files, later files merged over earlier ones.
///
/// A file may hold several YAML documents; they count as that many files. In order: each file is parsed, interpolated with `options.env`, has its `include` entries loaded and its
/// `extends` resolved, and is merged onto the files before it. Then relative paths are made absolute, the
/// result is read into the typed model, and the model is normalised (default network, implied dependencies,
/// resource names) and checked (references to networks, volumes, secrets, configs and services exist).
///
/// # Errors
/// An [`Error`] with the file, the path in the document and what was expected, for the first problem found.
pub fn load(sources: &[Source<'_>], options: &Options<'_>) -> Result<Loaded, Error> {
    let main_label = sources.first().map_or("", |s| s.label);
    if sources.is_empty() {
        return Err(Error::new(
            "",
            "",
            ErrorKind::File,
            "no Compose file was given",
        ));
    }
    let mut loader = Loader {
        files: options.files,
        labels: Vec::new(),
        warnings: Vec::new(),
        home: options.env.get("HOME").cloned(),
    };
    let mut docs = Vec::new();
    for source in sources {
        docs.extend(loader.parse(source.label, source.text)?);
    }
    let name = loader.project_name(&docs, options, main_label)?;
    let mut env = options.env.clone();
    env.insert("COMPOSE_PROJECT_NAME".to_owned(), name.clone());
    let scope = Scope {
        dir: options.project_dir.to_owned(),
        env,
        including: sources.iter().map(|s| s.label.to_owned()).collect(),
    };
    let mut root = loader.model(docs, &scope)?;
    if root.as_map().is_none_or(<[_]>::is_empty) {
        return Err(Error::new(
            main_label,
            "",
            ErrorKind::Shape,
            "empty compose file",
        ));
    }
    strip_tags(&mut root);
    tree_paths::resolve(&mut root, &scope.dir, loader.home.as_deref());
    let mut cx = Cx {
        files: &loader.labels,
        project: &name,
        warnings: std::cell::RefCell::new(loader.warnings),
    };
    let mut project = parse::project(&mut cx, &root, &scope.dir)?;
    let mut warnings = cx.warnings.into_inner();
    resolve::normalize(&mut project, &scope.env);
    resolve::label_files(&mut project, options.files, main_label, &mut warnings)?;
    resolve::check(&project, main_label)?;
    Ok(Loaded { project, warnings })
}

impl Loader<'_> {
    /// Parses one file (every YAML document in it, in order) and remembers its label.
    fn parse(&mut self, label: &str, text: &str) -> Result<Vec<Node>, Error> {
        let index = u16::try_from(self.labels.len())
            .map_err(|_| Error::new(label, "", ErrorKind::Yaml, "too many files in one project"))?;
        self.labels.push(label.to_owned());
        crate::yaml::parse(text, index)
            .map_err(|e| Error::new(label, "", ErrorKind::Yaml, e.message).at_line(e.line))
    }

    /// Reads and parses a file that another file points at. `from` and `path` say where the pointer is.
    fn read(&mut self, file: &str, from: &Node, path: &str) -> Result<Vec<Node>, Error> {
        let fail = |loader: &Self, message: String| {
            Error::new(loader.label(from), path, ErrorKind::File, message).at_line(from.line)
        };
        let Some(bytes) = self.files.read(file) else {
            return Err(fail(self, format!("cannot read {file}: no such file")));
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return Err(fail(self, format!("{file} is not UTF-8 text")));
        };
        self.parse(file, &text)
    }

    fn label(&self, node: &Node) -> &str {
        self.labels
            .get(usize::from(node.file))
            .map_or("", String::as_str)
    }

    fn error(&self, node: &Node, path: &str, kind: ErrorKind, message: impl Into<String>) -> Error {
        Error::new(self.label(node), path, kind, message).at_line(node.line)
    }

    /// The project name: from outside, from `COMPOSE_PROJECT_NAME`, from the last file with a `name`, or
    /// from the directory.
    fn project_name(
        &mut self,
        docs: &[Node],
        options: &Options<'_>,
        main_label: &str,
    ) -> Result<String, Error> {
        let mut from_file = None;
        for doc in docs {
            let Some(node) = doc.get("name").filter(|n| !n.is_null()) else {
                continue;
            };
            let mut name = node.clone();
            interpolate::tree(self, &mut name, &options.env.clone(), "name")?;
            match name.text() {
                Some(text) if !text.is_empty() => from_file = Some(text.to_owned()),
                Some(_) => {}
                None => {
                    return Err(self.error(node, "name", ErrorKind::Shape, "expected a string"));
                }
            }
        }
        let from_env = options.env.get("COMPOSE_PROJECT_NAME").map(String::as_str);
        resolve::project_name(
            options.project_name,
            from_env,
            from_file.as_deref(),
            options.project_dir,
        )
        .map_err(|message| Error::new(main_label, "name", ErrorKind::ProjectName, message))
    }

    /// Loads a set of files into one merged document: each is interpolated, has its includes and extends
    /// applied, and is merged over the ones before.
    fn model(&mut self, docs: Vec<Node>, scope: &Scope) -> Result<Node, Error> {
        let mut merged: Option<Node> = None;
        for mut doc in docs {
            if doc.as_map().is_none() {
                let found = doc.describe();
                let message = format!("expected a mapping at the top of the file, found {found}");
                return Err(self.error(&doc, "", ErrorKind::Shape, message));
            }
            interpolate::tree(self, &mut doc, &scope.env, "")?;
            include::apply(self, &mut doc, scope)?;
            extends::apply(self, &mut doc, scope)?;
            merged = Some(match merged {
                None => doc,
                Some(base) => merge(&self.labels, base, doc, &mut Vec::new())?,
            });
        }
        Ok(merged.unwrap_or_else(|| Node::new(Val::Map(Vec::new()), 0, 0)))
    }
}
