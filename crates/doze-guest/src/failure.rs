//! How a failure before `execve` travels from the child to the engine, and how it is worded.
//!
//! The child writes one [`ChildError`] as JSON to a pipe whose other end the agent reads; the pipe closes by
//! itself when `execve` works (it is close-on-exec), so an empty read means "started". The agent never guesses a
//! failure from an exit status. The wording for the two failures users meet (no such program, no permission) is
//! Docker's, with its exit codes 127 and 126.

use doze_containers_proto::{ErrorCode, Fault};
use serde::{Deserialize, Serialize};

/// What went wrong in the child before the program ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildError {
    /// The step that failed, for the log (`mount proc`, `pivot_root`, `exec`).
    pub step: String,
    /// The message for the user.
    pub message: String,
    /// The exit code `docker run` would report: 127 not found, 126 cannot run, 125 anything else.
    pub exit_code: u8,
}

/// `ENOENT`
pub const ENOENT: i32 = 2;
/// `ENOEXEC`
pub const ENOEXEC: i32 = 8;
/// `EACCES`
pub const EACCES: i32 = 13;
/// `ENOTDIR`
pub const ENOTDIR: i32 = 20;
/// `EISDIR`
pub const EISDIR: i32 = 21;
/// `EPERM`
pub const EPERM: i32 = 1;

/// The words Go (and so Docker) prints for the errors a start can meet; others get their number.
#[must_use]
pub fn errno_text(errno: i32) -> String {
    match errno {
        EPERM => "operation not permitted".to_owned(),
        ENOENT => "no such file or directory".to_owned(),
        ENOEXEC => "exec format error".to_owned(),
        EACCES => "permission denied".to_owned(),
        ENOTDIR => "not a directory".to_owned(),
        EISDIR => "is a directory".to_owned(),
        16 => "device or resource busy".to_owned(),
        22 => "invalid argument".to_owned(),
        28 => "no space left on device".to_owned(),
        30 => "read-only file system".to_owned(),
        40 => "too many levels of symbolic links".to_owned(),
        other => format!("errno {other}"),
    }
}

impl ChildError {
    /// A setup step the kernel refused.
    #[must_use]
    pub fn step(step: &str, errno: i32) -> Self {
        Self {
            step: step.to_owned(),
            message: format!("{step}: {}", errno_text(errno)),
            exit_code: 125,
        }
    }

    /// A setup step that failed for a reason that is not a kernel error.
    #[must_use]
    pub fn other(step: &str, why: impl std::fmt::Display) -> Self {
        Self {
            step: step.to_owned(),
            message: format!("{step}: {why}"),
            exit_code: 125,
        }
    }

    /// `doze-runspec`'s verdict on the program or the user, in Docker's wording already.
    #[must_use]
    pub fn from_runspec(step: &str, error: &doze_runspec::Error) -> Self {
        let exit_code = match error {
            doze_runspec::Error::Exec { exit_code, .. } => *exit_code,
            _ => 125,
        };
        Self {
            step: step.to_owned(),
            message: error.to_string(),
            exit_code,
        }
    }

    /// `execve` itself failed for `path`.
    #[must_use]
    pub fn exec(path: &str, errno: i32) -> Self {
        let exit_code = match errno {
            ENOENT | ENOTDIR => 127,
            _ => 126,
        };
        Self {
            step: "exec".to_owned(),
            message: format!("exec: {path:?}: {}", errno_text(errno)),
            exit_code,
        }
    }

    /// The fault the engine gets, with the exit code Docker would report.
    #[must_use]
    pub fn fault(&self) -> Fault {
        let code = match self.exit_code {
            127 => ErrorCode::NotFound,
            126 => ErrorCode::Invalid,
            _ => ErrorCode::Host,
        };
        let message = format!("unable to start container process: {}", self.message);
        Fault::new(code, message).with_exit_code(self.exit_code)
    }
}

/// Reads what came down the error pipe: nothing is success, a [`ChildError`] is that failure, and anything else
/// (the child died mid-write) is a failure that says so.
///
/// # Errors
/// The child's failure, as the fault for the engine.
pub fn verdict(pipe: &[u8]) -> Result<(), Fault> {
    if pipe.is_empty() {
        return Ok(());
    }
    match serde_json::from_slice::<ChildError>(pipe) {
        Ok(error) => Err(error.fault()),
        Err(_) => {
            Err(ChildError::other("start", "the child ended while reporting a failure").fault())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doze_runspec::{FileKind, look_path};

    #[test]
    fn a_missing_program_reads_as_dockers_and_is_127() {
        let error =
            look_path("nosuch", Some("/usr/bin:/bin"), "/", |_| FileKind::Missing).unwrap_err();
        let child = ChildError::from_runspec("exec", &error);
        assert_eq!(child.exit_code, 127);
        let fault = child.fault();
        assert_eq!(
            fault.message,
            "unable to start container process: exec: \"nosuch\": executable file not found in $PATH"
        );
        assert_eq!(fault.exit_code, Some(127));
        assert_eq!(fault.code, ErrorCode::NotFound);
    }

    #[test]
    fn a_file_without_the_execute_bit_is_126() {
        let error = look_path("/etc/passwd", None, "/", |_| FileKind::NotExecutable).unwrap_err();
        let fault = ChildError::from_runspec("exec", &error).fault();
        assert_eq!(
            fault.message,
            "unable to start container process: exec: \"/etc/passwd\": permission denied"
        );
        assert_eq!(fault.exit_code, Some(126));
        assert_eq!(ChildError::exec("/bin/x", EACCES).exit_code, 126);
        assert_eq!(
            ChildError::exec("/bin/x", ENOEXEC).message,
            "exec: \"/bin/x\": exec format error"
        );
        assert_eq!(ChildError::exec("/bin/x", ENOENT).exit_code, 127);
    }

    #[test]
    fn the_pipe_says_started_failed_or_broken() {
        assert!(verdict(b"").is_ok());
        let error = ChildError::step("pivot_root", 22);
        let fault = verdict(&serde_json::to_vec(&error).unwrap()).unwrap_err();
        assert_eq!(
            fault.message,
            "unable to start container process: pivot_root: invalid argument"
        );
        assert_eq!(fault.code, ErrorCode::Host);
        assert_eq!(fault.exit_code, Some(125));
        let broken = verdict(b"{\"step\":\"mo").unwrap_err();
        assert!(broken.message.contains("ended while reporting"));
        let user = doze_runspec::resolve_user("bob", b"", b"", &[]).unwrap_err();
        assert_eq!(
            ChildError::from_runspec("user", &user).message,
            "unable to find user bob: no matching entries in passwd file"
        );
    }
}
