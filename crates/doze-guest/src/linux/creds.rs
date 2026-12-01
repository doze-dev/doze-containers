//! The last stretch before `execve`: who the process is, what it may do, where it stands, and the program itself.

use std::ffi::CString;
use std::fs::File;
use std::io::Read as _;
use std::os::fd::BorrowedFd;

use doze_runspec::RunPlan;
use doze_runspec::{ExecUser, FileKind, Ulimit, env_value, look_path, resolve_user, with_home};
use rustix::fs::{FileType, Mode, OFlags, ResolveFlags, fstat, openat2, stat};
use rustix::io::Errno;
use rustix::process::{Resource, Rlimit, chdir, setrlimit, umask};
use rustix::thread::{
    CapabilitySet, CapabilitySets, capability_is_in_bounding_set, clear_ambient_capability_set,
    configure_capability_in_ambient_set, remove_capability_from_bounding_set, set_capabilities,
    set_keep_capabilities, set_no_new_privs, set_thread_groups, set_thread_res_gid,
    set_thread_res_uid,
};
use rustix::{fs::Gid, fs::Uid};

use crate::capmask::{CapMasks, masks, to_drop};
use crate::failure::ChildError;
use crate::linux::tree::{failed, refused};
use crate::plan::ChildConfig;
use crate::seccomp::cbpf::Insn;
use crate::seccomp::{Arch, Context, default_filter, kernel_version};
use crate::sys;

/// The most of `/etc/passwd` or `/etc/group` that is read.
const MOST: u64 = 4 << 20;

/// Reads a file of the image as bytes: a missing one is empty, and one that is not a regular file (a FIFO would
/// hang the start, a device could be endless) is passed over as missing.
fn image_file(root: BorrowedFd<'_>, relative: &str) -> Vec<u8> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let Ok(fd) = openat2(root, relative, flags, Mode::empty(), ResolveFlags::IN_ROOT) else {
        return Vec::new();
    };
    if !fstat(&fd).is_ok_and(|s| FileType::from_raw_mode(s.st_mode) == FileType::RegularFile) {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    let _ = File::from(fd).take(MOST).read_to_end(&mut bytes);
    bytes
}

fn probe(path: &str) -> FileKind {
    match stat(path) {
        Err(_) => FileKind::Missing,
        Ok(s) if FileType::from_raw_mode(s.st_mode) == FileType::Directory => FileKind::Directory,
        Ok(s) if s.st_mode & 0o111 != 0 => FileKind::Executable,
        Ok(_) => FileKind::NotExecutable,
    }
}

fn resource(limit: &Ulimit) -> Option<Resource> {
    Some(match limit.resource()? {
        0 => Resource::Cpu,
        1 => Resource::Fsize,
        2 => Resource::Data,
        3 => Resource::Stack,
        4 => Resource::Core,
        5 => Resource::Rss,
        6 => Resource::Nproc,
        7 => Resource::Nofile,
        8 => Resource::Memlock,
        10 => Resource::Locks,
        11 => Resource::Sigpending,
        12 => Resource::Msgqueue,
        13 => Resource::Nice,
        14 => Resource::Rtprio,
        15 => Resource::Rttime,
        _ => return None,
    })
}

/// The open-file limit the agent was started with: what a container's process has unless its plan says otherwise.
static STARTED_WITH: std::sync::OnceLock<Rlimit> = std::sync::OnceLock::new();

/// Lets the agent itself hold many descriptors: the kernel gives process 1 1,024, and every connection the agent
/// carries for a published port holds two. Containers are put back to the limit it started with.
pub(crate) fn raise_own_descriptors() {
    let started = rustix::process::getrlimit(Resource::Nofile);
    if STARTED_WITH.set(started).is_ok() {
        let many = Rlimit {
            current: Some(1 << 20),
            maximum: Some(1 << 20),
        };
        if let Err(e) = setrlimit(Resource::Nofile, many) {
            crate::linux::log(&format!("cannot raise the agent's open-file limit: {e}"));
        }
    }
}

fn limits(limits: &[Ulimit]) -> Result<(), ChildError> {
    if let Some(started) = STARTED_WITH.get() {
        setrlimit(Resource::Nofile, *started)
            .map_err(|e| refused("setting the open-file limit back", e))?;
    }
    for limit in limits {
        let what = format!("setting ulimit {}", limit.name);
        let resource = resource(limit).ok_or_else(|| ChildError::other(&what, "no such limit"))?;
        let value = |n: i64| u64::try_from(n).ok();
        let new = Rlimit {
            current: value(limit.soft),
            maximum: value(limit.hard),
        };
        setrlimit(resource, new).map_err(|e| refused(&what, e))?;
    }
    Ok(())
}

fn one(bit: u32) -> CapabilitySet {
    CapabilitySet::from_bits_retain(1u64.checked_shl(bit).unwrap_or(0))
}

/// The highest capability this kernel has: the last one `PR_CAPBSET_READ` knows.
fn last_capability() -> u32 {
    (0..64)
        .take_while(|bit| capability_is_in_bounding_set(one(*bit)).is_ok())
        .last()
        .unwrap_or(0)
}

/// Becomes the user, with exactly the plan's five capability sets.
///
/// The order is runc's: the bounding set is cut while the process can still cut it; the ids change with
/// keep-caps on, so the permitted set survives leaving uid 0; then the three sets are set exactly, and the
/// ambient set last, since a capability can only be raised there once it is permitted and inheritable.
fn become_user(user: &ExecUser, caps: CapMasks) -> Result<(), ChildError> {
    for bit in to_drop(caps.bounding, last_capability()) {
        match remove_capability_from_bounding_set(one(bit)) {
            Ok(()) | Err(Errno::INVAL) => {}
            Err(e) => return Err(refused("dropping a bounding capability", e)),
        }
    }
    set_keep_capabilities(true).map_err(|e| refused("keeping capabilities", e))?;
    let groups: Vec<Gid> = user
        .additional_gids
        .iter()
        .map(|gid| Gid::from_raw(*gid))
        .collect();
    set_thread_groups(&groups).map_err(|e| refused("setgroups", e))?;
    let gid = Gid::from_raw(user.gid);
    set_thread_res_gid(gid, gid, gid).map_err(|e| refused("setgid", e))?;
    let uid = Uid::from_raw(user.uid);
    set_thread_res_uid(uid, uid, uid).map_err(|e| refused("setuid", e))?;
    set_keep_capabilities(false).map_err(|e| refused("keeping capabilities", e))?;
    let sets = CapabilitySets {
        effective: CapabilitySet::from_bits_retain(caps.effective),
        permitted: CapabilitySet::from_bits_retain(caps.permitted),
        inheritable: CapabilitySet::from_bits_retain(caps.inheritable),
    };
    set_capabilities(None, sets).map_err(|e| refused("setting capabilities", e))?;
    clear_ambient_capability_set().map_err(|e| refused("clearing ambient capabilities", e))?;
    for bit in (0..64).filter(|bit| caps.ambient & (1u64 << bit) != 0) {
        configure_capability_in_ambient_set(one(bit), true)
            .map_err(|e| refused("raising an ambient capability", e))?;
    }
    Ok(())
}

/// Docker's default system-call filter for this container, as bytes for `seccomp(2)`; `None` for a container
/// that is privileged or asked for `seccomp=unconfined`.
fn system_call_filter(plan: &RunPlan) -> Result<Option<Vec<u8>>, ChildError> {
    if !plan.seccomp_confined() {
        return Ok(None);
    }
    let what = "building the seccomp filter";
    let uname = rustix::system::uname();
    // The kernel's architecture, not this binary's (`Arch::of_machine` says why).
    let arch = Arch::of_machine(&uname.machine().to_string_lossy())
        .or_else(Arch::host)
        .ok_or_else(|| ChildError::other(what, "no profile for this architecture"))?;
    let release = uname.release().to_string_lossy().into_owned();
    let context = Context {
        arch,
        capabilities: plan
            .capabilities
            .iter()
            .map(|cap| cap.name().to_owned())
            .collect(),
        kernel: kernel_version(&release),
    };
    let filter = default_filter(&context).map_err(|why| ChildError::other(what, why))?;
    Ok(Some(filter.into_iter().flat_map(Insn::bytes).collect()))
}

fn c_strings(what: &str, texts: &[String]) -> Result<Vec<CString>, ChildError> {
    texts
        .iter()
        .map(|text| {
            CString::new(text.as_str()).map_err(|_| ChildError::other(what, "a NUL byte in it"))
        })
        .collect()
}

/// Everything from the user lookup to `execve`. Returns only with what went wrong.
///
/// `root` is the container's root, which is this process's root by now.
pub(crate) fn run(config: &ChildConfig, root: BorrowedFd<'_>) -> ChildError {
    match prepare(config, root) {
        Ok((path, argv, env)) => {
            let args: Vec<&std::ffi::CStr> = argv.iter().map(CString::as_c_str).collect();
            let vars: Vec<&std::ffi::CStr> = env.iter().map(CString::as_c_str).collect();
            let error = sys::exec(&path, &args, &vars);
            ChildError::exec(&path.to_string_lossy(), error.raw_os_error().unwrap_or(0))
        }
        Err(error) => error,
    }
}

type Program = (CString, Vec<CString>, Vec<CString>);

fn prepare(config: &ChildConfig, root: BorrowedFd<'_>) -> Result<Program, ChildError> {
    let (spec, plan) = (&config.plan.process, &config.plan);
    let (passwd, group) = match plan.user {
        Some(_) => (Vec::new(), Vec::new()),
        None => (
            image_file(root, "etc/passwd"),
            image_file(root, "etc/group"),
        ),
    };
    // The host resolved the user if it could read the image's files; otherwise it is resolved here, by the same
    // function, from the files as this container sees them.
    let user = match &plan.user {
        Some(user) => user.clone(),
        None => resolve_user(&spec.user, &passwd, &group, &plan.group_add)
            .map_err(|e| ChildError::from_runspec("user", &e))?,
    };
    let env = with_home(spec.env.clone(), &user.home);
    let argv = spec.exec_argv();
    let cwd = spec.working_dir.as_str();
    let name = argv.first().map_or("", String::as_str);
    let path = look_path(name, env_value(&env, "PATH"), cwd, probe)
        .map_err(|e| ChildError::from_runspec("exec", &e))?;
    limits(&plan.ulimits)?;
    if spec.tty {
        // The terminal belongs to the user, as a login's does; a failure only means it stays root's.
        let _ = rustix::fs::fchown(rustix::stdio::stdin(), Some(Uid::from_raw(user.uid)), None);
    }
    umask(Mode::from_raw_mode(0o022));
    let filter = system_call_filter(plan)?;
    if spec.security.no_new_privileges {
        set_no_new_privs(true).map_err(|e| refused("no_new_privs", e))?;
    } else if let Some(filter) = &filter {
        // Without no_new_privs only a process with CAP_SYS_ADMIN may install a filter, so it goes in now,
        // before the capabilities are cut, as runc does. Everything from here to execve passes the filter
        // (the unit tests check that list against the profile).
        sys::seccomp_filter(filter).map_err(|e| failed("installing the seccomp filter", &e))?;
    }
    let sets = plan.capability_sets(user.uid);
    become_user(&user, masks(&sets))?;
    if let (true, Some(filter)) = (spec.security.no_new_privileges, &filter) {
        // With no_new_privs the filter goes in last, when the process has nothing left to give up.
        sys::seccomp_filter(filter).map_err(|e| failed("installing the seccomp filter", &e))?;
    }
    chdir(cwd).map_err(|e| refused(format!("chdir to cwd ({cwd:?}) set in config.json"), e))?;
    sys::block_signals(false).map_err(|e| failed("unblocking signals", &e))?;
    sys::default_sigpipe();
    let path =
        CString::new(path).map_err(|_| ChildError::other("exec", "a NUL byte in the path"))?;
    Ok((path, c_strings("argv", &argv)?, c_strings("env", &env)?))
}

/// The root of this process as a descriptor, for [`run`] after joining a container.
pub(crate) fn current_root() -> Result<std::os::fd::OwnedFd, ChildError> {
    File::open("/")
        .map(Into::into)
        .map_err(|e| failed("opening the root", &e))
}
