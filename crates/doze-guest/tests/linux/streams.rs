//! Standard streams, a terminal, and the two ways the agent itself ends.

use std::time::Duration;

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, Op};
use doze_runspec::ContainerRequest;

use crate::{Agent, request};

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn streams_carry_input_output_and_a_terminal() {
    let mut agent = Agent::start("streams");
    agent.prepare("c");
    let cat = agent
        .begin(
            "c",
            &ContainerRequest {
                open_stdin: true,
                command: Some(vec!["cat".into()]),
                ..Default::default()
            },
        )
        .unwrap();
    let blob: Vec<u8> = (0..200_000u32).map(|n| (n % 251) as u8).collect();
    agent.client.input(&cat, &blob).unwrap();
    agent.client.close_input(&cat).unwrap();
    assert_eq!(agent.wait(&cat).0.code, 0);
    assert_eq!(
        agent.client.output[&cat.0].stdout, blob,
        "200 kB of every byte value, there and back"
    );
    let closed = agent
        .begin("c", &request("cat; echo end-of-input"))
        .unwrap();
    assert_eq!(
        agent.wait(&closed).1,
        "end-of-input\n",
        "without open_stdin, input is /dev/null"
    );
    let both = agent
        .begin("c", &request("echo out; echo err >&2"))
        .unwrap();
    let (_, out, err) = agent.wait(&both);
    assert_eq!((out.as_str(), err.as_str()), ("out\n", "err\n"));

    let tty = ContainerRequest {
        tty: true,
        open_stdin: true,
        ..request(
            "tty; test -t 0 && test -t 1 && test -t 2 && echo all-three; stat -c %t:%T /dev/console; read x; stty size; echo $TERM",
        )
    };
    let term = agent.begin("c", &tty).unwrap();
    agent
        .client
        .wait_output(&term, |o| o.stdout.windows(9).any(|w| w == b"all-three"))
        .unwrap();
    agent
        .call(Op::Resize {
            stdio: term.clone(),
            cols: 132,
            rows: 43,
        })
        .unwrap();
    agent.client.input(&term, b"\n").unwrap();
    let exit = agent.client.wait_exit(&term).unwrap();
    let out = agent.client.stdout(&term);
    assert_eq!(exit.code, 0);
    // 88:0 is /dev/pts/0's device number: /dev/console is the terminal itself.
    for part in [
        "/dev/pts/0\r\nall-three\r\n",
        "88:0\r\n",
        "43 132\r\nxterm\r\n",
    ] {
        assert!(out.contains(part), "{part:?} in {out:?}");
    }
    assert_eq!(
        agent
            .call(Op::Resize {
                stdio: both,
                cols: 1,
                rows: 1
            })
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    agent.release("c");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn the_agent_leaves_nothing_running_when_it_goes() {
    // By `shutdown`: the containers are killed and the agent exits.
    let mut agent = Agent::start("end-shutdown");
    agent.prepare("c");
    agent
        .begin("c", &request("while :; do sleep 0.05; done"))
        .unwrap();
    let procs = agent.cgroup.join("c/cgroup.procs");
    assert!(std::fs::read_to_string(&procs).unwrap().lines().count() >= 1);
    assert_eq!(agent.call(Op::Shutdown), Ok(Answer::Done {}));
    assert!(agent.child.wait().unwrap().success());
    emptied(&procs);
}

/// The container's cgroup holds no process: empty, or removed (the agent's shutdown removes the cgroups it
/// emptied, since 2 Dec).
fn emptied(procs: &std::path::Path) {
    for _ in 0..300 {
        match std::fs::read_to_string(procs) {
            Ok(p) if p.is_empty() => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("processes are left in {}", procs.display());
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn on_standard_input_the_end_of_input_is_the_end_of_the_engine() {
    // `--stdio`: the control channel is the agent's standard input and output, as when the engine starts it as
    // a child. There is no coming back from the end of standard input, so what the engine started is killed.
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    let dir = "/run/doze-guest-test";
    let cgroup = "/sys/fs/cgroup/doze-guest-test-stdio";
    let mut child = Command::new(crate::AGENT)
        .args([
            "--stdio",
            "--streams",
            &format!("{dir}/stdio-streams.sock"),
            "--state",
            &format!("{dir}/stdio"),
            "--cgroup",
            cgroup,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut next = || {
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        line
    };
    assert!(next().starts_with(r#"{"proto":2,"peer":"agent""#));
    assert!(next().starts_with(r#"{"ready":{"kernel":""#));
    let mut ask = |id: u64, op: Op| {
        let request = doze_containers_proto::guest::Request { id, op };
        input
            .write_all(&doze_containers_proto::wire::encode(&request).unwrap())
            .unwrap();
    };
    let layers = vec![doze_containers_proto::guest::LayerSource::File {
        path: crate::rootfs(),
    }];
    ask(
        1,
        Op::Prepare {
            container: "c".into(),
            layers,
            read_only: false,
        },
    );
    assert_eq!(next(), "{\"ok\":{\"id\":1,\"answer\":{\"done\":{}}}}\n");
    let agent = Agent::start("stdio-plans");
    let plan = agent.spec("c", &request("while :; do sleep 0.05; done"));
    ask(
        2,
        Op::Start {
            container: "c".into(),
            plan: Some(Box::new(plan)),
            stop_signal: 15,
            stop_secs: 0,
            stdio: doze_containers_proto::StreamTicket("t".into()),
        },
    );
    assert!(next().starts_with(r#"{"ok":{"id":2,"answer":{"started":{"pid":"#));
    let procs = std::path::PathBuf::from(format!("{cgroup}/c/cgroup.procs"));
    assert!(std::fs::read_to_string(&procs).unwrap().lines().count() >= 1);
    drop(input);
    assert!(child.wait().unwrap().success());
    emptied(&procs);
    agent.shutdown();
}
