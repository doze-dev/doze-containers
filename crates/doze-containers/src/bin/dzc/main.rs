//! `dzc`: a test client for the Doze Containers engine. Not the `doze` CLI: it exists so that the engine can be
//! driven and measured on its own.
//!
//! ```text
//! dzc pull REF | images | rmi NAME
//! dzc run [-d] [-i] [-t] [--rm] [--name N] [-e K=V] [-v VOL:/PATH] [--sleep SECS] IMAGE [CMD...]
//! dzc create ... | start C | stop [-t SECS] C | kill [-s SIG] C | rm [-f] C
//! dzc ps [-a] | inspect C | logs [-f] [--tail N] C | exec [-i] [-t] C CMD...
//! dzc events [--since SEQ] | df | volume create NAME | volume ls | volume rm NAME
//! dzc engine status|wake|stop
//! dzc launch -- COMMAND...     runs COMMAND with DOCKER_HOST set to the engine's Docker socket
//! dzc launch --docker-socket   starts the engine if it is not running and prints its Docker socket as DOCKER_HOST takes it
//! dzc doctor [--json PATH|-]   (Linux) the host, its kernel, the engine and their last errors; needs no root
//! ```
//!
//! The directories come from `DOZE_CONTAINERS_DATA`, `DOZE_CONTAINERS_RUN` and `DOZE_CONTAINERS_ASSETS`. If no
//! daemon answers on the socket, `dzc` starts one (`doze-containersd`, beside this binary) and goes on.
#![allow(clippy::print_stdout, clippy::print_stderr)] // WHY: a command-line tool's output

mod args;
mod doctor;
mod io;

use std::path::PathBuf;
use std::process::ExitCode;

use doze_containers::client::Client;
use doze_containers_proto::control::{
    Answer, ContainerPhase, ContainerView, Create, EventKind, Exec, Op, PullProgress, Sleep,
};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_runspec::{ContainerRequest, Mount};

use self::args::{Flags, flags};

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
    let socket = dirs.run.join("engine.sock");
    if let Ok(client) = Client::connect(&socket) {
        return Ok(client);
    }
    // Under systemd's socket activation there is one socket, the Docker one, and it speaks both protocols.
    if let Ok(client) = Client::connect(&dirs.run.join("docker.sock")) {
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

fn pull(client: &mut Client, reference: &str) -> Result<(), String> {
    let op = Op::ImagePull {
        reference: reference.to_owned(),
        platform: None,
    };
    client
        .stream(op, |event| {
            match event.kind {
                EventKind::Pull(PullProgress::Resolved { layers, bytes }) => {
                    println!("{reference}: {layers} layers, {bytes} bytes")
                }
                EventKind::Pull(PullProgress::Layer { digest, state, .. }) => {
                    println!("  {} {state}", digest.hex().get(..12).unwrap_or_default())
                }
                EventKind::Pull(PullProgress::Ready(image)) => println!("ready: {}", image.digest),
                _ => {}
            }
            true
        })
        .map_err(|f| said(&f))
}

fn create(client: &mut Client, f: &Flags) -> Result<ContainerView, String> {
    let Some((image, command)) = f.rest.split_first() else {
        return Err("an image is needed".into());
    };
    let mut mounts = Vec::new();
    for volume in &f.volumes {
        let (name, target) = volume.split_once(':').ok_or("-v takes NAME:/PATH")?;
        mounts.push(Mount::Volume {
            name: Some(name.to_owned()),
            target: target.to_owned(),
            read_only: false,
            nocopy: false,
            subpath: None,
        });
    }
    let request = ContainerRequest {
        command: Some(command.to_vec()).filter(|c| !c.is_empty()),
        env: f.env.clone(),
        tty: f.tty,
        open_stdin: f.stdin,
        mounts,
        ..ContainerRequest::default()
    };
    let make = |image: &str| {
        Op::ContainerCreate(Box::new(Create {
            name: f.name.clone(),
            image: image.to_owned(),
            request: request.clone(),
            sleep: f.sleep.map_or(Sleep::Default, Sleep::After),
            stack: None,
            auto_remove: f.rm,
        }))
    };
    let made = match client.call(make(image)) {
        Err(fault) if fault.code == ErrorCode::NotFound => {
            pull(client, image)?;
            client.call(make(image))
        }
        other => other,
    };
    match made.map_err(|f| said(&f))? {
        Answer::Container(view) => Ok(*view),
        other => Err(format!("unexpected answer {other:?}")),
    }
}

/// `run`: create, attach (unless detached), start, carry the streams, and exit with the container's code.
fn run(dirs: &Dirs, client: &mut Client, f: &Flags) -> Result<u8, String> {
    let view = create(client, f)?;
    if f.detach {
        client
            .call(Op::ContainerStart {
                container: view.id.clone(),
            })
            .map_err(|f| said(&f))?;
        println!("{}", view.id);
        return Ok(0);
    }
    let mut events = connect(dirs)?;
    let since = match client
        .call(Op::ContainerAttach {
            container: view.id.clone(),
        })
        .map_err(|f| said(&f))?
    {
        Answer::Stream(ticket) => ticket,
        other => return Err(format!("unexpected answer {other:?}")),
    };
    let stream = client.open(&since).map_err(|e| e.to_string())?;
    let carried = io::carry(stream, f.stdin, f.tty);
    let started = client.call(Op::ContainerStart {
        container: view.id.clone(),
    });
    if let Err(fault) = started {
        let _ = client.call(Op::ContainerRemove {
            container: view.id.clone(),
            force: true,
            volumes: true,
        });
        eprintln!("dzc: {}", fault.message);
        return Ok(fault.exit_code.unwrap_or(125));
    }
    if f.tty {
        io::resize(client, &StreamTicket(view.id.clone()));
    }
    let mut code = 0;
    let id = view.id.clone();
    events
        .stream(Op::Events { since: Some(0) }, |event| match event.kind {
            EventKind::Container(c) if c.id == id && c.phase == ContainerPhase::Exited => {
                code = c.exit_code.unwrap_or(0);
                false
            }
            EventKind::ContainerRemoved { id: gone } if gone == id => false,
            _ => true,
        })
        .map_err(|f| said(&f))?;
    let _ = carried.join();
    if f.rm {
        let _ = client.call(Op::ContainerRemove {
            container: view.id,
            force: true,
            volumes: true,
        });
    }
    Ok(u8::try_from(code.clamp(0, 255)).unwrap_or(255))
}

fn exec(dirs: &Dirs, client: &mut Client, f: &Flags) -> Result<u8, String> {
    let Some((container, argv)) = f.rest.split_first() else {
        return Err("a container and a command are needed".into());
    };
    let mut events = connect(dirs)?;
    let exec = Exec {
        container: container.clone(),
        argv: argv.to_vec(),
        env: f.env.clone(),
        user: None,
        working_dir: None,
        tty: f.tty,
    };
    let ticket = match client
        .call(Op::ContainerExec(Box::new(exec)))
        .map_err(|f| said(&f))?
    {
        Answer::Stream(ticket) => ticket,
        other => return Err(format!("unexpected answer {other:?}")),
    };
    let stream = client.open(&ticket).map_err(|e| e.to_string())?;
    if f.tty {
        io::resize(client, &ticket);
    }
    let carried = io::carry(stream, f.stdin, f.tty);
    let mut code = 0;
    events
        .stream(Op::Events { since: Some(0) }, |event| match event.kind {
            EventKind::ExecExited { stream, exit_code } if stream == ticket => {
                code = exit_code;
                false
            }
            _ => true,
        })
        .map_err(|f| said(&f))?;
    let _ = carried.join();
    Ok(u8::try_from(code.clamp(0, 255)).unwrap_or(255))
}

fn show(answer: &Answer) {
    match serde_json::to_string_pretty(answer) {
        Ok(text) => println!("{text}"),
        Err(e) => eprintln!("dzc: {e}"),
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
        client.call(Op::EngineStop).map_err(|f| said(&f))?;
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
        "events" => client
            .stream(Op::Events { since: f.since }, |event| {
                println!("{}", serde_json::to_string(&event).unwrap_or_default());
                true
            })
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
        "engine" => match f.rest.first().map(String::as_str) {
            Some("status") => simple(client, Op::EngineStatus, false),
            Some("wake") => simple(client, Op::EngineWake, false),
            Some("stop") => simple(client, Op::EngineStop, false),
            Some("calibrate") => calibrate(client),
            Some("data-dir") => {
                println!(
                    "{}",
                    std::env::var("DOZE_CONTAINERS_DATA").unwrap_or_default()
                );
                Ok(0)
            }
            _ => Err("engine status|wake|stop".into()),
        },
        other => Err(format!("unknown command {other}")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((name, rest)) = args.split_first() else {
        eprintln!(
            "usage: dzc doctor|pull|images|rmi|run|create|start|stop|kill|rm|ps|inspect|logs|exec|events|df|volume|engine|launch ..."
        );
        return ExitCode::from(64);
    };
    let dirs = match dirs() {
        Ok(dirs) => dirs,
        Err(why) => {
            eprintln!("dzc: {why}");
            return ExitCode::from(64);
        }
    };
    if name == "doctor" {
        return match doctor::doctor(&dirs.run, &dirs.data, rest) {
            Ok(code) => ExitCode::from(code),
            Err(why) => {
                eprintln!("dzc: {why}");
                ExitCode::from(125)
            }
        };
    }
    if name == "launch" && rest.first().is_some_and(|a| a == "--docker-socket") {
        // `export DOCKER_HOST=$(dzc launch --docker-socket)`: the daemon is made to answer, then its Docker
        // socket is printed in the form DOCKER_HOST takes.
        if let Err(why) = connect(&dirs) {
            eprintln!("dzc: {why}");
            return ExitCode::from(125);
        }
        println!("unix://{}", dirs.run.join("docker.sock").display());
        return ExitCode::SUCCESS;
    }
    if name == "launch" {
        let rest: Vec<&String> = rest.iter().skip_while(|a| *a == "--").collect();
        let Some((program, arguments)) = rest.split_first() else {
            eprintln!("dzc: launch -- COMMAND...");
            return ExitCode::from(64);
        };
        if let Err(why) = connect(&dirs) {
            eprintln!("dzc: {why}");
            return ExitCode::from(125);
        }
        let mut command = std::process::Command::new(program);
        command.args(arguments).env(
            "DOCKER_HOST",
            format!("unix://{}", dirs.run.join("docker.sock").display()),
        );
        let failed = std::os::unix::process::CommandExt::exec(&mut command);
        eprintln!("dzc: {program}: {failed}");
        return ExitCode::from(127);
    }
    match command(&dirs, name, rest) {
        Ok(code) => ExitCode::from(code),
        Err(why) => {
            eprintln!("dzc: {why}");
            ExitCode::from(125)
        }
    }
}
