//! `doze-containersd`: the Doze Containers engine daemon.
//!
//! ```text
//! doze-containersd --data DIR --run DIR --assets DIR [--memory MB] [--cpus N] [--warm-secs N] [--pull-workers N] [--stream-min-mb N] [--heartbeat-ms N] [--balloon-continuous]
//!                  [--idle-exit-secs N|never] [--sleep-heavy-secs N|never] [--no-net] [--inherit] [--socket-group NAME]
//! ```
//!
//! On Linux there is no VM: the agent runs on the host's kernel (`hostagent`), the daemon must be root, and it
//! refuses to start on a host that lacks a kernel feature it needs, naming each (`host::checks`). The directories
//! default to `/var/lib/doze-containers`, `/run/doze-containers` and the daemon's own directory (where
//! `doze-guest` is). `--socket-group` gives that group the sockets (mode 660), as Docker's `docker` group.
//!
//! It listens on `RUN/engine.sock` (the control protocol) and `RUN/docker.sock` (the Docker Engine API); each
//! speaks both. With `--inherit` its standard input is a listening socket some supervisor held for it (launchd's
//! or systemd's inetd-style activation) and it binds nothing. It exits by itself when nobody is connected,
//! nothing runs and nothing is being pulled for `--idle-exit-secs` (30 by default), leaving a warm VM its
//! deadline; whatever connects next starts it again.
#![allow(clippy::print_stderr)] // WHY: a daemon's own failures go to its standard error, which its starter keeps

use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use doze_containers::config::Config;
use doze_containers::engine::Engine;
use doze_containers::vmm::{Helper, Vmm};
use doze_fs::fs::RealFs;

/// Whether this daemon runs on a Linux host, with no VM.
const HOSTED: bool = cfg!(target_os = "linux");

fn option(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|at| args.get(at + 1))
        .cloned()
}

/// The three directories and the configuration over them: the VM's defaults on macOS, the host's on Linux.
fn base_config(args: &[String]) -> Result<Config, String> {
    let defaults = doze_containers::host::default_dirs();
    let dir = |flag: &str, env: &str, default: &PathBuf| {
        option(args, flag)
            .or_else(|| std::env::var(env).ok())
            .map(PathBuf::from)
            .or_else(|| HOSTED.then(|| default.clone()))
            .ok_or_else(|| format!("{flag} DIR (or ${env}) is needed"))
    };
    let (data, run, assets) = (
        dir("--data", "DOZE_CONTAINERS_DATA", &defaults.0)?,
        dir("--run", "DOZE_CONTAINERS_RUN", &defaults.1)?,
        dir("--assets", "DOZE_CONTAINERS_ASSETS", &defaults.2)?,
    );
    Ok(if HOSTED {
        Config::hosted(&data, &run, &assets)
    } else {
        Config::new(&data, &run, &assets)
    })
}

fn config(args: &[String]) -> Result<Config, String> {
    let mut config = base_config(args)?;
    let number = |flag: &str| {
        option(args, flag)
            .map(|v| {
                v.parse::<u64>()
                    .map_err(|_| format!("{flag} takes a number"))
            })
            .transpose()
    };
    if let Some(mb) = number("--memory")? {
        config.memory_mb = u32::try_from(mb).unwrap_or(config.memory_mb);
    }
    if let Some(cpus) = number("--cpus")? {
        config.cpus = u32::try_from(cpus).unwrap_or(config.cpus);
    }
    if args.iter().any(|a| a == "--balloon-continuous") {
        config.balloon_continuous = true;
        config.reclaim_idle_ms = None;
    }
    if let Some(ms) = number("--heartbeat-ms")? {
        config.heartbeat_ms = Some(ms).filter(|ms| *ms > 0);
    }
    if let Some(n) = number("--pull-workers")? {
        config.pull_workers = usize::try_from(n).unwrap_or(4).max(1);
    }
    // The smallest layer converted while it downloads (the largest of a pull only); for measurements.
    if let Some(mb) = number("--stream-min-mb")? {
        config.stream_min_bytes = mb.saturating_mul(1 << 20);
    }
    if let Some(secs) = number("--warm-secs")? {
        config.warm_ms = secs * 1000;
    }
    match option(args, "--idle-exit-secs").as_deref() {
        Some("never") => config.idle_exit_ms = None,
        Some(_) => config.idle_exit_ms = number("--idle-exit-secs")?.map(|s| s * 1000),
        None => {}
    }
    config.net = !args.iter().any(|a| a == "--no-net");
    match option(args, "--reclaim-idle-secs").as_deref() {
        Some("never") => config.reclaim_idle_ms = None,
        Some(_) => config.reclaim_idle_ms = number("--reclaim-idle-secs")?.map(|s| s * 1000),
        None => {}
    }
    match option(args, "--sleep-heavy-secs").as_deref() {
        Some("never") => config.sleep_heavy_ms = None,
        None => {}
        Some(_) => config.sleep_heavy_ms = number("--sleep-heavy-secs")?.map(|s| s * 1000),
    }
    if let Some(ms) = number("--waking-page-ms")? {
        config.waking_page_ms = ms;
    }
    match option(args, "--registry-port").as_deref() {
        Some("off") => config.registry_port = None,
        Some(_) => {
            config.registry_port = number("--registry-port")?.and_then(|p| u16::try_from(p).ok())
        }
        None => {}
    }
    Ok(config)
}

fn listeners(
    config: &Config,
    inherit: bool,
    group: Option<u32>,
) -> std::io::Result<Vec<UnixListener>> {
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

/// On a Linux host: refuses a host that lacks what the engine needs (naming each), and finds how the kernel
/// mounts layer files, by doing it. Says both on standard error, and keeps them in `RUN/host.json` for
/// `dzc doctor`.
fn preflight(config: &Config) -> Result<Option<&'static str>, String> {
    use doze_containers::host;
    // What this boot of this kernel was found to have is known already: a daemon started by a connection (systemd
    // activation, after every idle exit) does not read the kernel's configuration and module lists and mount a
    // probe again (about 9 ms of each start, measured 1 Dec). A new boot, or another kernel, looks again.
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
    let known: Option<serde_json::Value> = std::fs::read(config.run.join("host.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    if let Some(known) = known.filter(|k| {
        !boot.is_empty()
            && k.get("boot_id").and_then(serde_json::Value::as_str) == Some(boot.trim())
            && k.get("kernel").and_then(serde_json::Value::as_str) == Some(&host::kernel_release())
    }) {
        return Ok(match known.get("layer_mounts").and_then(serde_json::Value::as_str) {
            Some("file") => Some("file"),
            Some("loop") => Some("loop"),
            _ => None,
        });
    }
    let checks = host::checks();
    let missing = host::missing(&checks);
    if !missing.is_empty() {
        let names: Vec<String> = missing
            .iter()
            .map(|c| format!("{} ({})", c.name, c.detail))
            .collect();
        return Err(format!(
            "this host cannot run Doze Containers; it lacks: {}. `dzc doctor` says more",
            names.join("; ")
        ));
    }
    // On the data directory's file system, where the layers are: a file-backed mount needs a file system that
    // reads pages (ext4, xfs, btrfs); tmpfs (where RUN is) is refused with the same ENOTBLK as an old kernel.
    let probed = host::probe_layer_mounts(&config.data.join("probe"));
    let layers = match &probed {
        Ok("file") => "file-backed EROFS (the kernel mounts layer files directly)",
        Ok(_) => "EROFS through loop devices (this kernel cannot mount EROFS from a file)",
        Err(why) => why.as_str(),
    };
    eprintln!(
        "doze-containersd: Linux host, kernel {}, {}; layers: {layers}",
        host::kernel_release(),
        host::os_name()
    );
    let report = serde_json::json!({
        "kernel": host::kernel_release(),
        "os": host::os_name(),
        "layer_mounts": probed.as_ref().ok(),
        "layer_mounts_detail": layers,
        "boot_id": boot.trim(),
        "checked_ms": doze_containers::util::now_ms(),
    });
    let _ = std::fs::write(config.run.join("host.json"), report.to_string());
    match probed {
        Ok(method) => Ok(Some(method)),
        Err(why) if why.contains("no EROFS") => {
            Err(format!("this host cannot run Doze Containers: {why}"))
        }
        // Not told: the agent tries a file first and falls back to a loop device by the kernel's answer.
        Err(_) => Ok(None),
    }
}

/// The engine's own registry, on loopback only. A port that is taken is said and is not fatal.
fn serve_registry(config: &Config, engine: &Arc<Engine<RealFs>>) -> Result<(), String> {
    if let Some(port) = config.registry_port {
        // The engine's own registry, on loopback only. A port that is taken is said and is not fatal.
        match std::net::TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => {
                let engine = Arc::clone(engine);
                std::thread::Builder::new()
                    .name("registry".into())
                    .stack_size(128 * 1024)
                    .spawn(move || doze_containers::registry::serve(&engine, &listener))
                    .map_err(|e| e.to_string())?;
            }
            Err(e) => {
                eprintln!("doze-containersd: the registry is not served: 127.0.0.1:{port}: {e}")
            }
        }
    }
    Ok(())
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
    let inherit = args.iter().any(|a| a == "--inherit");
    std::fs::create_dir_all(&config.run).map_err(|e| format!("{}: {e}", config.run.display()))?;
    // One daemon per run directory: the lock goes with the process.
    let lock = std::fs::File::create(config.run.join("daemon.lock")).map_err(|e| e.to_string())?;
    // A daemon that is on its way out (idle) may still hold it for a moment: wait for that one, not for ever.
    let mut tries = 0;
    while lock.try_lock().is_err() {
        tries += 1;
        if tries > 400 {
            return Err(format!("another daemon holds {}", config.run.display()));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let vmm: Arc<dyn Vmm> = if HOSTED {
        let method = preflight(&config)?;
        Arc::new(doze_containers::hostagent::HostAgent::new(&config, method))
    } else {
        Arc::new(Helper::new(&config))
    };
    let transport = Box::new(doze_containers::transport::Https::new());
    let engine = Engine::open(config.clone(), RealFs, vmm, transport)
        .map_err(|e| format!("cannot open the state: {e}"))?;
    engine.set_upload(Box::new(doze_containers::transport::Https::new()));
    engine.hold_until_resumed();
    let group = option(args, "--socket-group")
        .map(|g| group_id(&g))
        .transpose()?;
    let listeners =
        listeners(&config, inherit, group).map_err(|e| format!("cannot listen: {e}"))?;
    for listener in listeners {
        let engine = Arc::clone(&engine);
        std::thread::Builder::new()
            .name("accept".into())
            .stack_size(128 * 1024)
            .spawn(move || doze_containers::serve::accept(&engine, &listener))
            .map_err(|e| e.to_string())?;
    }
    serve_registry(&config, &engine)?;
    resume_in_background(&engine)?;
    // SIGTERM and SIGINT: stop taking clients, leave a warm VM its deadline, exit cleanly.
    let asked_to_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        signal_hook::flag::register(signal, Arc::clone(&asked_to_stop))
            .map_err(|e| e.to_string())?;
    }
    loop {
        std::thread::sleep(Duration::from_millis(100));
        if asked_to_stop.load(std::sync::atomic::Ordering::Relaxed) {
            if !inherit {
                let _ = std::fs::remove_file(config.control_socket());
                let _ = std::fs::remove_file(config.docker_socket());
            }
            engine.hand_over();
            return Ok(());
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
            engine.hand_over();
            return Ok(());
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("doze-containersd: {why}");
            ExitCode::FAILURE
        }
    }
}
