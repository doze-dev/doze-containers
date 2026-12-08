//! The engine as a per-user launchd job on macOS: launchd holds the engine's socket and starts `doze-containersd`
//! on the first connection, and the daemon may exit when idle.
//!
//! The job itself (its label, socket name, plist) is defined once, in doze's SDK (`doze_containers_client::launchd`),
//! and installed by the installer both front doors share (`doze-containers-cli`: `dzc install`, `doze containers
//! install`), so the job one writes is the job the other reads. What is the engine's is the one call into launchd:
//! taking the socket it holds, [`listeners`], which only a daemon launchd started can make
//! (`docs/port/containers/PACKAGING.md`, section 4).

pub use doze_containers_client::launchd::{
    DAEMON, Job, LABEL, SOCKET_NAME, agent_file, domain, label_for,
};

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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A test process is not a launchd job: asking for the socket is refused, in words. (Nothing is loaded or
    /// changed by asking.)
    #[cfg(unix)]
    #[test]
    fn a_process_launchd_did_not_start_is_told_so() {
        let refused = listeners().unwrap_err();
        assert!(refused.starts_with("--launchd: "), "{refused}");
        if cfg!(target_os = "macos") {
            assert!(refused.contains("must be started by launchd"), "{refused}");
        } else {
            assert!(refused.contains("--inherit"), "{refused}");
        }
    }

    /// The names the daemon answers to are the SDK's, which the installer writes.
    #[test]
    fn the_job_is_the_sdks() {
        assert_eq!(LABEL, "dev.doze.containers");
        assert_eq!(SOCKET_NAME, "Listener");
        assert_eq!(DAEMON, "doze-containersd");
    }
}
