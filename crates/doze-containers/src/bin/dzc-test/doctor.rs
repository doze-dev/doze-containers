//! `dzc-test doctor`: everything needed to debug a Linux host, printed and written as JSON. Runs without root and
//! says what only root could have seen.

use std::path::{Path, PathBuf};
use std::process::Command;

use doze_containers::host::{self, Found};
use doze_containers_client::Client;
use doze_containers_proto::control::{Answer, Op};
use serde_json::{Value, json};

fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// A program's output, if it is installed and answers; `None` otherwise.
fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    Some(text.trim().to_owned())
}

/// The last lines of a log that say something went wrong, or its last lines when none does.
fn last_errors(path: &Path) -> Vec<String> {
    let text = read(path);
    let lines: Vec<&str> = text.lines().collect();
    let bad: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| {
            let l = l.to_ascii_lowercase();
            [
                "error", "cannot", "fail", "refus", "panic", "denied", "not ",
            ]
            .iter()
            .any(|w| l.contains(w))
        })
        .collect();
    let chosen = if bad.is_empty() { &lines } else { &bad };
    chosen
        .iter()
        .rev()
        .take(15)
        .rev()
        .map(|l| (*l).to_owned())
        .collect()
}

/// The engine as it is now, asked without starting it.
fn engine(run: &Path) -> Value {
    // engine.sock, or (under systemd, one socket) docker.sock, but only while a daemon holds its lock: a
    // connection to an activation socket would start one, and the doctor only looks.
    let daemon_runs = std::fs::File::open(run.join(doze_containers_client::dirs::DAEMON_LOCK))
        .is_ok_and(|f| f.try_lock_shared().is_err());
    let socket = if run
        .join(doze_containers_client::dirs::CONTROL_SOCKET)
        .exists()
        || !daemon_runs
    {
        run.join(doze_containers_client::dirs::CONTROL_SOCKET)
    } else {
        run.join(doze_containers_client::dirs::DOCKER_SOCKET)
    };
    let status = match Client::connect(&socket) {
        Ok(mut client) => match client.call(Op::EngineStatus) {
            Ok(Answer::Engine(view)) => serde_json::to_value(view).unwrap_or(Value::Null),
            Ok(other) => json!(format!("unexpected answer {other:?}")),
            Err(fault) => json!(format!("refused: {}", fault.message)),
        },
        Err(e) => json!(format!("not running ({}: {e})", socket.display())),
    };
    let agent_pid = read(run.join("agent").join("agent.lock")).trim().to_owned();
    let agent_alive = !agent_pid.is_empty() && Path::new("/proc").join(&agent_pid).exists();
    json!({
        "run_dir": run.display().to_string(),
        "status": status,
        "agent": if agent_alive { json!({"pid": agent_pid}) } else { json!("not running") },
        "host_probe": serde_json::from_str::<Value>(&read(run.join("host.json"))).unwrap_or(Value::Null),
        "last_errors": {
            "daemon.log": last_errors(&run.join("daemon.log")),
            "agent.log": last_errors(&run.join("agent.log")),
        },
    })
}

/// Other programs' networking on this host that meets the engine's: Docker, the forward policy of iptables, the
/// engine's own table and bridges.
fn neighbours(root: bool) -> Value {
    let interfaces: Vec<String> = std::fs::read_dir("/sys/class/net")
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let ours: Vec<&String> = interfaces.iter().filter(|i| host::is_ours(i)).collect();
    // A forward chain of another program with policy drop wins over the engine's accept: containers then reach
    // nothing outside. Docker sets one when it starts; ufw has one by default.
    let (iptables, nft) = if root {
        (
            json!(output("iptables", &["-S", "FORWARD"])),
            json!(output("nft", &["list", "tables"])),
        )
    } else {
        (json!("only root can read the firewall"), Value::Null)
    };
    json!({
        "interfaces": interfaces,
        "engine_bridges": ours,
        "docker_socket": Path::new("/run/docker.sock").exists() || Path::new("/var/run/docker.sock").exists(),
        "docker0": Path::new("/sys/class/net/docker0").exists(),
        "ip_forward": read("/proc/sys/net/ipv4/ip_forward").trim(),
        "bridge_nf_call_iptables": read("/proc/sys/net/bridge/bridge-nf-call-iptables").trim(),
        "routes": host::routes().iter().map(ToString::to_string).collect::<Vec<_>>(),
        "resolvers_for_containers": host::resolvers().iter().map(ToString::to_string).collect::<Vec<_>>(),
        "iptables_forward": iptables,
        "nft_tables": nft,
    })
}

fn checks_json(checks: &[host::Check]) -> Value {
    serde_json::to_value(checks).unwrap_or(Value::Null)
}

/// `dzc-test doctor [--json PATH]`.
pub(crate) fn doctor(run: &Path, data: &Path, args: &[String]) -> Result<u8, String> {
    let root = host::effective_uid() == Some(0);
    let checks = host::checks();
    let wsl = host::wsl();
    let layer_mounts = if root {
        match host::probe_layer_mounts(&data.join(doze_containers::private::DOCTORS_PROBE)) {
            Ok(m) => json!(m),
            Err(why) => json!(format!("not found: {why}")),
        }
    } else {
        json!(
            "only root can mount a probe image; see engine.host_probe for the daemon's own finding"
        )
    };
    let (config, config_from) = host::kernel_config();
    let report = json!({
        "dzc-test": env!("CARGO_PKG_VERSION"),
        "as_root": root,
        "os": host::os_name(),
        "kernel": host::kernel_release(),
        "machine": host::kernel_machine(),
        "build": std::env::consts::ARCH,
        "proc_version": read("/proc/version").trim(),
        "wsl": wsl,
        "kernel_config_from": config_from,
        "kernel_config": config_bits(&config),
        "cgroup_controllers": host::cgroup_controllers(),
        "checks": checks_json(&checks),
        "layer_mounts": layer_mounts,
        "network": neighbours(root),
        "data_dir": data.display().to_string(),
        "engine": engine(run),
    });
    print_text(&report, &checks);
    let path = args
        .iter()
        .position(|a| a == "--json")
        .and_then(|at| args.get(at + 1))
        .map(PathBuf::from);
    let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    if path.as_deref() == Some(Path::new("-")) {
        println!("{text}");
    } else {
        let target = path.unwrap_or_else(|| {
            if root {
                run.join("doctor.json")
            } else {
                std::env::temp_dir().join("dzc-test-doctor.json")
            }
        });
        match std::fs::write(&target, &text) {
            Ok(()) => println!("\nwritten: {}", target.display()),
            Err(e) => eprintln!("dzc-test: cannot write {}: {e}", target.display()),
        }
    }
    // Not being root is the doctor's own state, not the host's: only the kernel's lacks count.
    let missing = host::missing(&checks);
    Ok(u8::from(missing.iter().any(|c| c.name != "root")))
}

/// The kernel options that matter, as the configuration has them (`y`, `m`, `n`, `?` not found).
fn config_bits(config: &str) -> Value {
    [
        "CONFIG_EROFS_FS",
        "CONFIG_EROFS_FS_BACKED_BY_FILE",
        "CONFIG_OVERLAY_FS",
        "CONFIG_BLK_DEV_LOOP",
        "CONFIG_CGROUPS",
        "CONFIG_MEMCG",
        "CONFIG_CGROUP_PIDS",
        "CONFIG_CGROUP_BPF",
        "CONFIG_NF_TABLES",
        "CONFIG_NF_TABLES_INET",
        "CONFIG_NFT_NAT",
        "CONFIG_NFT_MASQ",
        "CONFIG_NF_CONNTRACK",
        "CONFIG_VETH",
        "CONFIG_BRIDGE",
        "CONFIG_BRIDGE_NETFILTER",
        "CONFIG_NET_NS",
        "CONFIG_PID_NS",
        "CONFIG_USER_NS",
        "CONFIG_SECCOMP_FILTER",
    ]
    .iter()
    .map(|o| {
        let v = host::config_value(config, o).map_or("?".to_owned(), |c| c.to_string());
        ((*o).to_owned(), json!(v))
    })
    .collect::<serde_json::Map<_, _>>()
    .into()
}

/// What is at `path` (a JSON pointer) of `v`, or null.
fn at(v: &Value, path: &str) -> Value {
    v.pointer(path).cloned().unwrap_or(Value::Null)
}

fn print_text(report: &Value, checks: &[host::Check]) {
    let s = |v: Value| match v {
        Value::String(s) => s,
        other => other.to_string(),
    };
    let r = |path: &str| at(report, path);
    println!("Doze Containers doctor");
    println!("  os:      {}", s(r("/os")));
    println!("  kernel:  {} ({})", s(r("/kernel")), s(r("/machine")));
    println!("  as root: {}", r("/as_root"));

    if r("/wsl/is_wsl") == json!(true) {
        println!(
            "  WSL:     version {}, distro {}, interop {}, systemd {}",
            s(r("/wsl/version")),
            s(r("/wsl/distro")),
            s(r("/wsl/interop")),
            s(r("/wsl/systemd"))
        );
    } else {
        println!("  WSL:     no");
    }
    println!("  kernel config: {}", s(r("/kernel_config_from")));
    println!("\nChecks (required ones marked *):");
    for check in checks {
        let mark = match check.found {
            Found::Yes => "ok     ",
            Found::No => "MISSING",
            Found::Unknown => "?      ",
        };
        let star = if check.required { "*" } else { " " };
        println!("  {mark} {star} {:<34} {}", check.name, check.detail);
    }
    println!("\nLayer mounts: {}", s(r("/layer_mounts")));
    let probe = r("/engine/host_probe");
    if !probe.is_null() {
        println!(
            "  the daemon's own probe: {}",
            s(r("/engine/host_probe/layer_mounts_detail"))
        );
    }

    println!("\nNetwork:");
    println!(
        "  ip_forward {}, bridge-nf-call-iptables {:?}",
        s(r("/network/ip_forward")),
        s(r("/network/bridge_nf_call_iptables"))
    );
    println!("  engine bridges: {}", r("/network/engine_bridges"));
    println!(
        "  Docker here: socket {}, docker0 {}",
        r("/network/docker_socket"),
        r("/network/docker0")
    );
    println!(
        "  resolvers for containers: {}",
        r("/network/resolvers_for_containers")
    );
    if let Value::String(text) = r("/network/iptables_forward") {
        let first = text.lines().next().unwrap_or_default();
        println!("  iptables FORWARD: {first}");
        if first.contains("-P FORWARD DROP") {
            println!(
                "    note: another program's forward policy drops; containers reach the outside only if it lets the engine's bridges through"
            );
        }
    }

    print_engine(&r);
}

fn print_engine(r: &dyn Fn(&str) -> Value) {
    let s = |v: Value| match v {
        Value::String(s) => s,
        other => other.to_string(),
    };
    println!("\nEngine ({}):", s(r("/engine/run_dir")));
    println!("  status: {}", s(r("/engine/status")));
    println!("  agent:  {}", s(r("/engine/agent")));
    for log in ["daemon.log", "agent.log"] {
        let lines = r(&format!("/engine/last_errors/{}", log.replace('~', "~0")));
        if let Value::Array(lines) = lines
            && !lines.is_empty()
        {
            println!("  last of {log}:");
            for line in lines {
                println!("    {}", s(line));
            }
        }
    }
}
