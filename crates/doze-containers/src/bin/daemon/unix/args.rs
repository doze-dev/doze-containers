//! The daemon's flags, as a `Config` and where its log goes.

use std::path::{Path, PathBuf};

use doze_containers::config::Config;
use doze_containers_client::dirs::Dirs;

use super::HOSTED;

pub(super) fn option(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|at| args.get(at + 1))
        .cloned()
}

/// Doze's home on macOS (`--home DIR`, else `$DOZE_HOME`), and the engine's directories under it. A Linux engine
/// is a root service with the system's paths, which one person's home does not move.
pub(super) fn home_dirs(args: &[String]) -> Option<Dirs> {
    if HOSTED {
        return None;
    }
    let home = option(args, "--home").or_else(|| std::env::var("DOZE_HOME").ok())?;
    Some(Dirs::under(
        std::path::Path::new(&home),
        &std::env::temp_dir(),
    ))
}

/// The three directories and the configuration over them: the VM's defaults on macOS, the host's on Linux. Each
/// directory is its flag, else its environment variable, else what the home says (macOS: DATA and RUN under it,
/// the assets beside the daemon), else on Linux the system's.
fn base_config(args: &[String], home: Option<&Dirs>) -> Result<Config, String> {
    let linux = doze_containers::host::default_dirs();
    let beside_me = linux.2.clone();
    let dir = |flag: &str, env: &str, default: Option<PathBuf>| {
        option(args, flag)
            .or_else(|| std::env::var(env).ok())
            .map(PathBuf::from)
            .or(default)
            .ok_or_else(|| format!("{flag} DIR (or ${env}, or --home DIR) is needed"))
    };
    let pick = |linux: &PathBuf, home: Option<PathBuf>| {
        if HOSTED { Some(linux.clone()) } else { home }
    };
    let (data, run, assets) = (
        dir(
            "--data",
            "DOZE_CONTAINERS_DATA",
            pick(&linux.0, home.map(|h| h.data.clone())),
        )?,
        dir(
            "--run",
            "DOZE_CONTAINERS_RUN",
            pick(&linux.1, home.map(|h| h.run.clone())),
        )?,
        dir(
            "--assets",
            "DOZE_CONTAINERS_ASSETS",
            pick(&linux.2, home.map(|_| beside_me.clone())),
        )?,
    );
    let mut config = if HOSTED {
        Config::hosted(&data, &run, &assets)
    } else {
        Config::new(&data, &run, &assets)
    };
    // What a memory setting may be at the most, and where the `system` proxy setting looks.
    config.machine_memory_mb = doze_containers::vmsize::machine_memory_mb();
    config.system_proxy = doze_containers::proxy::system::system;
    config.machine_routes = doze_containers::settings::pool::machine;
    if !HOSTED {
        // Four fifths of the cores, and most of the Mac's memory as the ceiling, until a flag or a
        // setting says another.
        config.size_to_machine();
    }
    Ok(config)
}

/// The VM's size, as told: its memory ceiling and what its kernel starts with, its CPUs,
/// the most its data disk grows to.
fn vm_size(
    config: &mut Config,
    number: &dyn Fn(&str) -> Result<Option<u64>, String>,
) -> Result<(), String> {
    if let Some(mb) = number("--memory")? {
        config.memory_mb = u32::try_from(mb).unwrap_or(config.memory_mb);
    }
    if let Some(mb) = number("--boot-memory")? {
        config.boot_memory_mb = u32::try_from(mb).unwrap_or(config.boot_memory_mb);
    }
    if let Some(cpus) = number("--boot-cpus")? {
        config.boot_cpus = u32::try_from(cpus).unwrap_or(config.boot_cpus);
    }
    if let Some(cpus) = number("--cpus")? {
        config.cpus = u32::try_from(cpus).unwrap_or(config.cpus);
    }
    if let Some(gib) = number("--disk-max-gib")? {
        config.disk_max_bytes = Some(gib.saturating_mul(1 << 30));
    }
    Ok(())
}

pub(super) fn config(args: &[String]) -> Result<Config, String> {
    let mut config = base_config(args, home_dirs(args).as_ref())?;
    let number = |flag: &str| {
        option(args, flag)
            .map(|v| {
                v.parse::<u64>()
                    .map_err(|_| format!("{flag} takes a number"))
            })
            .transpose()
    };
    vm_size(&mut config, &number)?;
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
    // A push's blobs in parts of this size; without it, each in one request.
    if let Some(mb) = number("--push-chunk-mb")? {
        config.push_chunk_bytes = Some(mb.max(1).saturating_mul(1 << 20));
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
    // For the proof on a real VM that a container at work outlives the hour it is given: a shorter hour. Only in a build
    // with debug assertions, which no release is.
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("DOZE_TEST_SETTING_UP_MS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        config.setting_up_ms = ms;
    }
    config.share_roots = share_roots(args)?;
    config.names_home = names_home(args);
    config.builder = builder(args, config.builder.clone())?;
    // The log's folder is the engine's own, like its data and run directories: never bound into a container.
    config.own_dirs = log_file(args)
        .and_then(|log| log.parent().map(Path::to_path_buf))
        .into_iter()
        .collect();
    Ok(config)
}

/// Where the engine claims its containers' `.doze` names (`engine/names.rs`): the registry of `--names-home DIR`, else
/// of Doze's home (`--home`, `$DOZE_HOME`). None on Linux (the registry is one person's; this engine is a system
/// service), with `--no-names`, and with `DOZE_ZONE=off` (every doze program's switch).
fn names_home(args: &[String]) -> Option<PathBuf> {
    let off = std::env::var("DOZE_ZONE").is_ok_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "off" | "0" | "false" | "no"
        )
    });
    if HOSTED || off || args.iter().any(|a| a == "--no-names") {
        return None;
    }
    option(args, "--names-home")
        .or_else(|| option(args, "--home"))
        .or_else(|| std::env::var("DOZE_HOME").ok())
        .map(PathBuf::from)
}

/// `--share-root DIR`, any number of times: folders whose contents containers may bind, beside the built-in
/// ones (macOS; a Linux engine binds any path). Each must be there, and is kept as the host resolves it.
fn share_roots(args: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut roots = Vec::new();
    for (at, flag) in args.iter().enumerate() {
        if flag != "--share-root" {
            continue;
        }
        let dir = args.get(at + 1).ok_or("--share-root takes a folder")?;
        let real = std::fs::canonicalize(dir)
            .ok()
            .filter(|real| real.is_dir())
            .ok_or_else(|| format!("--share-root {dir}: not a folder that exists"))?;
        roots.push(real);
    }
    Ok(roots)
}

/// `--print-launchd-job --home DIR [--label LABEL] [-- FLAGS]`: the launchd job that would run this daemon for that
/// home, as its plist on standard output. Prints, and does nothing else: no file is written and launchd is not
/// asked anything. The engine copy is the directory this program is in; `FLAGS` are added to the daemon's own.
#[allow(clippy::print_stdout)] // WHY: the plist is this mode's output
pub(super) fn print_launchd_job(args: &[String]) -> std::process::ExitCode {
    use doze_containers::launchd::Job;
    let own = args.split(|a| a == "--").next().unwrap_or_default();
    let extra = args.iter().skip(own.len() + 1).cloned();
    let home = option(own, "--home").or_else(|| std::env::var("DOZE_HOME").ok());
    let user_home = std::env::var("HOME").ok();
    let engine = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf));
    let (Some(home), Some(user_home), Some(engine)) = (home, user_home, engine) else {
        eprintln!(
            "doze-containerd: --print-launchd-job needs --home DIR (or $DOZE_HOME) and $HOME"
        );
        return std::process::ExitCode::from(2);
    };
    let mut job = Job::engine(
        std::path::Path::new(&home),
        std::path::Path::new(&user_home),
        &std::env::temp_dir(),
        &engine,
    );
    if let Some(label) = option(own, "--label") {
        job.label = label;
    }
    job.arguments.extend(extra);
    print!("{}", job.plist());
    std::process::ExitCode::SUCCESS
}

/// Where the daemon's own log goes: `--log FILE`, else the home's `containers/logs/engine.log` when the home is
/// known (macOS), else standard error (`--log -` says so explicitly; on Linux journald keeps it).
pub(super) fn log_file(args: &[String]) -> Option<PathBuf> {
    match option(args, "--log").as_deref() {
        Some("-") => None,
        Some(path) => Some(PathBuf::from(path)),
        None => home_dirs(args).map(|d| d.log),
    }
}

/// Whether the log is in the home's folder for it, which is the engine's, and not where `--log` says.
pub(super) fn log_is_the_homes(args: &[String]) -> bool {
    option(args, "--log").is_none()
}

/// `--log-bytes N`: the log's bound over its two segments.
pub(super) fn log_bytes(args: &[String]) -> Result<u64, String> {
    option(args, "--log-bytes").map_or(Ok(doze_containers::daemonlog::DEFAULT_BYTES), |v| {
        v.parse::<u64>()
            .map_err(|_| "--log-bytes takes a number".to_owned())
    })
}

/// The builder of BuildKit builds: `--builder-image REF` (a company mirror of the pinned `moby/buildkit`),
/// `--builder-idle-secs N` (how long it runs after the last build), `--builder-cache-mb N` (what BuildKit keeps
/// of its cache).
fn builder(
    args: &[String],
    base: doze_containers::build::kit::Settings,
) -> Result<doze_containers::build::kit::Settings, String> {
    let mut settings = base;
    if let Some(image) = option(args, "--builder-image") {
        image
            .parse::<doze_oci::Reference>()
            .map_err(|_| format!("--builder-image: {image:?} is not an image reference"))?;
        settings.image = image;
    }
    let number = |flag: &str| {
        option(args, flag)
            .map(|v| {
                v.parse::<u64>()
                    .map_err(|_| format!("{flag} takes a number"))
            })
            .transpose()
    };
    if let Some(secs) = number("--builder-idle-secs")? {
        settings.idle = std::time::Duration::from_secs(secs);
    }
    if let Some(mb) = number("--builder-cache-mb")? {
        settings.cache_keep_bytes = mb.saturating_mul(1_000_000);
    }
    Ok(settings)
}
