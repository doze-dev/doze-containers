//! Names: the project's, and those of the containers made from it.

use crate::model::{Project, Service};
use crate::paths::base_name;

/// A name as Compose normalises it: lowercased, only `a-z`, `0-9`, `_` and `-` kept, and no leading `_` or `-`.
#[must_use]
pub fn normalize_project_name(name: &str) -> String {
    let kept: String = name
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_' || *c == '-')
        .collect();
    kept.trim_start_matches(['_', '-']).to_owned()
}

/// Chooses the project name, in Compose's order: the name given from outside (`-p`), then
/// `COMPOSE_PROJECT_NAME`, then the files' `name`, then the last part of the project directory.
///
/// A name from outside or from the variable must already be in normal form; a name from a file or from the
/// directory is normalised.
///
/// # Errors
/// A message when a name from outside is not in normal form, or when no source gives a usable name.
pub fn project_name(
    explicit: Option<&str>,
    from_env: Option<&str>,
    from_file: Option<&str>,
    project_dir: &str,
) -> Result<String, String> {
    let rule = "a project name must consist only of lowercase letters, digits, hyphens and underscores, and start with a letter or digit";
    if let Some(name) = explicit.or(from_env).filter(|n| !n.is_empty()) {
        if normalize_project_name(name) != name {
            return Err(format!("invalid project name {name:?}: {rule}"));
        }
        return Ok(name.to_owned());
    }
    let from_file = from_file
        .map(normalize_project_name)
        .filter(|n| !n.is_empty());
    let name = from_file.unwrap_or_else(|| normalize_project_name(base_name(project_dir)));
    if name.is_empty() {
        return Err(format!(
            "no project name: the files give none and the directory {project_dir:?} has no usable name; {rule}"
        ));
    }
    Ok(name)
}

impl Project {
    /// The name of the `index`-th container (from 1) of a service: its `container_name` if it has one, else
    /// `<project>-<service>-<index>`.
    #[must_use]
    pub fn container_name(&self, service: &Service, index: u64) -> String {
        match &service.container_name {
            Some(name) => name.clone(),
            None => format!("{}-{}-{index}", self.name, service.name),
        }
    }

    /// How many containers a service runs: `deploy.replicas`, else `scale`, else one.
    #[must_use]
    pub fn replicas(service: &Service) -> u64 {
        service
            .deploy
            .as_ref()
            .and_then(|d| d.replicas)
            .or(service.scale)
            .unwrap_or(1)
    }

    /// The engine's name for a network a service refers to by key, if the project has it.
    #[must_use]
    pub fn network_name(&self, key: &str) -> Option<&str> {
        self.networks.get(key).map(|n| n.name.as_str())
    }

    /// The engine's name for a named volume a service refers to by key, if the project has it.
    #[must_use]
    pub fn volume_name(&self, key: &str) -> Option<&str> {
        self.volumes.get(key).map(|v| v.name.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalising() {
        assert_eq!(normalize_project_name("My App"), "myapp");
        assert_eq!(normalize_project_name("_-foo.bar_Baz-1"), "foobar_baz-1");
        assert_eq!(normalize_project_name("shop"), "shop");
        assert_eq!(normalize_project_name("Ünï"), "n");
        assert_eq!(normalize_project_name("..."), "");
    }

    #[test]
    fn the_order_of_sources() {
        assert_eq!(
            project_name(Some("cli"), Some("env"), Some("file"), "/x/dir").unwrap(),
            "cli"
        );
        assert_eq!(
            project_name(None, Some("env"), Some("file"), "/x/dir").unwrap(),
            "env"
        );
        assert_eq!(
            project_name(None, None, Some("My File"), "/x/dir").unwrap(),
            "myfile"
        );
        assert_eq!(
            project_name(None, None, None, "/x/My Dir/").unwrap(),
            "mydir"
        );
        assert_eq!(project_name(None, Some(""), None, "/x/dir").unwrap(), "dir");
        assert!(
            project_name(Some("Bad Name"), None, None, "/x/dir")
                .unwrap_err()
                .contains("invalid")
        );
        assert!(project_name(None, None, Some("..."), "/").is_err());
    }
}
