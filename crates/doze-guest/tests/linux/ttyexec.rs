//! A terminal for a process added to a running container (`docker exec -it`).

use std::time::Duration;

use doze_containers_proto::guest::Op;
use doze_runspec::ContainerRequest;

use crate::{Agent, request};

fn with_tty(script: &str) -> ContainerRequest {
    ContainerRequest {
        tty: true,
        open_stdin: true,
        ..request(script)
    }
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn an_exec_gets_a_terminal_of_its_own_with_a_size_and_ctrl_c() {
    let mut agent = Agent::start("ttyexec");
    agent.prepare("c");
    let main = agent.begin("c", &request("sleep 300")).unwrap();
    // The exec's process is not the leader of the session its parent made: it makes its own before it takes
    // the terminal (without that: "taking the controlling terminal: operation not permitted").
    let term = agent
        .exec(
            "c",
            &with_tty(
                "tty; test -t 0 && test -t 1 && test -t 2 && echo all-three; read x; stty size",
            ),
        )
        .unwrap();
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
    assert_eq!(exit.code, 0, "{out}");
    assert!(
        out.contains("/dev/pts/0\r\nall-three\r\n") && out.contains("43 132\r\n"),
        "{out:?}"
    );

    // Ctrl-C typed at the terminal is SIGINT to the foreground process, and to nothing else.
    let term = agent
        .exec("c", &with_tty("echo waiting; exec sleep 100"))
        .unwrap();
    agent
        .client
        .wait_output(&term, |o| o.stdout.windows(7).any(|w| w == b"waiting"))
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    agent.client.input(&term, &[3]).unwrap();
    assert_eq!(agent.client.wait_exit(&term).unwrap().code, 130);
    let still = agent
        .exec("c", &request("echo the container goes on"))
        .unwrap();
    assert_eq!(agent.wait(&still).1, "the container goes on\n");

    agent.signal("c", 9, true);
    assert_eq!(agent.wait(&main).0.code, 137);
    agent.release("c");
    agent.shutdown();
}
