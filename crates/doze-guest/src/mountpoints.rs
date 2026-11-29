//! The mount points a plan needs on the container's own root: what a `start` may have to make there.
//!
//! The child makes each mount point as it comes to it, through the container's overlayfs, and that is where a
//! full data disk used to stop a new container: overlayfs writes to the upper layer with the credentials of
//! whoever mounted it *less* `CAP_SYS_RESOURCE` (so says its own source: "never override disk quota limits or
//! use reserved space"), so the blocks ext4 keeps back for the agent are out of its reach, and a directory
//! that is not in the image could not be made. The agent therefore makes them itself beforehand when the disk
//! is short (`linux::reserve`), and this module says which: the same list the child would make, from the same
//! [`Step`]s, less everything that lands inside another mount of the plan (a tmpfs at `/a` holds the mount
//! point of `/a/b`, not the root).

use crate::ids::inside;
use crate::steps::{BindSource, Step};

/// What a mount point has to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A directory.
    Directory,
    /// A file.
    File,
    /// Whatever this path of the agent's view is: a bind mount goes over the like of its source.
    Like(String),
}

/// One mount point on the container's root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// The path, relative to the root.
    pub at: String,
    /// What to make if it is not there.
    pub kind: Kind,
    /// Whether a symlink anywhere in the path is refused (`/proc` and `/sys`).
    pub strict: bool,
}

fn under(at: &str, mount: &str) -> bool {
    at.strip_prefix(mount)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The mount points the child's `steps` need on the root itself, in the child's order, and the working
/// directory after them. A bind source this module does not know the kind of is left out: the child makes
/// that one, as it always did.
#[must_use]
pub fn wanted(steps: &[Step], working_dir: &str) -> Vec<Wanted> {
    let mut covered: Vec<&str> = Vec::new();
    let mut all = Vec::new();
    for step in steps {
        let (at, kind, strict) = match step {
            Step::Mount { at, strict, .. } => (at, Some(Kind::Directory), *strict),
            Step::Directory(at) => (at, Some(Kind::Directory), false),
            Step::Place { slot, at, file, .. } => {
                let kind = if *file {
                    Some(Kind::File)
                } else {
                    source_of(steps, *slot).and_then(kind_of)
                };
                (at, kind, false)
            }
            _ => continue,
        };
        let outside = !covered.iter().any(|mount| under(at, mount));
        if let (true, Some(kind)) = (outside && !at.is_empty(), kind) {
            all.push(Wanted {
                at: at.clone(),
                kind,
                strict,
            });
        }
        if !matches!(step, Step::Directory(_)) {
            covered.push(at);
        }
    }
    if let Ok(at) = inside(working_dir)
        && !at.is_empty()
        && !covered.iter().any(|mount| under(&at, mount))
    {
        all.push(Wanted {
            at,
            kind: Kind::Directory,
            strict: false,
        });
    }
    all
}

fn source_of(steps: &[Step], wanted: usize) -> Option<&BindSource> {
    steps.iter().find_map(|step| match step {
        Step::Grab { slot, source, .. } if *slot == wanted => Some(source),
        _ => None,
    })
}

fn kind_of(source: &BindSource) -> Option<Kind> {
    match source {
        BindSource::Generated(_) | BindSource::InitBinary => Some(Kind::File),
        // A volume, or a directory inside one.
        BindSource::Volume { .. } => Some(Kind::Directory),
        BindSource::Path(path) => Some(Kind::Like(path.clone())),
        #[allow(unreachable_patterns)]
        // WHY: a source added later is the child's to make a mount point for
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use doze_runspec::{ContainerRequest, Mount};

    use super::*;
    use crate::plan::tests::plan_of;
    use crate::steps::steps;

    fn volume(name: &str, target: &str) -> Mount {
        Mount::Volume {
            name: Some(name.into()),
            target: target.into(),
            read_only: false,
            nocopy: false,
            subpath: None,
        }
    }

    fn planned(request: &ContainerRequest) -> doze_runspec::RunPlan {
        plan_of(&ContainerRequest {
            command: Some(vec!["sh".into()]),
            ..request.clone()
        })
    }

    fn of(request: &ContainerRequest) -> Vec<(String, Kind)> {
        let plan = planned(request);
        let all = wanted(&steps(&plan).unwrap(), &plan.process.working_dir);
        all.into_iter().map(|w| (w.at, w.kind)).collect()
    }

    #[test]
    fn a_default_plan_wants_the_kernel_mounts_and_the_three_files() {
        let all = of(&ContainerRequest::default());
        let at = |path: &str| all.iter().find(|(at, _)| at == path).map(|(_, kind)| kind);
        for dir in ["proc", "dev", "sys"] {
            assert_eq!(at(dir), Some(&Kind::Directory), "{dir}: {all:?}");
        }
        for file in ["etc/hosts", "etc/hostname", "etc/resolv.conf"] {
            assert_eq!(at(file), Some(&Kind::File), "{file}: {all:?}");
        }
        // What is mounted inside `/dev` and `/sys` gets its mount point there, not on the root.
        assert!(
            all.iter()
                .all(|(at, _)| !at.starts_with("dev/") && !at.starts_with("sys/")),
            "{all:?}"
        );
        let plan = planned(&ContainerRequest::default());
        let strict: Vec<_> = wanted(&steps(&plan).unwrap(), "/")
            .into_iter()
            .filter(|w| w.strict)
            .map(|w| w.at)
            .collect();
        assert_eq!(strict, ["proc", "sys"]);
    }

    #[test]
    fn user_mounts_and_the_working_directory_are_wanted_unless_inside_another_mount() {
        let request = ContainerRequest {
            mounts: vec![
                volume("v", "/data/new"),
                volume("w", "/data/new/deeper"),
                Mount::Bind {
                    source: "/host/file".into(),
                    target: "/cfg".into(),
                    read_only: true,
                    propagation: None,
                },
            ],
            tmpfs: [("/scratch".to_owned(), String::new())].into(),
            working_dir: Some("/scratch/build".into()),
            ..ContainerRequest::default()
        };
        let all = of(&request);
        let at = |path: &str| all.iter().find(|(at, _)| at == path).map(|(_, kind)| kind);
        assert_eq!(at("data/new"), Some(&Kind::Directory));
        assert_eq!(at("data/new/deeper"), None, "inside the volume above it");
        assert_eq!(at("cfg"), Some(&Kind::Like("/host/file".into())));
        assert_eq!(at("scratch"), Some(&Kind::Directory));
        assert_eq!(at("scratch/build"), None, "inside the tmpfs");
        // A working directory on the root itself is wanted, last.
        let request = ContainerRequest {
            working_dir: Some("/srv/app".into()),
            ..ContainerRequest::default()
        };
        assert_eq!(
            of(&request).last(),
            Some(&("srv/app".to_owned(), Kind::Directory))
        );
    }

    #[test]
    fn a_volume_without_a_name_is_a_directory_and_covers_nothing() {
        let unnamed = Mount::Volume {
            name: None,
            target: "/anon".into(),
            read_only: false,
            nocopy: false,
            subpath: None,
        };
        let request = ContainerRequest {
            mounts: vec![unnamed],
            working_dir: Some("/anon/sub".into()),
            ..ContainerRequest::default()
        };
        let all = of(&request);
        assert!(all.contains(&("anon".to_owned(), Kind::Directory)));
        assert!(all.contains(&("anon/sub".to_owned(), Kind::Directory)));
    }

    #[test]
    fn a_prefix_that_is_not_a_parent_covers_nothing() {
        assert!(under("a/b", "a") && under("a", "a"));
        assert!(!under("ab", "a") && !under("a", "a/b"));
    }
}
