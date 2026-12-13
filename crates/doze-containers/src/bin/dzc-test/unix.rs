//! The client itself (Unix only).

use crate::{doctor, io};

use std::path::PathBuf;
use std::process::ExitCode;

use doze_containers_client::Client;
use doze_containers_proto::Fault;
use doze_containers_proto::control::{Answer, ContainerPhase, Op};

use crate::args::{Flags, flags};

mod run;

use run::{create, exec, pull, run};

struct Dirs {
    data: PathBuf,
    run: PathBuf,
    assets: PathBuf,
}

fn dirs() -> Result<Dirs, String> {
    // On Linux the engine's directories have defaults (`host::default_dirs`); on macOS they are always said.
    let defaults = doze_containers::host::default_dirs();
    let dir = |name: &str, default: &PathBuf| {
        std::env::var(name)
            .map(PathBuf::from)
            .ok()
            .or_else(|| cfg!(target_os = "linux").then(|| default.clone()))
            .ok_or_else(|| format!("${name} is not set"))
    };
    Ok(Dirs {
        data: dir("DOZE_CONTAINERS_DATA", &defaults.0)?,
        run: dir("DOZE_CONTAINERS_RUN", &defaults.1)?,
        assets: dir("DOZE_CONTAINERS_ASSETS", &defaults.2)?,
    })
}

/// Connects to the daemon, starting it if nothing answers: what launchd's socket activation will do in the
/// product, done here by hand.
fn connect(dirs: &Dirs) -> Result<Client, String> {
    let socket = dirs.run.join(doze_containers_client::dirs::CONTROL_SOCKET);
    if let Ok(client) = Client::connect(&socket) {
        return Ok(client);
    }
    // Under systemd's socket activation there is one socket, the Docker one, and it speaks both protocols.
    if let Ok(client) = Client::connect(&dirs.run.join(doze_containers_client::dirs::DOCKER_SOCKET))
    {
        return Ok(client);
    }
    let daemon = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("doze-containersd");
    std::fs::create_dir_all(&dirs.run).map_err(|e| e.to_string())?;
    let log = std::fs::File::options()
        .create(true)
        .append(true)
        .open(dirs.run.join("daemon.log"))
        .map_err(|e| e.to_string())?;
    let mut command = std::process::Command::new(&daemon);
    command
        .arg("--data")
        .arg(&dirs.data)
        .arg("--run")
        .arg(&dirs.run)
        .arg("--assets")
        .arg(&dirs.assets);
    command.args(
        std::env::var("DOZE_CONTAINERS_DAEMON_ARGS")
            .unwrap_or_default()
            .split_whitespace(),
    );
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log);
    command
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", daemon.display()))?;
    for _ in 0..2000 {
        if let Ok(client) = Client::connect(&socket) {
            return Ok(client);
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    Err(format!(
        "the daemon did not answer on {} (see {})",
        socket.display(),
        dirs.run.join("daemon.log").display()
    ))
}

fn said(fault: &Fault) -> String {
    format!("{} ({:?})", fault.message, fault.code)
}

fn show(answer: &Answer) {
    match serde_json::to_string_pretty(answer) {
        Ok(text) => println!("{text}"),
        Err(e) => eprintln!("dzc-test: {e}"),
    }
}

fn ps(client: &mut Client, all: bool) -> Result<(), String> {
    let Answer::Containers(containers) = client.call(Op::ContainerList).map_err(|f| said(&f))?
    else {
        return Err("unexpected answer".into());
    };
    println!(
        "{:<14}{:<24}{:<10}{:<6}IMAGE",
        "ID", "NAME", "PHASE", "EXIT"
    );
    for c in containers.iter().filter(|c| {
        all || matches!(
            c.phase,
            ContainerPhase::Running | ContainerPhase::Asleep | ContainerPhase::Waking
        )
    }) {
        let phase = serde_json::to_string(&c.phase)
            .unwrap_or_default()
            .replace('"', "");
        let exit = c.exit_code.map(|e| e.to_string()).unwrap_or_default();
        println!(
            "{:<14}{:<24}{:<10}{:<6}{}",
            c.id.get(..12).unwrap_or_default(),
            c.name,
            phase,
            exit,
            c.image
        );
    }
    Ok(())
}

fn simple(client: &mut Client, op: Op, quiet: bool) -> Result<u8, String> {
    let answer = client.call(op).map_err(|f| said(&f))?;
    if !quiet {
        show(&answer);
    }
    Ok(0)
}

/// What a wake costs on this machine: three cold wakes and the warm footprint, which the engine keeps (and goes
/// on refreshing from real wakes) for `engine status` to quote.
fn calibrate(client: &mut Client) -> Result<u8, String> {
    for _ in 0..3 {
        let stop = Op::EngineStop {
            force: true,
            exit: false,
        };
        client.call(stop).map_err(|f| said(&f))?;
        let began = std::time::Instant::now();
        client.call(Op::EngineWake).map_err(|f| said(&f))?;
        println!("woke in {} ms", began.elapsed().as_millis());
    }
    std::thread::sleep(std::time::Duration::from_secs(4));
    match client.call(Op::EngineStatus).map_err(|f| said(&f))? {
        Answer::Engine(view) => {
            let wake = view
                .wakes_in_ms
                .map_or("unknown".to_owned(), |ms| format!("about {ms} ms"));
            let warm = view
                .warm_bytes
                .map_or("unknown".to_owned(), |b| format!("about {} MB", b >> 20));
            println!("wakes in {wake} on this Mac; holds {warm} while warm");
            Ok(0)
        }
        other => Err(format!("unexpected answer {other:?}")),
    }
}

fn first(f: &Flags) -> Result<String, String> {
    f.rest
        .first()
        .cloned()
        .ok_or_else(|| "a name is needed".to_owned())
}

fn command(dirs: &Dirs, name: &str, args: &[String]) -> Result<u8, String> {
    let f = flags(args)?;
    let mut client = connect(dirs)?;
    let client = &mut client;
    let signal = || f.signal.clone().unwrap_or_else(|| "KILL".into());
    match name {
        "pull" => pull(client, &first(&f)?).map(|()| 0),
        "images" => simple(client, Op::ImageList, false),
        "rmi" => simple(client, Op::ImageRemove { image: first(&f)? }, true),
        "run" => run(dirs, client, &f),
        "create" => create(client, &f).map(|view| {
            println!("{}", view.id);
            0
        }),
        "start" => simple(
            client,
            Op::ContainerStart {
                container: first(&f)?,
            },
            true,
        ),
        "stop" => simple(
            client,
            Op::ContainerStop {
                container: first(&f)?,
                grace_secs: f.time,
            },
            true,
        ),
        "kill" => simple(
            client,
            Op::ContainerSignal {
                container: first(&f)?,
                signal: signal(),
            },
            true,
        ),
        "rm" => simple(
            client,
            Op::ContainerRemove {
                container: first(&f)?,
                force: f.force,
                volumes: true,
            },
            true,
        ),
        "ps" => ps(client, f.all).map(|()| 0),
        "inspect" => simple(
            client,
            Op::ContainerInspect {
                container: first(&f)?,
            },
            false,
        ),
        "exec" => exec(dirs, client, &f),
        "df" => simple(client, Op::DiskUsage, false),
        other => more(client, other, &f),
    }
}

fn more(client: &mut Client, name: &str, f: &Flags) -> Result<u8, String> {
    match name {
        "logs" => {
            let op = Op::ContainerLogs {
                container: first(f)?,
                follow: f.follow,
                tail: f.tail,
                timestamps: false,
            };
            match client.call(op).map_err(|f| said(&f))? {
                Answer::Stream(ticket) => {
                    let stream = client.open(&ticket).map_err(|e| e.to_string())?;
                    let _ = io::carry(stream, false, false).join();
                    Ok(0)
                }
                other => Err(format!("unexpected answer {other:?}")),
            }
        }
        "stats" => client
            .stats(
                f.rest.first().and_then(|ms| ms.parse().ok()),
                |at_ms, view| {
                    let line = serde_json::json!({ "at_ms": at_ms, "containers": view.containers });
                    println!("{line}");
                    true
                },
            )
            .map(|()| 0)
            .map_err(|f| said(&f)),
        "clean" => {
            let has = |flag: &str| f.rest.iter().any(|a| a == flag);
            let op = Op::DiskReclaim {
                dry_run: has("--dry-run"),
                volumes: has("--volumes"),
            };
            simple(client, op, false)
        }
        "events" => client
            .stream(
                Op::Events {
                    since: f.since,
                    stock: true,
                },
                |event| {
                    println!("{}", serde_json::to_string(&event).unwrap_or_default());
                    true
                },
            )
            .map(|()| 0)
            .map_err(|f| said(&f)),
        "volume" => match (f.rest.first().map(String::as_str), f.rest.get(1)) {
            (Some("create"), Some(name)) => simple(
                client,
                Op::VolumeCreate {
                    name: name.clone(),
                    labels: std::collections::BTreeMap::new(),
                },
                false,
            ),
            (Some("ls"), _) => simple(client, Op::VolumeList, false),
            (Some("rm"), Some(name)) => {
                simple(client, Op::VolumeRemove { name: name.clone() }, true)
            }
            _ => Err("volume create NAME | ls | rm NAME".into()),
        },
        "engine" => engine(client, f),
        other => Err(format!("unknown command {other}")),
    }
}

fn engine(client: &mut Client, f: &Flags) -> Result<u8, String> {
    match f.rest.first().map(String::as_str) {
        Some("status") => simple(client, Op::EngineStatus, false),
        Some("wake") => simple(client, Op::EngineWake, false),
        // `stop` forces, as the measuring scripts have always used it; `sleep` is the protocol's own default
        // (refused while containers run), as `doze containers sleep` will send it.
        Some(verb @ ("stop" | "sleep")) => {
            let has = |flag: &str| f.rest.iter().any(|a| a == flag);
            let stop = Op::EngineStop {
                force: verb == "stop" || f.force || has("--force"),
                exit: has("--exit"),
            };
            simple(client, stop, false)
        }
        Some("calibrate") => calibrate(client),
        Some("data-dir") => {
            println!(
                "{}",
                std::env::var("DOZE_CONTAINERS_DATA").unwrap_or_default()
            );
            Ok(0)
        }
        _ => Err("engine status|wake|stop [--exit]|sleep [--force] [--exit]|calibrate".into()),
    }
}

pub(crate) fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((name, rest)) = args.split_first() else {
        eprintln!(
            "usage: dzc-test doctor|pull|images|rmi|run|create|start|stop|kill|rm|ps|inspect|logs|exec|events|stats|df|clean|volume|engine|launch ..."
        );
        return ExitCode::from(64);
    };
    let dirs = match dirs() {
        Ok(dirs) => dirs,
        Err(why) => {
            eprintln!("dzc-test: {why}");
            return ExitCode::from(64);
        }
    };
    if name == "doctor" {
        return match doctor::doctor(&dirs.run, &dirs.data, rest) {
            Ok(code) => ExitCode::from(code),
            Err(why) => {
                eprintln!("dzc-test: {why}");
                ExitCode::from(125)
            }
        };
    }
    if name == "launch" && rest.first().is_some_and(|a| a == "--docker-socket") {
        // `export DOCKER_HOST=$(dzc-test launch --docker-socket)`: the daemon is made to answer, then its Docker
        // socket is printed in the form DOCKER_HOST takes.
        if let Err(why) = connect(&dirs) {
            eprintln!("dzc-test: {why}");
            return ExitCode::from(125);
        }
        println!(
            "unix://{}",
            dirs.run
                .join(doze_containers_client::dirs::DOCKER_SOCKET)
                .display()
        );
        return ExitCode::SUCCESS;
    }
    if name == "launch" {
        let rest: Vec<&String> = rest.iter().skip_while(|a| *a == "--").collect();
        let Some((program, arguments)) = rest.split_first() else {
            eprintln!("dzc-test: launch -- COMMAND...");
            return ExitCode::from(64);
        };
        if let Err(why) = connect(&dirs) {
            eprintln!("dzc-test: {why}");
            return ExitCode::from(125);
        }
        let mut command = std::process::Command::new(program);
        command.args(arguments).env(
            "DOCKER_HOST",
            format!(
                "unix://{}",
                dirs.run
                    .join(doze_containers_client::dirs::DOCKER_SOCKET)
                    .display()
            ),
        );
        let failed = std::os::unix::process::CommandExt::exec(&mut command);
        eprintln!("dzc-test: {program}: {failed}");
        return ExitCode::from(127);
    }
    match command(&dirs, name, rest) {
        Ok(code) => ExitCode::from(code),
        Err(why) => {
            eprintln!("dzc-test: {why}");
            ExitCode::from(125)
        }
    }
}
