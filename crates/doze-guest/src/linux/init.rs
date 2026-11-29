//! `/sbin/docker-init -- program args`: the small init of a container that asked for one.
//!
//! It is this same binary, bound into the container read-only. As the container's process 1 it starts the
//! program, passes every signal it gets on to it, reaps whatever is orphaned onto it, and ends as the program
//! ended. It holds no privilege the program does not: it runs after the user and capabilities are set.

use std::ffi::CString;
use std::process::ExitCode;

use doze_runspec::{FileKind, look_path};
use rustix::process::{WaitOptions, wait};

use crate::sys;

fn probe(path: &str) -> FileKind {
    match std::fs::metadata(path) {
        Err(_) => FileKind::Missing,
        Ok(meta) if meta.is_dir() => FileKind::Directory,
        Ok(meta) if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0 => {
            FileKind::Executable
        }
        Ok(_) => FileKind::NotExecutable,
    }
}

/// Executes the program; returns only with the exit code for a failure to.
pub(crate) fn exec(args: &[String]) -> u8 {
    let name = args.first().map_or("", String::as_str);
    let cwd = std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_else(|_| "/".to_owned());
    let path = match look_path(name, std::env::var("PATH").ok().as_deref(), &cwd, probe) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("docker-init: {error}");
            return if let doze_runspec::Error::Exec { exit_code, .. } = error {
                exit_code
            } else {
                127
            };
        }
    };
    let own = |text: &str| CString::new(text).unwrap_or_default();
    let argv: Vec<CString> = args.iter().map(|a| own(a)).collect();
    let env: Vec<CString> = std::env::vars()
        .map(|(k, v)| own(&format!("{k}={v}")))
        .collect();
    let argv: Vec<&std::ffi::CStr> = argv.iter().map(CString::as_c_str).collect();
    let env: Vec<&std::ffi::CStr> = env.iter().map(CString::as_c_str).collect();
    let error = sys::exec(&own(&path), &argv, &env);
    eprintln!("docker-init: exec {path} failed: {error}");
    126
}

/// Reaps every child that has ended; gives the program's exit code if it was among them.
fn reap(program: u32) -> Option<i32> {
    let mut ended = None;
    while let Ok(Some((pid, status))) = wait(WaitOptions::NOHANG) {
        if pid.as_raw_nonzero().get().unsigned_abs() == program {
            ended = status
                .exit_status()
                .or_else(|| status.terminating_signal().map(|s| 128 + s));
        }
    }
    ended
}

pub(crate) fn main(args: &[String]) -> ExitCode {
    if args.is_empty() {
        eprintln!("docker-init: no program given");
        return ExitCode::from(64);
    }
    if sys::block_signals(true).is_err() {
        return ExitCode::from(125);
    }
    let program = match sys::fork() {
        Ok(Some(child)) => child,
        Ok(None) => {
            let _ = sys::block_signals(false);
            return ExitCode::from(exec(args));
        }
        Err(error) => {
            eprintln!("docker-init: fork: {error}");
            return ExitCode::from(125);
        }
    };
    loop {
        match sys::wait_signal() {
            Ok(libc::SIGCHLD) => {
                if let Some(code) = reap(program) {
                    return ExitCode::from(u8::try_from(code & 0xff).unwrap_or(255));
                }
            }
            Ok(signal) => drop(sys::kill(program, signal)),
            Err(_) => {}
        }
    }
}
