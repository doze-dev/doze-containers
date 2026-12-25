//! The commands that make and run containers: `pull`, `create`, `run` and `exec`.

use doze_containers_client::Client;
use doze_containers_proto::control::{
    Answer, ContainerPhase, ContainerView, Create, EventKind, Exec, Op, PullProgress, Sleep,
};
use doze_containers_proto::{ErrorCode, StreamTicket};
use doze_runspec::{ContainerRequest, Mount};

use super::{Dirs, connect, said};
use crate::args::Flags;
use crate::io;

pub(super) fn pull(client: &mut Client, reference: &str) -> Result<(), String> {
    let op = Op::ImagePull {
        reference: reference.to_owned(),
        platform: None,
    };
    client
        .stream(op, |event| {
            match event.kind {
                EventKind::Pull(PullProgress::Resolved { layers, bytes, .. }) => {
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

pub(super) fn create(client: &mut Client, f: &Flags) -> Result<ContainerView, String> {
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
pub(super) fn run(dirs: &Dirs, client: &mut Client, f: &Flags) -> Result<u8, String> {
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
        eprintln!("dzc-test: {}", fault.message);
        return Ok(fault.exit_code.unwrap_or(125));
    }
    if f.tty {
        io::resize(client, &StreamTicket(view.id.clone()));
    }
    let mut code = 0;
    let id = view.id.clone();
    events
        .stream(
            Op::Events {
                since: Some(0),
                stock: false,
            },
            |event| match event.kind {
                EventKind::Container(c) if c.id == id && c.phase == ContainerPhase::Exited => {
                    code = c.exit_code.unwrap_or(0);
                    false
                }
                EventKind::ContainerRemoved { id: gone } if gone == id => false,
                _ => true,
            },
        )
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

pub(super) fn exec(dirs: &Dirs, client: &mut Client, f: &Flags) -> Result<u8, String> {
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
        .stream(
            Op::Events {
                since: Some(0),
                stock: false,
            },
            |event| match event.kind {
                EventKind::ExecExited {
                    stream, exit_code, ..
                } if stream == ticket => {
                    code = exit_code;
                    false
                }
                _ => true,
            },
        )
        .map_err(|f| said(&f))?;
    let _ = carried.join();
    Ok(u8::try_from(code.clamp(0, 255)).unwrap_or(255))
}
