//! A second start of an exec, as Compose's `watch` sends one for every exec it makes (it attaches, which starts
//! the exec, then starts it again): Moby answers 200 and writes the refusal as the exec's output when the start
//! is not detached, and an error status only when it is. An error status there was a failed sync to Compose.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use doze_containers_proto::control::Exec;
use doze_fs::sim::SimFs;

use crate::engine::Engine;
use crate::testkit::{IMAGE, World, config, engine};

/// An engine with a running container `box` and an exec in it that has started.
fn started_exec() -> (Arc<World>, Arc<Engine<SimFs>>, String) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let spec = crate::engine::CreateSpec {
        name: Some("box".to_owned()),
        image: IMAGE.to_owned(),
        ..crate::engine::CreateSpec::default()
    };
    engine.create(spec).unwrap();
    engine.start("box").unwrap();
    let exec = engine
        .exec_create(Exec {
            container: "box".to_owned(),
            argv: vec!["rm".into(), "-rf".into(), "/gone".into()],
            env: Vec::new(),
            user: None,
            working_dir: None,
            tty: false,
        })
        .unwrap();
    drop(engine.exec_start(&exec).unwrap());
    (world, engine, exec)
}

/// One request through the Docker API's server, and everything it answered until the connection closed.
fn ask(engine: &Arc<Engine<SimFs>>, request: &str) -> Vec<u8> {
    let (ours, theirs) = UnixStream::pair().unwrap();
    // Before the request goes: macOS refuses socket options (EINVAL) once the server has closed its end, which it
    // may do as soon as it has read the request (macos-check, 2026-12-08).
    ours.set_read_timeout(Some(crate::testkit::PATIENCE))
        .unwrap();
    let serving = Arc::clone(engine);
    let server = std::thread::spawn(move || crate::docker::serve(&serving, theirs, Vec::new()));
    (&ours).write_all(request.as_bytes()).unwrap();
    ours.shutdown(std::net::Shutdown::Write).unwrap();
    let mut got = Vec::new();
    let _ = (&ours).read_to_end(&mut got);
    server.join().unwrap();
    got
}

fn start(exec: &str, detach: bool) -> String {
    let body = format!("{{\"Detach\":{detach},\"Tty\":false}}");
    format!(
        "POST /v1.54/exec/{exec}/start HTTP/1.1\r\nHost: docker\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn a_second_start_not_detached_is_answered_200_with_the_refusal_as_output() {
    let (_world, engine, exec) = started_exec();
    let got = ask(&engine, &start(&exec, false));
    let text = String::from_utf8_lossy(&got);
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text}");
    assert!(
        text.contains("application/vnd.docker.multiplexed-stream"),
        "{text}"
    );
    let line = format!("Error: Exec command {exec} is already running\r\n");
    let mut frame = vec![1, 0, 0, 0];
    frame.extend_from_slice(&u32::try_from(line.len()).unwrap().to_be_bytes());
    frame.extend_from_slice(line.as_bytes());
    assert!(
        got.windows(frame.len()).any(|w| w == frame.as_slice()),
        "no stdout frame with the refusal in {text}"
    );
}

#[test]
fn a_second_start_detached_is_a_conflict() {
    let (_world, engine, exec) = started_exec();
    let got = ask(&engine, &start(&exec, true));
    let text = String::from_utf8_lossy(&got);
    assert!(text.starts_with("HTTP/1.1 409 "), "{text}");
    assert!(text.contains("is already running"), "{text}");
}

/// A program that cannot be run, attached (not detached): 200, the reason as output, and the exit code on the
/// exec's inspect, as Moby (Testcontainers runs `/bin/sh` in its Ryuk, which has none, and reads the code).
#[test]
fn a_program_that_cannot_run_is_told_on_the_stream_and_by_its_exit_code() {
    let (world, engine, _) = started_exec();
    world.state.lock().unwrap().exec_fails = Some(127);
    let exec = engine
        .exec_create(Exec {
            container: "box".to_owned(),
            argv: vec!["/bin/sh".into(), "-c".into(), "true".into()],
            env: Vec::new(),
            user: None,
            working_dir: None,
            tty: false,
        })
        .unwrap();
    let got = ask(&engine, &start(&exec, false));
    let text = String::from_utf8_lossy(&got);
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text}");
    let view = engine.exec_inspect(&exec).unwrap();
    assert_eq!(view.exit_code, Some(127));
    assert!(!view.running);
}

/// Audit 2026-12-09: a live view that died with its shell open left `sh` waiting for input, and the container,
/// held awake by a running exec, never slept again (10 minutes past a 15 s sleep label). The end of a terminal's
/// client hangs up on its process, as a closed terminal does; an exec with no terminal is not signalled (its
/// stdin ends instead), and a detach (no end of input) hangs up on nothing.
#[test]
fn a_terminals_client_that_goes_hangs_up_on_its_process() {
    use std::io::Read as _;
    let (world, engine, _) = started_exec();
    let made = |tty: bool| {
        engine
            .exec_create(Exec {
                container: "box".to_owned(),
                argv: vec!["sh".into()],
                env: Vec::new(),
                user: None,
                working_dir: None,
                tty,
            })
            .unwrap()
    };
    let signals = || {
        world
            .state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| *c == "signal-process")
            .count()
    };
    let shell = made(true);
    drop(engine.exec_start(&shell).unwrap());
    let (client, theirs) = UnixStream::pair().unwrap();
    let (on_end, id) = (Arc::clone(&engine), shell.clone());
    let mut input = crate::engine::HangsUp::new(theirs, Box::new(move || on_end.exec_hang_up(&id)));
    (&client).write_all(b"ls\n").unwrap();
    let mut buf = [0u8; 8];
    assert_eq!(input.read(&mut buf).unwrap(), 3);
    assert_eq!(signals(), 0, "input that goes on hangs up on nothing");
    drop(client);
    assert_eq!(input.read(&mut buf).unwrap(), 0);
    assert_eq!(signals(), 1, "the client went: hung up on");
    assert_eq!(input.read(&mut buf).unwrap(), 0);
    assert_eq!(signals(), 1, "once");
    // No terminal: its input's end is its stdin's end, and nothing is signalled.
    let command = made(false);
    drop(engine.exec_start(&command).unwrap());
    engine.exec_hang_up(&command);
    assert_eq!(signals(), 1);
}
