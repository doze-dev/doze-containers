//! The system-call wrappers of `src/sys`, each through the smallest path of the binary that reaches it. (They are
//! private to the crate, and three of them fork or replace the process, which a test thread must not do; the
//! binary is the honest way to call them.)
//!
//! - `spawn` (clone3 into a cgroup and namespaces), `take_fd`, `exec`: every start, here with the namespaces
//!   and the cgroup of the result checked.
//! - `fork`, `block_signals`, `wait_signal`, `kill`: the init, run directly as `doze-guest -- program`.
//! - `mount_setattr`: a read-only bind, a propagation change, a read-only root.

use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use doze_runspec::{ContainerRequest, Mount, Propagation};

use crate::{AGENT, Agent, lines, request};

fn init(script: &str) -> std::process::Child {
    Command::new(AGENT)
        .args(["--", "/bin/sh", "-c", script])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn init_forks_execs_forwards_signals_and_reaps() {
    // fork + exec: the program's exit code is the init's.
    assert_eq!(init("exit 5").wait().unwrap().code(), Some(5));
    assert_eq!(
        Command::new(AGENT)
            .args(["--", "nosuch"])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .code(),
        Some(127)
    );
    assert_eq!(
        Command::new(AGENT)
            .args(["--", "/etc/passwd"])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .code(),
        Some(126)
    );
    assert_eq!(
        Command::new(AGENT)
            .arg("--")
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .code(),
        Some(64)
    );
    // block_signals + wait_signal + kill: a signal sent to the init reaches the program, whose handler decides.
    let child = init("trap 'exit 42' USR1; echo up; while :; do sleep 0.05; done");
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        Command::new("kill")
            .args(["-USR1", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        (out.status.code(), out.stdout.as_slice()),
        (Some(42), b"up\n".as_slice())
    );
    // A program killed by a signal: 128 plus the signal, as a shell reports it; the init itself is not killed.
    let child = init("sleep 100");
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let status = child.wait_with_output().unwrap().status;
    assert_eq!((status.code(), status.signal()), (Some(143), None));
    // The program's signal mask is clean: the init blocks every signal for itself, and must not pass that on.
    let out = init("grep SigBlk /proc/self/status")
        .wait_with_output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .last(),
        Some("0000000000000000")
    );
}

/// Neither a descriptor the agent was started with nor its own sockets reach a container's program, a first or a later one.
#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_program_holds_no_descriptor_of_the_agent() {
    let open_nine = ["sh", "-c", "exec 9</etc/passwd; exec \"$@\"", "sh"];
    let mut agent = Agent::start_wrapped("handed", &Agent::data("handed"), &open_nine, &[]);
    let nine = format!("/proc/{}/fd/9", agent.pid());
    assert!(std::fs::read_link(nine).unwrap().ends_with("etc/passwd"));
    let (_, out, _) = agent.run("c", &request("ls /proc/self/fd | tr '\\n' ' '"));
    assert_eq!(lines(&out)[0].trim(), "0 1 2 3");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn spawn_puts_the_child_in_new_namespaces_and_its_cgroup_with_only_its_descriptors() {
    let mut agent = Agent::start("spawn");
    agent.prepare("c");
    let stdio = agent.begin("c", &request("for n in mnt pid ipc uts net cgroup; do readlink /proc/self/ns/$n; done; ls /proc/self/fd | tr '\\n' ' '; echo; grep SigBlk /proc/self/status; sleep 100")).unwrap();
    agent
        .client
        .wait_output(&stdio, |o| o.stdout.windows(6).any(|w| w == b"SigBlk"))
        .unwrap();
    let out = agent.client.stdout(&stdio);
    let got = lines(&out);
    for (n, name) in ["mnt", "pid", "ipc", "uts", "net", "cgroup"]
        .iter()
        .enumerate()
    {
        let agents = std::fs::read_link(format!("/proc/{}/ns/{name}", agent.pid())).unwrap();
        assert_ne!(
            got[n],
            agents.to_str().unwrap(),
            "a {name} namespace of its own"
        );
    }
    assert_eq!(
        got[6].trim(),
        "0 1 2 3",
        "standard streams, and the one `ls` opened: nothing of the agent's leaks in"
    );
    assert!(
        got[7].ends_with("0000000000000000"),
        "no signal is blocked: {}",
        got[7]
    );
    // CLONE_INTO_CGROUP: the process was born in the cgroup, never in the agent's.
    let procs = std::fs::read_to_string(agent.cgroup.join("c/cgroup.procs")).unwrap();
    assert!((1..=2).contains(&procs.lines().count()), "{procs}");
    let agents_cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", agent.pid())).unwrap();
    assert!(
        !agents_cgroup.contains("doze-guest-test-spawn"),
        "the agent itself is not in it: {agents_cgroup}"
    );
    agent.signal("c", 9, true);
    agent.wait(&stdio);
    agent.release("c");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn mount_setattr_makes_binds_read_only_and_sets_propagation() {
    std::fs::create_dir_all("/run/doze-guest-test/attr/sub").unwrap();
    let bind = |propagation| Mount::Bind {
        source: "/run/doze-guest-test/attr".into(),
        target: "/b".into(),
        read_only: true,
        propagation,
    };
    let mut agent = Agent::start("attr");
    let out = agent.sh(
        "c",
        "grep ' /b ' /proc/self/mountinfo | cut -d' ' -f6,7; touch /b/x 2>&1 | grep -c 'Read-only'",
        ContainerRequest {
            mounts: vec![bind(None)],
            ..Default::default()
        },
    );
    let got = lines(&out);
    assert!(
        got[0].starts_with("ro,") && !got[0].contains("shared:") && !got[0].contains("master:"),
        "read-only and private: {out}"
    );
    assert_eq!(got[1], "1");
    let out = agent.sh("c", "grep ' /b ' /proc/self/mountinfo | cut -d' ' -f7; grep ' / / ' /proc/self/mountinfo | cut -d' ' -f6", ContainerRequest { mounts: vec![bind(Some(Propagation::Shared))], read_only_rootfs: true, ..Default::default() });
    let got = lines(&out);
    assert!(got[0].starts_with("shared:"), "a shared bind: {out}");
    assert!(got[1].starts_with("ro"), "a read-only root: {out}");
    agent.shutdown();
}
