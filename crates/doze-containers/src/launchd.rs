//! The engine as a per-user launchd job on macOS: launchd holds the engine's socket and starts `doze-containersd`
//! on the first connection, so nothing of ours runs until something connects, and the daemon may exit when idle.
//!
//! Everything here is pure: the job's names, its plist, and what installing or removing it would do, as a list of
//! steps for whoever carries them out. Nothing here runs `launchctl`, writes a file or asks the machine anything.
//! The one call into launchd, taking the socket it holds, is [`listeners`], which only a daemon launchd started
//! can make. The names are a contract with doze (`docs/port/containers/PACKAGING.md`, section 4).

use std::path::{Path, PathBuf};

use doze_containers_client::dirs::{CONTROL_SOCKET, DOCKER_SOCKET, Dirs};

mod plan;
#[cfg(test)]
mod tests;

pub use plan::{File, Link, Machine, Step, install, remove};

/// The job's label for Doze's default home (`~/.doze`). Another home has [`label_for`]'s.
pub const LABEL: &str = "dev.doze.containers";
/// The name of the job's one `Sockets` entry: what the daemon asks launchd for.
pub const SOCKET_NAME: &str = "Listener";
/// The daemon's file name in an engine copy.
pub const DAEMON: &str = "doze-containersd";

/// The job's label for `home`: [`LABEL`] for the default home (`<user_home>/.doze`), else [`LABEL`] with a hash
/// of the home after it, so that a test's or a second home's engine never takes the person's job. The hash is
/// the run directory's (FNV-1a over the path's bytes, 16 hex digits; `doze_containers_client::dirs`).
#[must_use]
pub fn label_for(home: &Path, user_home: &Path) -> String {
    if home == user_home.join(".doze") {
        return LABEL.to_owned();
    }
    let hash = home
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("{LABEL}.{hash:016x}")
}

/// Where a user's launchd job is written: `<user_home>/Library/LaunchAgents/<label>.plist`.
#[must_use]
pub fn agent_file(user_home: &Path, label: &str) -> PathBuf {
    user_home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{label}.plist"))
}

/// The launchd domain of a logged-in user: `gui/<uid>`. No password is asked for it.
#[must_use]
pub fn domain(uid: u32) -> String {
    format!("gui/{uid}")
}

/// One launchd job: the engine's daemon, started by a connection to its socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// Its label.
    pub label: String,
    /// The daemon.
    pub program: PathBuf,
    /// The daemon's arguments, after its own name.
    pub arguments: Vec<String>,
    /// The socket launchd listens on for it: `RUN/engine.sock`.
    pub socket: PathBuf,
}

impl Job {
    /// The engine's job for `home` (Doze's home), run from the engine copy in `engine` (the versioned directory
    /// `doze containers install` made: the daemon, the helper, the kernel, the initramfs and their manifest).
    /// `tmp` is the per-user temporary directory, for a run directory whose socket path would be too long under
    /// the home. The run directory is passed to the daemon outright, so that the path launchd listens on and the
    /// one the daemon believes in are one whatever `TMPDIR` launchd gives it.
    #[must_use]
    pub fn engine(home: &Path, user_home: &Path, tmp: &Path, engine: &Path) -> Self {
        let dirs = Dirs::under(home, tmp);
        let text = |path: &Path| path.display().to_string();
        Self {
            label: label_for(home, user_home),
            program: engine.join(DAEMON),
            arguments: vec![
                "--launchd".to_owned(),
                "--home".to_owned(),
                text(home),
                "--run".to_owned(),
                text(&dirs.run),
                "--assets".to_owned(),
                text(engine),
            ],
            socket: dirs.run.join(CONTROL_SOCKET),
        }
    }

    /// The run directory: where the socket is.
    #[must_use]
    pub fn run_dir(&self) -> PathBuf {
        self.socket
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    }

    /// The Docker socket's name beside the engine's: a link to it, since one accept loop serves both protocols.
    #[must_use]
    pub fn docker_link(&self) -> PathBuf {
        self.run_dir().join(DOCKER_SOCKET)
    }

    /// The job's property list, as launchd reads it.
    ///
    /// - `Sockets`: one entry, [`SOCKET_NAME`], a Unix stream socket at [`Job::socket`], mode 0600 (384): the
    ///   user's alone. launchd makes it when the job is bootstrapped and starts the daemon on a connection.
    /// - No `RunAtLoad` and no `KeepAlive`: nothing runs until something connects, and a daemon that exits idle
    ///   stays gone.
    /// - `ThrottleInterval` 1: launchd's default holds a job that exited back for 10 s, which a connection right
    ///   after an idle exit would wait out.
    /// - `AbandonProcessGroup`: launchd otherwise kills the job's process group when the daemon exits, and the
    ///   VM's helper must outlive the daemon (inferred from launchd's rule; the machine test checks it).
    /// - `ProcessType` `Background`: not an app the person is looking at.
    #[must_use]
    pub fn plist(&self) -> String {
        let mut arguments = format!(
            "\t\t<string>{}</string>\n",
            xml(&self.program.display().to_string())
        );
        for argument in &self.arguments {
            arguments.push_str(&format!("\t\t<string>{}</string>\n", xml(argument)));
        }
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n\
             <dict>\n\
             \t<key>Label</key>\n\
             \t<string>{label}</string>\n\
             \t<key>ProgramArguments</key>\n\
             \t<array>\n\
             {arguments}\
             \t</array>\n\
             \t<key>Sockets</key>\n\
             \t<dict>\n\
             \t\t<key>{SOCKET_NAME}</key>\n\
             \t\t<dict>\n\
             \t\t\t<key>SockPathName</key>\n\
             \t\t\t<string>{socket}</string>\n\
             \t\t\t<key>SockPathMode</key>\n\
             \t\t\t<integer>384</integer>\n\
             \t\t</dict>\n\
             \t</dict>\n\
             \t<key>ThrottleInterval</key>\n\
             \t<integer>1</integer>\n\
             \t<key>AbandonProcessGroup</key>\n\
             \t<true/>\n\
             \t<key>ProcessType</key>\n\
             \t<string>Background</string>\n\
             </dict>\n\
             </plist>\n",
            label = xml(&self.label),
            socket = xml(&self.socket.display().to_string()),
        )
    }
}

/// Text as XML character data.
fn xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

/// The listening sockets launchd holds for this job's [`SOCKET_NAME`] entry: what `--launchd` listens on. Only a
/// daemon launchd started as that job gets any.
///
/// # Errors
/// Not started by launchd, a job with no such entry, or not macOS; in words.
#[cfg(unix)]
pub fn listeners() -> Result<Vec<std::os::unix::net::UnixListener>, String> {
    #[cfg(target_os = "macos")]
    {
        let held = doze_os::launchd::activate_socket(SOCKET_NAME).map_err(|e| {
            format!(
                "--launchd: launchd holds no socket named {SOCKET_NAME} for this process ({e}): it must be \
                 started by launchd, as a job whose Sockets has that entry"
            )
        })?;
        if held.is_empty() {
            return Err(format!(
                "--launchd: launchd's {SOCKET_NAME} entry has no socket"
            ));
        }
        Ok(held
            .into_iter()
            .map(std::os::unix::net::UnixListener::from)
            .collect())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(
            "--launchd: launchd is macOS's (on Linux, systemd passes the socket: --inherit)"
                .to_owned(),
        )
    }
}
