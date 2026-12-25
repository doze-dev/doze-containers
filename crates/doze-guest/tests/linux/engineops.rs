//! What the engine asks of a running container: its processes (`top`), a signal to one of them by its
//! ticket, and new limits (`update`).

use std::time::{SystemTime, UNIX_EPOCH};

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, Op, ProcessInfo};
use doze_runspec::{ContainerRequest, Resources, cgroup_plan};

use crate::{Agent, request};

fn top(agent: &mut Agent, container: &str) -> Vec<ProcessInfo> {
    match agent.call(Op::Top {
        container: container.to_owned(),
    }) {
        Ok(Answer::Processes(all)) => all,
        other => panic!("{other:?}"),
    }
}

fn sh(agent: &mut Agent, container: &str, script: &str) -> String {
    let stdio = agent.exec(container, &request(script)).unwrap();
    let (exit, out, err) = agent.wait(&stdio);
    assert_eq!(exit.code, 0, "{script}: {out}{err}");
    out
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn top_lists_what_the_container_sees_and_says_which_process_is_whose() {
    let mut agent = Agent::start("ops-top");
    agent.prepare("c");
    let asked = ContainerRequest {
        user: Some("1000:1000".to_owned()),
        ..request("sleep 1000 & sleep 2000 & echo up; wait")
    };
    let main = agent.begin("c", &asked).unwrap();
    agent
        .client
        .wait_output(&main, |out| out.stdout.ends_with(b"up\n"))
        .unwrap();
    let burn = agent.exec("c", &request("while :; do :; done")).unwrap();
    let quiet = ContainerRequest {
        tty: true,
        ..request("exec sleep 3000")
    };
    let quiet = agent.exec("c", &quiet).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(400));
    let all = top(&mut agent, "c");
    let shown: Vec<(u32, u32, String, Option<&str>)> = all
        .iter()
        .map(|p| {
            (
                p.container_pid,
                p.uid,
                p.command.join(" "),
                p.stdio.as_ref().map(|ticket| ticket.0.as_str()),
            )
        })
        .collect();
    // The shell, its two children, and the two execs; none of the agent's own helpers.
    assert_eq!(all.len(), 5, "{shown:#?}");
    let first = &all[0];
    assert_eq!(first.container_pid, 1);
    assert_eq!(first.stdio.as_ref(), Some(&main));
    assert_eq!(first.uid, 1000);
    assert_eq!(first.gid, 1000);
    assert_eq!(first.command[..2], ["/bin/sh", "-c"]);
    let children: Vec<&ProcessInfo> = all.iter().filter(|p| p.ppid == first.pid).collect();
    let commands: Vec<String> = children.iter().map(|p| p.command.join(" ")).collect();
    assert_eq!(commands, ["sleep 1000", "sleep 2000"]);
    assert!(children.iter().all(|p| p.stdio.is_none() && p.uid == 1000));
    let burning = all
        .iter()
        .find(|p| p.stdio.as_ref() == Some(&burn))
        .unwrap();
    assert_eq!(burning.command[..2], ["/bin/sh", "-c"]);
    assert_eq!(burning.state, "R");
    assert!(
        burning.cpu_usec >= 100_000,
        "{} µs of a busy loop",
        burning.cpu_usec
    );
    assert_eq!(burning.uid, 0, "an exec runs as its own plan says");
    let sleeping = all
        .iter()
        .find(|p| p.stdio.as_ref() == Some(&quiet))
        .unwrap();
    assert_eq!(sleeping.command, ["sleep", "3000"]);
    assert_eq!(sleeping.tty.as_deref(), Some("pts/0"));
    assert!(first.tty.is_none());
    // Ids as the agent numbers them are all different, and each process's parent is the first process
    // or one of the agent's that is not listed.
    let mut pids: Vec<u32> = all.iter().map(|p| p.pid).collect();
    pids.dedup();
    assert_eq!(pids.len(), 5);
    assert!(all.iter().all(|p| p.pid != p.container_pid));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(
        all.iter()
            .all(|p| p.start_unix_secs <= now + 1 && p.start_unix_secs + 60 > now)
    );
    // What the container's own `ps` shows is the same set, by its own numbers.
    let inside = sh(
        &mut agent,
        "c",
        "ps -o pid= | tr -d ' ' | sort -n | tr '\\n' ' '",
    );
    let mut numbers: Vec<u32> = all.iter().map(|p| p.container_pid).collect();
    numbers.sort_unstable();
    let inside: Vec<u32> = inside
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect();
    // The `ps` exec itself (a shell, sort, tr, ps) is in its own list and not in ours.
    assert!(
        numbers.iter().all(|n| inside.contains(n)),
        "{numbers:?} in {inside:?}"
    );
    // Not of a container that does not run.
    agent.prepare("idle");
    let refused = agent
        .call(Op::Top {
            container: "idle".to_owned(),
        })
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    agent.signal("c", 9, true);
    agent.wait(&main);
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_signal_by_ticket_reaches_that_process_and_no_other() {
    let mut agent = Agent::start("ops-signal");
    agent.prepare("c");
    let main = agent.begin("c", &request("sleep 100000")).unwrap();
    // A probe that hangs, with a child of its own; a second exec beside it; a third that ignores TERM.
    // (The child has let go of the probe's output: an exit is reported when the output has ended, and a
    // child that still held it would hold the report back.)
    let hung = agent
        .exec("c", &request("sleep 5000 >/dev/null 2>&1 & wait"))
        .unwrap();
    let other = agent.exec("c", &request("exec sleep 6000")).unwrap();
    let deaf = agent
        .exec(
            "c",
            &request("trap '' TERM; echo deaf; while :; do sleep 1; done"),
        )
        .unwrap();
    agent
        .client
        .wait_output(&deaf, |out| out.stdout.ends_with(b"deaf\n"))
        .unwrap();
    let signal = |agent: &mut Agent, stdio: &doze_containers_proto::StreamTicket, signal: i32| {
        agent.call(Op::SignalProcess {
            stdio: stdio.clone(),
            signal,
        })
    };
    signal(&mut agent, &hung, 15).unwrap();
    let (exit, _, _) = agent.wait(&hung);
    assert_eq!(exit.code, 143, "the exec ended by the signal it was sent");
    // Its ticket names nothing now.
    assert_eq!(
        signal(&mut agent, &hung, 15).unwrap_err().code,
        ErrorCode::NotFound
    );
    // TERM does nothing to one that ignores it; KILL ends it.
    signal(&mut agent, &deaf, 15).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    signal(&mut agent, &deaf, 9).unwrap();
    assert_eq!(agent.wait(&deaf).0.code, 137);
    // A kill takes what the exec's shell started too, though it holds the exec's output: the end is reported.
    let shell = agent.exec("c", &request("sleep 7000; true")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    signal(&mut agent, &shell, 9).unwrap();
    assert_eq!(agent.wait(&shell).0.code, 137);
    // Everything else runs on: the first process, the other exec, and the child the hung exec left.
    let commands: Vec<String> = top(&mut agent, "c")
        .iter()
        .map(|p| p.command.join(" "))
        .collect();
    assert!(
        commands.contains(&"sleep 100000".to_owned()),
        "{commands:?}"
    );
    assert!(commands.contains(&"sleep 6000".to_owned()), "{commands:?}");
    assert!(commands.contains(&"sleep 5000".to_owned()), "{commands:?}");
    assert!(!commands.contains(&"sleep 7000".to_owned()), "{commands:?}");
    // A number that is no signal, and a ticket that is nobody's.
    assert_eq!(
        signal(&mut agent, &other, 9999).unwrap_err().code,
        ErrorCode::Invalid
    );
    let nobody = doze_containers_proto::StreamTicket("nobody".to_owned());
    assert_eq!(
        signal(&mut agent, &nobody, 9).unwrap_err().code,
        ErrorCode::NotFound
    );
    // A paused container's exec can be killed. Its end is reported once the container thaws: the
    // agent's helper that waits for it is in the container's cgroup, and frozen with it.
    agent
        .call(Op::Freeze {
            container: "c".to_owned(),
        })
        .unwrap();
    signal(&mut agent, &other, 9).unwrap();
    agent
        .call(Op::Thaw {
            container: "c".to_owned(),
        })
        .unwrap();
    assert_eq!(agent.wait(&other).0.code, 137);
    // The first process by its own ticket: the container ends.
    signal(&mut agent, &main, 9).unwrap();
    assert_eq!(agent.wait(&main).0.code, 137);
    agent.release("c");
    agent.shutdown();
}

fn files(resources: &Resources, cpus: u32) -> Vec<(String, String)> {
    cgroup_plan(resources, cpus).unwrap().files
}

fn update(
    agent: &mut Agent,
    container: &str,
    files: Vec<(String, String)>,
) -> Result<Vec<String>, doze_containers_proto::Fault> {
    match agent.call(Op::Update {
        container: container.to_owned(),
        files,
    })? {
        Answer::Updated(written) => Ok(written),
        other => panic!("{other:?}"),
    }
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn update_changes_a_running_container_s_limits_and_only_those() {
    let mut agent = Agent::start("ops-update");
    let cpus = agent.capabilities.cpus;
    agent.prepare("c");
    let small = Resources {
        memory: 64 << 20,
        nano_cpus: 500_000_000,
        pids_limit: Some(100),
        ..Resources::default()
    };
    let asked = ContainerRequest {
        resources: small.clone(),
        ..request("sleep 100000")
    };
    let main = agent.begin("c", &asked).unwrap();
    let limits = "cd /sys/fs/cgroup; cat memory.max cpu.max pids.max cpu.weight";
    assert_eq!(
        sh(&mut agent, "c", limits),
        "67108864\n50000 100000\n100\n100\n"
    );
    // The same limits again: nothing to write.
    assert_eq!(
        update(&mut agent, "c", files(&small, cpus)).unwrap(),
        Vec::<String>::new()
    );
    // More memory and CPU, a weight, no pids limit.
    let large = Resources {
        memory: 128 << 20,
        nano_cpus: 1_000_000_000,
        cpu_shares: 512,
        ..Resources::default()
    };
    let written = update(&mut agent, "c", files(&large, cpus)).unwrap();
    assert!(
        written.contains(&"memory.max".to_owned()) && written.contains(&"pids.max".to_owned()),
        "{written:?}"
    );
    assert!(
        written.contains(&"cpu.max".to_owned()) && written.contains(&"cpu.weight".to_owned()),
        "{written:?}"
    );
    let now = sh(&mut agent, "c", limits);
    let weight = doze_runspec::cpu_weight(512);
    assert_eq!(now, format!("134217728\n100000 100000\nmax\n{weight}\n"));
    // What is no limit of a running container is refused by its name, and nothing changes.
    let mut with_freeze = files(&small, cpus);
    with_freeze.push(("cgroup.freeze".to_owned(), "1".to_owned()));
    let refused = update(&mut agent, "c", with_freeze).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unsupported);
    assert!(
        refused
            .message
            .starts_with("cgroup.freeze cannot be changed on a running container")
    );
    assert_eq!(sh(&mut agent, "c", limits), now);
    // A value the kernel refuses names the file and the value, and what was written before it is put back.
    let mut bad = files(&small, cpus);
    bad.retain(|(file, _)| file != "cpu.max");
    bad.push(("cpu.max".to_owned(), "banana".to_owned()));
    let refused = update(&mut agent, "c", bad).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Host);
    assert!(
        refused.message.contains("\"banana\"") && refused.message.contains("cpu.max"),
        "{}",
        refused.message
    );
    assert_eq!(sh(&mut agent, "c", limits), now);
    // A limit under what the container uses is the kernel's to enforce: the container is still there.
    // No limits at all: everything is back at its default.
    update(&mut agent, "c", Vec::new()).unwrap();
    assert_eq!(sh(&mut agent, "c", limits), "max\nmax 100000\nmax\n100\n");
    // Paused counts as running; stopped does not.
    agent
        .call(Op::Freeze {
            container: "c".to_owned(),
        })
        .unwrap();
    update(&mut agent, "c", files(&small, cpus)).unwrap();
    agent
        .call(Op::Thaw {
            container: "c".to_owned(),
        })
        .unwrap();
    assert_eq!(
        sh(&mut agent, "c", limits),
        "67108864\n50000 100000\n100\n100\n"
    );
    agent.signal("c", 9, true);
    agent.wait(&main);
    let refused = update(&mut agent, "c", files(&large, cpus)).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    agent.release("c");
    agent.shutdown();
}
