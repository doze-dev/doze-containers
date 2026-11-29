//! `doze-guest --seccomp-witness KIND -- program args`: runs a program under a system-call filter made to
//! answer one question, for the VM test `rosetta`. It is this same binary, so a container that asked for an
//! init has it at `/sbin/docker-init`.
//!
//! - `arch`: the filter of `seccomp::witness`, which refuses `mkdir(2)` with a different error under each
//!   architecture's numbering. What `mkdir` then prints is the architecture the kernel saw.
//! - `amd64-profile`: Docker's default profile compiled for x86-64. On an arm64 kernel it must kill the first
//!   system call made after it is installed, whoever makes it.
//!
//! It gives the caller nothing it did not have: a process may always narrow its own system calls once it has
//! set `no_new_privs`, which this does first.

use std::process::ExitCode;

use rustix::thread::set_no_new_privs;

use crate::seccomp::cbpf::Insn;
use crate::seccomp::{Arch, Context, default_filter, kernel_version, witness};
use crate::sys;

fn filter(kind: &str) -> Result<Vec<Insn>, String> {
    match kind {
        "arch" => Ok(witness::filter(&witness::mkdir_marks())),
        "amd64-profile" => {
            let release = rustix::system::uname()
                .release()
                .to_string_lossy()
                .into_owned();
            default_filter(&Context {
                arch: Arch::X86_64,
                capabilities: Vec::new(),
                kernel: kernel_version(&release),
            })
        }
        other => Err(format!("no witness called {other:?}")),
    }
}

pub(crate) fn main(args: &[String]) -> ExitCode {
    let (Some(kind), Some("--"), Some(program)) = (
        args.first(),
        args.get(1).map(String::as_str),
        args.get(2..).filter(|program| !program.is_empty()),
    ) else {
        eprintln!("usage: doze-guest --seccomp-witness arch|amd64-profile -- program [args]");
        return ExitCode::from(64);
    };
    let installed = filter(kind).and_then(|filter| {
        let bytes: Vec<u8> = filter.into_iter().flat_map(Insn::bytes).collect();
        set_no_new_privs(true).map_err(|e| format!("no_new_privs: {e}"))?;
        sys::seccomp_filter(&bytes).map_err(|e| format!("installing the filter: {e}"))
    });
    if let Err(why) = installed {
        eprintln!("seccomp-witness: {why}");
        return ExitCode::from(125);
    }
    ExitCode::from(super::init::exec(program))
}
