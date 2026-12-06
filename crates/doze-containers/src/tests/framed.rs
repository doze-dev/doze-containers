//! Streams as sessions on the agent's dial port (see `guest::PortDial`): framed both ways, carried on the
//! fake guest's side by the agent's own relay, whose end of the connection is never closed, as when
//! Virtualization.framework loses a half-close. A stream must end by its end frames alone.

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::control::Exec;
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, RestartPolicy};

use crate::engine::life::WaitFor;
use crate::engine::{CreateSpec, Engine};
use crate::state::Phase;
use crate::streams::{LogOptions, send_logs};
use crate::testkit::{IMAGE, World, config, engine, eventually, waited, within};

fn up() -> (Arc<World>, Arc<Engine<SimFs>>) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    world.state.lock().unwrap().framed = true;
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    (world, engine)
}

fn made(engine: &Arc<Engine<SimFs>>, name: &str) -> String {
    let spec = CreateSpec {
        name: Some(name.to_owned()),
        image: IMAGE.to_owned(),
        request: ContainerRequest {
            restart: RestartPolicy::No,
            open_stdin: true,
            ..ContainerRequest::default()
        },
        ..CreateSpec::default()
    };
    engine.create(spec).unwrap().id
}

/// The guest's end of a process's stream, as the fake world holds it.
fn guest_end(world: &World, ticket: &str) -> std::os::unix::net::UnixStream {
    eventually("the stream is open", || {
        world.state.lock().unwrap().streams.contains_key(ticket)
    });
    world.state.lock().unwrap().streams[ticket]
        .try_clone()
        .unwrap()
}

#[test]
fn a_container_writes_and_exits_and_its_output_ends_by_the_end_frame() {
    let (world, engine) = up();
    let id = made(&engine, "job");
    engine.start("job").unwrap();
    world.output(&id, 1, b"one\n");
    world.output(&id, 2, b"two\n");
    world.exit(&id, 3);
    assert_eq!(waited(&engine, "job", WaitFor::NotRunning).unwrap(), 3);
    let mut out = Vec::new();
    let options = LogOptions {
        framed: false,
        ..LogOptions::default()
    };
    send_logs(&engine, &id, &options, &mut out, &|| false).unwrap();
    assert_eq!(String::from_utf8_lossy(&out), "one\ntwo\n");
    // Ended by frames alone: the guest's end of the connection is still open.
    eventually("the guest's relay is done", || {
        !world.state.lock().unwrap().wires.is_empty()
    });
    assert_eq!(engine.inspect("job").unwrap().phase, Phase::Exited);
}

#[test]
fn input_and_its_end_reach_the_process() {
    let (world, engine) = up();
    let id = made(&engine, "cat");
    engine.start("cat").unwrap();
    let ticket = engine.inspect("cat").unwrap().ticket.unwrap();
    let process = guest_end(&world, &ticket);
    let hub = engine.hub(&id);
    hub.write_stdin(b"in\n");
    hub.close_stdin();
    process
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let got = crate::testkit::read_to_end(&process, "the input, then its end");
    assert_eq!(got, b"in\n", "the input, then its end");
    drop(process);
    world.exit(&id, 0);
    assert_eq!(waited(&engine, "cat", WaitFor::NotRunning).unwrap(), 0);
}

#[test]
fn an_exec_carries_both_ways_and_ends_by_frames() {
    let (world, engine) = up();
    made(&engine, "box");
    engine.start("box").unwrap();
    let id = engine.inspect("box").unwrap().id;
    for n in 0..20 {
        let spec = Exec {
            container: id.clone(),
            argv: vec!["cat".into()],
            env: Vec::new(),
            user: None,
            working_dir: None,
            tty: false,
        };
        let exec = engine.exec_create(spec).unwrap();
        let ticket = engine.lock().execs.get(&exec).unwrap().ticket.clone();
        let mut stream = engine.exec_start(&exec).unwrap();
        let mut process = guest_end(&world, &ticket.0);
        stream.write_all(format!("hi {n}").as_bytes()).unwrap();
        stream.close_write();
        process
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let got = crate::testkit::read_to_end(&process, "the exec's input, then its end");
        assert_eq!(got, format!("hi {n}").as_bytes());
        process.write_all(b"out").unwrap();
        drop(process);
        world.state.lock().unwrap().streams.remove(&ticket.0);
        let back = within("the exec's output ends by its end frame", move || {
            let mut back = Vec::new();
            stream.read_to_end(&mut back).map(|_| back)
        });
        assert_eq!(back.unwrap(), b"out");
        assert!(engine.exec_exited(&ticket, 0));
    }
}
