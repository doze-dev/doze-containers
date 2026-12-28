//! The daemon itself (Unix only).

use std::os::unix::net::UnixListener;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use doze_containers::config::Config;
use doze_containers::engine::Engine;

mod args;
mod checks;

use args::{config, option};
use checks::{check_assets, data_filesystem, preflight};
use doze_containers::vmm::{Helper, Vmm};
use doze_fs::fs::RealFs;

/// Whether this daemon runs on a Linux host, with no VM.
const HOSTED: bool = cfg!(target_os = "linux");

/// Who holds the daemon's listening socket.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    /// The daemon binds its own two names in the run directory, and removes them when it exits.
    ByMe,
    /// A supervisor passed one as standard input (`--inherit`: systemd, inetd-style).
    Inherited,
    /// launchd holds it under the job's `Sockets` entry (`--launchd`).
    ByLaunchd,
}

impl Held {
    fn of(args: &[String]) -> Self {
        if args.iter().any(|a| a == "--launchd") {
            Self::ByLaunchd
        } else if args.iter().any(|a| a == "--inherit") {
            Self::Inherited
        } else {
            Self::ByMe
        }
    }
}

fn bound(config: &Config, inherit: bool, group: Option<u32>) -> std::io::Result<Vec<UnixListener>> {
    if inherit {
        // The listening socket is this process's standard input, as inetd-style activation passes it.
        let held = std::os::fd::AsFd::as_fd(&std::io::stdin()).try_clone_to_owned()?;
        return Ok(vec![UnixListener::from(held)]);
    }
    let mut all = Vec::new();
    for path in [config.control_socket(), config.docker_socket()] {
        let _ = std::fs::remove_file(&path);
        all.push(UnixListener::bind(&path)?);
        if let Some(gid) = group {
            std::os::unix::fs::chown(&path, None, Some(gid))?;
            std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o660))?;
        }
    }
    Ok(all)
}

/// The most descriptors the daemon asks for: what macOS lets any process have (`OPEN_MAX`).
const DESCRIPTORS: u64 = 10_240;

/// A group's number from `/etc/group`.
fn group_id(name: &str) -> Result<u32, String> {
    std::fs::read_to_string("/etc/group")
        .unwrap_or_default()
        .lines()
        .find_map(|line| {
            let mut parts = line.split(':');
            (parts.next() == Some(name)).then(|| parts.nth(1)?.parse().ok())?
        })
        .ok_or_else(|| format!("--socket-group {name}: no such group"))
}

/// Raises this process's limit of open descriptors as far as it is allowed, to at most [`DESCRIPTORS`]: launchd starts a
/// program with 256, and each connection to a container takes two or more.
fn raise_descriptor_limit() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let limit = getrlimit(Resource::Nofile);
    let most = limit.maximum.map_or(DESCRIPTORS, |m| m.min(DESCRIPTORS));
    if limit.current.is_some_and(|now| now < most) {
        let raised = Rlimit {
            current: Some(most),
            maximum: limit.maximum,
        };
        if let Err(why) = setrlimit(Resource::Nofile, raised) {
            eprintln!(
                "doze-containerd: the limit of open descriptors stays {:?}: {why}",
                limit.current
            );
        }
    }
}

/// Takes up what the daemon before this one left, on a thread of its own; requests wait for it
/// (`Engine::hold_until_resumed`).
fn resume_in_background(engine: &Arc<Engine<RealFs>>) -> Result<(), String> {
    let resuming = Arc::clone(engine);
    std::thread::Builder::new()
        .name("resume".into())
        .stack_size(512 * 1024)
        .spawn(move || resuming.resume())
        .map(drop)
        .map_err(|e| e.to_string())
}

fn run(args: &[String]) -> Result<(), String> {
    let config = config(args)?;
    let held = Held::of(args);
    // launchd's socket first: a daemon that launchd did not start says so before it makes or opens anything.
    let from_launchd = match held {
        Held::ByLaunchd => Some(doze_containers::launchd::listeners()?),
        Held::Inherited | Held::ByMe => None,
    };
    // Before anything is written in them.
    doze_containers::private::settle(&config, &said)
        .map_err(|e| format!("the engine's folders cannot be made: {e}"))?;
    // One daemon per run directory: the lock goes with the process.
    let lock = std::fs::File::create(config.run.join(doze_containers_client::dirs::DAEMON_LOCK))
        .map_err(|e| e.to_string())?;
    // A daemon that is on its way out (idle) may still hold it for a moment: wait for that one, not for ever.
    let mut tries = 0;
    while lock.try_lock().is_err() {
        tries += 1;
        if tries > 400 {
            return Err(format!("another daemon holds {}", config.run.display()));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    check_assets(&config)?;
    data_filesystem(&config)?;
    // Before anything opens the data: a newer engine's data is refused, not misread (one step back is kept).
    doze_containers::dataformat::check(&config.data)?;
    let vmm: Arc<dyn Vmm> = if HOSTED {
        let method = preflight(&config)?;
        Arc::new(doze_containers::hostagent::HostAgent::new(&config, method))
    } else {
        Arc::new(Helper::new(&config))
    };
    let transport = Box::new(doze_containers::transport::Https::new());
    let engine = Engine::open(config.clone(), RealFs, vmm, transport)
        .map_err(|e| format!("cannot open the state: {e}"))?;
    engine.set_wire(Box::new(wire()));
    engine.hold_until_resumed();
    let group = option(args, "--socket-group")
        .map(|g| group_id(&g))
        .transpose()?;
    let listeners = match from_launchd {
        Some(held) => held,
        None => bound(&config, held == Held::Inherited, group)
            .map_err(|e| format!("cannot listen: {e}"))?,
    };
    for listener in listeners {
        let engine = Arc::clone(&engine);
        std::thread::Builder::new()
            .name("accept".into())
            .stack_size(128 * 1024)
            .spawn(move || doze_containers::serve::accept(&engine, &listener))
            .map_err(|e| e.to_string())?;
    }
    resume_in_background(&engine)?;
    // SIGTERM and SIGINT: stop taking clients, leave a warm VM its deadline, exit cleanly.
    let asked_to_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // The main thread sleeps on `bell` until one of these rings it (a byte from the signal handler, or from
    // `engine.stop` with `exit`) or the idle exit may be due: no polling while the daemon is idle.
    let (bell, ringer) = std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
    for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        signal_hook::flag::register(signal, Arc::clone(&asked_to_stop))
            .map_err(|e| e.to_string())?;
        let ring = ringer.try_clone().map_err(|e| e.to_string())?;
        signal_hook::low_level::pipe::register(signal, ring).map_err(|e| e.to_string())?;
    }
    ringer.set_nonblocking(true).map_err(|e| e.to_string())?;
    engine.set_exit_waker(Box::new(move || {
        let _ = std::io::Write::write(&mut &ringer, b"x");
    }));
    // Names a supervisor holds are the supervisor's to remove.
    until_the_end(&engine, &config, held != Held::ByMe, &asked_to_stop, &bell);
    Ok(())
}

/// Serves until a signal, `engine.stop` with `exit`, or the idle exit; then leaves a warm VM its deadline.
fn until_the_end(
    engine: &Arc<Engine<RealFs>>,
    config: &Config,
    inherit: bool,
    asked_to_stop: &std::sync::atomic::AtomicBool,
    bell: &std::os::unix::net::UnixStream,
) {
    loop {
        // Woken by a signal, by `engine.stop` with `exit`, or when the idle exit may be due (once per idle time
        // while something is in use); with no idle exit only by the first two. No polling: a look every 100 ms cost an
        // idle daemon about ten wakeups a second.
        let _ = bell.set_read_timeout(engine.idle_exit_in());
        let _ = std::io::Read::read(&mut &*bell, &mut [0u8; 64]);
        if asked_to_stop.load(std::sync::atomic::Ordering::Relaxed) {
            if !inherit {
                let _ = std::fs::remove_file(config.control_socket());
                let _ = std::fs::remove_file(config.docker_socket());
            }
            engine.hand_over().into_iter().for_each(said);
            return;
        }
        if engine.exit_asked() {
            // `engine.stop` with `exit` (`doze containers stop`): the VM is stopped; the names go, the client that
            // asked has its answer, and whoever else is connected (an app's event stream) is not waited for long.
            if !inherit {
                let _ = std::fs::remove_file(config.control_socket());
                let _ = std::fs::remove_file(config.docker_socket());
            }
            for _ in 0..40 {
                if !engine.in_use() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            engine.hand_over().into_iter().for_each(said);
            eprintln!("doze-containerd: stopped by engine.stop, exiting");
            return;
        }
        if engine.may_exit() {
            // The names go first, so that whoever comes next finds nothing and starts a daemon of its own; then
            // anyone who connected in that instant is served to the end.
            if !inherit {
                let _ = std::fs::remove_file(config.control_socket());
                let _ = std::fs::remove_file(config.docker_socket());
            }
            std::thread::sleep(Duration::from_millis(50));
            while engine.in_use() {
                std::thread::sleep(Duration::from_millis(50));
            }
            engine.hand_over().into_iter().for_each(said);
            return;
        }
    }
}

/// `--doctor [--json]`: the host's checks as JSON on standard output (`host::doctor`); exit 0 when every required
/// one passes, 1 otherwise. Starts nothing.
fn doctor(args: &[String]) -> ExitCode {
    match config(args) {
        Ok(config) => {
            let report = doze_containers::host::doctor::report(&config);
            println!("{report}");
            if report.get("ok") == Some(&serde_json::Value::Bool(true)) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(why) => {
            eprintln!("doze-containerd: {why}");
            ExitCode::from(2)
        }
    }
}

fn said(line: String) {
    eprintln!("doze-containerd: {line}");
}

/// The daemon's standard error becomes its log (`--log`, or the home's), before anything is said.
fn start_log(args: &[String]) {
    let Some(path) = args::log_file(args) else {
        return;
    };
    // Said once the log is there to say it in.
    let of_folder = std::cell::RefCell::new(Vec::new());
    if args::log_is_the_homes(args) {
        let keep = |line| of_folder.borrow_mut().push(line);
        let _ = doze_containers::private::settle_log(&path, &keep);
    }
    let started = args::log_bytes(args)
        .map_err(std::io::Error::other)
        .and_then(|bytes| doze_containers::daemonlog::start(&path, bytes));
    match started {
        Ok(()) => of_folder.into_inner().into_iter().for_each(said),
        Err(e) => eprintln!(
            "doze-containerd: the log {} cannot be kept ({e}); this standard error is",
            path.display()
        ),
    }
}

/// `--version`: what this program is, on standard output: its version (the one its hello and `engine.status` give,
/// and its asset set's manifest names as `engine`), then the two protocols it speaks. Starts nothing and reads no
/// directory, so an installer or a release check can ask a program it has only just unpacked.
fn version() -> ExitCode {
    println!("doze-containerd {}", env!("CARGO_PKG_VERSION"));
    println!(
        "control protocol {}, guest protocol {}, data format {}",
        doze_containers_proto::CONTROL_PROTO,
        doze_containers_proto::GUEST_PROTO,
        doze_containers::dataformat::DATA_FORMAT
    );
    ExitCode::SUCCESS
}

/// The way out to registries. On macOS the trust store is read by a child (`transport::roots`): reading it in the
/// daemon left about 5 MB of the Security framework's freed pages in the daemon's footprint for good.
fn wire() -> doze_containers::transport::Https {
    match std::env::current_exe() {
        Ok(me) if !HOSTED => doze_containers::transport::Https::with_roots_from(me),
        _ => doze_containers::transport::Https::new(),
    }
}

pub(crate) fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        return version();
    }
    if args.iter().any(|a| a == "--doctor") {
        return doctor(&args);
    }
    if args.iter().any(|a| a == "--print-launchd-job") {
        return args::print_launchd_job(&args);
    }
    if args
        .iter()
        .any(|a| a == doze_containers::transport::roots::FLAG)
    {
        return match doze_containers::transport::roots::print(&mut std::io::stdout().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    start_log(&args);
    raise_descriptor_limit();
    eprintln!(
        "doze-containerd {}: starting, pid {}",
        env!("CARGO_PKG_VERSION"),
        std::process::id()
    );
    if let Some(home) = args::home_dirs(&args).filter(|d| d.run_fell_back)
        && option(&args, "--run").is_none()
        && std::env::var_os("DOZE_CONTAINERS_RUN").is_none()
    {
        eprintln!(
            "doze-containerd: the run directory is {}: the one under the home would make a socket path longer \
             than {} bytes",
            home.run.display(),
            doze_containers_client::dirs::MAX_SOCKET_PATH
        );
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("doze-containerd: {why}");
            ExitCode::FAILURE
        }
    }
}
