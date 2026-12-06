//! Installing and removing the job, as plans: from what the machine has now to a list of steps. A plan carries
//! nothing out. Every starting state has a row in the tests' table, and a plan carried out leaves a machine for
//! which the same plan is empty.

use std::fmt;
use std::path::PathBuf;

use super::{Job, agent_file, domain};

/// The job's plist on disk, against the one wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum File {
    /// There is none.
    Absent,
    /// Byte for byte the one wanted.
    Same,
    /// Something else (an older engine's job, another home's, an edit).
    Different,
}

/// The Docker socket's name in the run directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// There is none.
    Absent,
    /// A link to the engine's socket.
    Right,
    /// Anything else: a socket a daemon started by hand left, a link elsewhere.
    Other,
}

/// What the machine has now, as whoever carries a plan out observed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Machine {
    /// The job's plist.
    pub file: File,
    /// Whether launchd has a job of this label loaded in the user's domain (`launchctl print gui/<uid>/<label>`
    /// answers 0).
    pub loaded: bool,
    /// Whether the run directory exists. launchd makes the socket, not the directory it is in.
    pub run_dir: bool,
    /// The Docker socket's name.
    pub docker_link: Link,
}

/// One step of a plan. Its `Display` is the line a person would type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Make a directory, and those above it.
    MakeDir(PathBuf),
    /// Write a file whole (to a temporary name beside it, then renamed), making its directory.
    WriteFile {
        /// Where.
        path: PathBuf,
        /// What.
        contents: String,
    },
    /// `launchctl bootout <target>`: launchd forgets the job, and a daemon it runs is asked to end (the VM's
    /// helper is not: the job abandons its process group).
    Bootout {
        /// `gui/<uid>/<label>`.
        target: String,
    },
    /// `launchctl bootstrap <domain> <plist>`: launchd reads the job and makes its socket. Nothing is started.
    Bootstrap {
        /// `gui/<uid>`.
        domain: String,
        /// The job's file.
        plist: PathBuf,
    },
    /// Make a symbolic link.
    Link {
        /// The link.
        link: PathBuf,
        /// What it names, as written into it.
        target: String,
    },
    /// Remove a file or a link.
    Remove(PathBuf),
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MakeDir(path) => write!(f, "mkdir -p {}", path.display()),
            Self::WriteFile { path, contents } => {
                write!(f, "write {} ({} bytes)", path.display(), contents.len())
            }
            Self::Bootout { target } => write!(f, "launchctl bootout {target}"),
            Self::Bootstrap { domain, plist } => {
                write!(f, "launchctl bootstrap {domain} {}", plist.display())
            }
            Self::Link { link, target } => write!(f, "ln -s {target} {}", link.display()),
            Self::Remove(path) => write!(f, "rm {}", path.display()),
        }
    }
}

/// What installing `job` for the user `uid` (whose home is `user_home`) does on `machine`. Empty when the
/// machine already has it: the file as wanted, loaded, the run directory and the Docker link there.
///
/// A file that is written is loaded again, and a loaded job is booted out first, so launchd never holds a
/// definition other than the file's. Booting out ends a running daemon (its containers stay: the helper and the
/// VM are not the job's to kill, and the next connection starts a daemon that takes them over); whether now is a
/// good moment is the caller's to decide before it carries the plan out.
#[must_use]
pub fn install(job: &Job, uid: u32, user_home: &std::path::Path, machine: Machine) -> Vec<Step> {
    let plist = agent_file(user_home, &job.label);
    let rewrite = machine.file != File::Same;
    let mut steps = Vec::new();
    if machine.loaded && rewrite {
        steps.push(Step::Bootout {
            target: format!("{}/{}", domain(uid), job.label),
        });
    }
    if !machine.run_dir {
        steps.push(Step::MakeDir(job.run_dir()));
    }
    match machine.docker_link {
        Link::Right => {}
        Link::Other => {
            steps.push(Step::Remove(job.docker_link()));
            steps.push(docker_link(job));
        }
        Link::Absent => steps.push(docker_link(job)),
    }
    if rewrite {
        steps.push(Step::WriteFile {
            path: plist.clone(),
            contents: job.plist(),
        });
    }
    if rewrite || !machine.loaded {
        steps.push(Step::Bootstrap {
            domain: domain(uid),
            plist,
        });
    }
    steps
}

fn docker_link(job: &Job) -> Step {
    Step::Link {
        link: job.docker_link(),
        target: doze_containers_client::dirs::CONTROL_SOCKET.to_owned(),
    }
}

/// What removing the job does on `machine`: launchd forgets it, its file goes, and so does the Docker link if
/// it is ours. Empty when there is nothing of it. The run directory, the data and the engine copy are not
/// touched: removing those is the caller's, with the person's word.
#[must_use]
pub fn remove(job: &Job, uid: u32, user_home: &std::path::Path, machine: Machine) -> Vec<Step> {
    let mut steps = Vec::new();
    if machine.loaded {
        steps.push(Step::Bootout {
            target: format!("{}/{}", domain(uid), job.label),
        });
    }
    if machine.file != File::Absent {
        steps.push(Step::Remove(agent_file(user_home, &job.label)));
    }
    if machine.docker_link == Link::Right {
        steps.push(Step::Remove(job.docker_link()));
    }
    steps
}
