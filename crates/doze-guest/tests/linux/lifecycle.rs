//! Exits, signals, memory, freezing and exec.

use std::time::Duration;

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, Op};
use doze_runspec::{ContainerRequest, Resources};

use crate::{Agent, lines, request};

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn exit_codes_signals_and_failures_to_start() {
    let mut agent = Agent::start("exits");
    for code in [0, 1, 7, 255] {
        let (exit, _, _) = agent.run("c", &request(&format!("exit {code}")));
        assert_eq!((exit.code, exit.oom), (code, false));
    }
    agent.prepare("c");
    let fault = agent
        .begin(
            "c",
            &ContainerRequest {
                command: Some(vec!["nosuch".into()]),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert_eq!(
        fault.message,
        "unable to start container process: exec: \"nosuch\": executable file not found in $PATH"
    );
    assert_eq!(
        (fault.code, fault.exit_code),
        (ErrorCode::NotFound, Some(127))
    );
    let fault = agent
        .begin(
            "c",
            &ContainerRequest {
                command: Some(vec!["/etc/passwd".into()]),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert_eq!(
        fault.message,
        "unable to start container process: exec: \"/etc/passwd\": permission denied"
    );
    assert_eq!(fault.exit_code, Some(126));
    let fault = agent
        .begin(
            "c",
            &ContainerRequest {
                command: Some(vec!["/etc".into()]),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(
        fault.message.contains("is a directory") && fault.exit_code == Some(126),
        "{}",
        fault.message
    );

    // Killed from outside: 128 plus the signal. A handler's exit code when there is one.
    let spin = agent.begin("c", &request("while :; do :; done")).unwrap();
    assert_eq!(
        agent
            .call(Op::Release {
                container: "c".into(),
                volumes: Vec::new(),
            })
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    agent.signal("c", 9, false);
    assert_eq!(agent.wait(&spin).0.code, 137);
    let trap = agent
        .begin(
            "c",
            &request("trap 'echo got; exit 3' TERM; echo up; while :; do sleep 0.05; done"),
        )
        .unwrap();
    agent
        .client
        .wait_output(&trap, |o| o.stdout.starts_with(b"up"))
        .unwrap();
    agent.signal("c", 15, false);
    let (exit, out, _) = agent.wait(&trap);
    assert_eq!((exit.code, out.as_str()), (3, "up\ngot\n"));
    assert_eq!(
        agent
            .call(Op::Signal {
                container: "c".into(),
                signal: 15,
                all: false
            })
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );

    // To all: every process in the cgroup, with SIGKILL through cgroup.kill and any other signal one by one.
    let many = agent
        .begin("c", &request("sleep 100 & sleep 100 & echo up; wait"))
        .unwrap();
    agent
        .client
        .wait_output(&many, |o| !o.stdout.is_empty())
        .unwrap();
    assert_eq!(agent.stats("c").pids, 3);
    agent.signal("c", 9, true);
    assert_eq!(agent.wait(&many).0.code, 137);
    let many = agent.begin("c", &request("trap 'exit 5' USR1; sh -c 'trap \"exit 6\" USR1; while :; do sleep 0.05; done' & echo up; while :; do sleep 0.05; done")).unwrap();
    agent
        .client
        .wait_output(&many, |o| !o.stdout.is_empty())
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    agent.signal("c", 10, true);
    assert_eq!(agent.wait(&many).0.code, 5);

    // With an init: the program is not process 1, a signal is passed on, and orphans are reaped.
    let init = ContainerRequest {
        init: Some(true),
        ..request(
            "echo $$; (sleep 0.1 &) ; sleep 0.3; grep -l '^State:.Z' /proc/[0-9]*/status | wc -l; sleep 100",
        )
    };
    let with_init = agent.begin("c", &init).unwrap();
    agent
        .client
        .wait_output(&with_init, |o| {
            o.stdout.iter().filter(|b| **b == b'\n').count() >= 2
        })
        .unwrap();
    agent.signal("c", 15, false);
    let (exit, out, _) = agent.wait(&with_init);
    assert_eq!(exit.code, 143);
    assert_ne!(lines(&out)[0], "1");
    assert_eq!(lines(&out)[1], "0", "the init reaped the orphan: {out}");
    agent.release("c");
    agent.shutdown();
}

/// Asked to end by an engine that has lost its record, a container that hears nothing is killed once it has had the time of
/// its own start.
#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn one_asked_by_its_own_rule_is_killed_after_its_own_time() {
    let mut agent = Agent::start("ownrule");
    agent.prepare("c");
    let deaf = agent
        .begin(
            "c",
            &request("trap '' TERM; echo up; while :; do sleep 0.05; done"),
        )
        .unwrap();
    agent
        .client
        .wait_output(&deaf, |o| o.stdout.starts_with(b"up"))
        .unwrap();
    let asked = std::time::Instant::now();
    agent.signal("c", doze_guest::agent::OWN_STOP, false);
    assert_eq!(agent.wait(&deaf).0.code, 137);
    assert!(asked.elapsed() < Duration::from_secs(30));
    agent.release("c");
    agent.shutdown();
}

/// Three looks in a row, as the engine takes them before a sleep's signal, within its patience: whether the agent is sure
/// that SIGTERM would be thrown away.
fn surely_unheard(agent: &mut Agent) -> bool {
    let mut row = 0;
    for _ in 0..50 {
        let look = agent.call(Op::Signal {
            container: "c".into(),
            signal: -15,
            all: false,
        });
        match look {
            Ok(Answer::Processes(it)) if it.is_empty() => row = 0,
            Ok(Answer::Processes(it)) => {
                assert!(it.len() == 1 && it[0].container_pid == 1, "{it:?}");
                row += 1;
            }
            other => {
                assert_eq!(other, Ok(Answer::Done {}));
                return false;
            }
        }
        if row == 3 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

/// Our own init waits for its signals by hand, and reads in `/proc` as a process that would never know of one. Judged by
/// that, it was killed with everything behind it, a database that was never asked included.
#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_signal_is_said_to_be_thrown_away_only_where_it_is() {
    let mut agent = Agent::start("unheard");
    agent.prepare("c");
    let up = |agent: &mut Agent, script: &str, init: bool| {
        let run = agent
            .begin(
                "c",
                &ContainerRequest {
                    init: Some(init),
                    ..request(script)
                },
            )
            .unwrap();
        agent
            .client
            .wait_output(&run, |o| o.stdout.starts_with(b"up"))
            .unwrap();
        // The shell is on its way from the word to its wait.
        std::thread::sleep(Duration::from_millis(100));
        run
    };
    let traps = "trap 'echo got; exit 3' TERM; echo up; while :; do sleep 0.05; done";
    for init in [false, true] {
        let run = up(&mut agent, traps, init);
        for _ in 0..20 {
            assert!(!surely_unheard(&mut agent), "init: {init}");
        }
        agent.signal("c", 15, false);
        let (exit, out, _) = agent.wait(&run);
        assert_eq!((exit.code, out.as_str()), (3, "up\ngot\n"), "init: {init}");
    }
    // No handler, and the first process: asking sends nothing, and the signal itself changes nothing.
    let deaf = up(&mut agent, "echo up; sleep 100; exit 4", false);
    assert!(surely_unheard(&mut agent));
    agent.signal("c", 15, false);
    assert!(surely_unheard(&mut agent), "it runs on");
    agent.signal("c", 9, true);
    assert_eq!(agent.wait(&deaf).0.code, 137);
    // It ignores the signal itself.
    let ignores = up(
        &mut agent,
        "trap '' TERM; echo up; sleep 100; exit 4",
        false,
    );
    assert!(surely_unheard(&mut agent));
    agent.signal("c", 9, true);
    agent.wait(&ignores);
    agent.release("c");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_container_over_its_memory_is_killed_and_reported_as_oom() {
    let mut agent = Agent::start("oom");
    let small = ContainerRequest {
        resources: Resources {
            memory: 16 << 20,
            memory_swap: 16 << 20,
            ..Default::default()
        },
        ..request("tail /dev/zero")
    };
    let (exit, _, _) = agent.run("c", &small);
    assert_eq!((exit.code, exit.oom), (137, true));
    // The flag is this run's: the same container, started again and exiting by itself, is not an OOM.
    agent.prepare("c");
    let stdio = agent.begin("c", &small).unwrap();
    assert!(agent.wait(&stdio).0.oom);
    let stdio = agent.begin("c", &request("exit 4")).unwrap();
    let (exit, _, _) = agent.wait(&stdio);
    assert_eq!((exit.code, exit.oom), (4, false));
    agent.release("c");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn freeze_stops_the_cpu_and_thaw_starts_it() {
    let mut agent = Agent::start("freeze");
    agent.prepare("c");
    let spin = agent.begin("c", &request("while :; do :; done")).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    agent
        .call(Op::Freeze {
            container: "c".into(),
        })
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(agent.cgroup.join("c/cgroup.events"))
            .unwrap()
            .lines()
            .find(|l| l.starts_with("frozen")),
        Some("frozen 1")
    );
    let frozen = agent.stats("c").cpu_usec;
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        agent.stats("c").cpu_usec,
        frozen,
        "no CPU time while frozen"
    );
    assert!(frozen > 100_000);
    assert_eq!(
        agent
            .call(Op::Freeze {
                container: "c".into()
            })
            .unwrap_err()
            .code,
        ErrorCode::Unchanged
    );
    assert_eq!(
        agent.exec("c", &request("true")).unwrap_err().code,
        ErrorCode::Conflict
    );
    agent
        .call(Op::Thaw {
            container: "c".into(),
        })
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        agent.stats("c").cpu_usec > frozen + 100_000,
        "it runs again"
    );
    // A frozen container can still be killed.
    agent
        .call(Op::Freeze {
            container: "c".into(),
        })
        .unwrap();
    agent.signal("c", 9, true);
    assert_eq!(agent.wait(&spin).0.code, 137);
    agent.release("c");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn exec_joins_a_running_container() {
    let mut agent = Agent::start("exec");
    agent.prepare("c");
    let main = agent
        .begin(
            "c",
            &ContainerRequest {
                hostname: Some("joined".into()),
                ..request("echo marker > /tmp/seen; while :; do sleep 0.05; done")
            },
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let inside = agent.exec("c", &request("hostname; cat /tmp/seen; tr '\\0' ' ' < /proc/1/cmdline | cut -c1-10; echo $$; cat /proc/self/cgroup; readlink /proc/self/ns/net; readlink /proc/1/ns/net; grep CapEff /proc/self/status | tr -d '\\t'")).unwrap();
    let (exit, out, err) = agent.wait(&inside);
    let got = lines(&out);
    assert_eq!(exit.code, 0, "{err}");
    assert_eq!(&got[..3], ["joined", "marker", "/bin/sh -c"], "{out}");
    assert_ne!(got[3], "1");
    assert_eq!(got[4], "0::/", "in the container's cgroup");
    assert_eq!(got[5], got[6], "in its network namespace");
    assert_eq!(got[7], "CapEff:00000000a80425fb");
    assert_eq!(
        agent.stats("c").pids,
        2,
        "the exec has gone from the cgroup"
    );
    let user = agent
        .exec(
            "c",
            &ContainerRequest {
                user: Some("app".into()),
                working_dir: Some("/tmp".into()),
                ..request("id -u; pwd; exit 9")
            },
        )
        .unwrap();
    let (exit, out, _) = agent.wait(&user);
    assert_eq!((exit.code, out.as_str()), (9, "1000\n/tmp\n"));
    let fault = agent
        .exec(
            "c",
            &ContainerRequest {
                command: Some(vec!["nosuch".into()]),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert_eq!(fault.exit_code, Some(127));
    let fault = agent
        .exec(
            "c",
            &ContainerRequest {
                working_dir: Some("/not/there".into()),
                ..request("true")
            },
        )
        .unwrap_err();
    assert!(fault.message.contains("chdir to cwd"), "{}", fault.message);
    // An exec that outlives the container dies with it, and both exits are reported.
    let long = agent.exec("c", &request("sleep 100")).unwrap();
    agent.signal("c", 9, false);
    assert_eq!(agent.wait(&main).0.code, 137);
    assert_eq!(agent.wait(&long).0.code, 137);
    agent.release("c");
    agent.shutdown();
}

/// A process that ends within a millisecond of its start: its `exited` never comes before the answer to the
/// `start` that made it (an engine learns of the process from that answer, and would drop an end it has not
/// been told of the beginning of). 200 containers that run `true`.
#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn an_exit_never_comes_before_the_answer_to_its_start() {
    let mut agent = Agent::start("quick-exit");
    for n in 0..200 {
        let name = format!("q{n}");
        agent.prepare(&name);
        let stdio = agent
            .begin(&name, &request("true"))
            .unwrap_or_else(|f| panic!("{name}: {}", f.message));
        assert_eq!(agent.client.wait_exit(&stdio).unwrap().code, 0, "{name}");
        agent.release(&name);
    }
    let mut started = 0usize;
    let mut exited = 0usize;
    for arrival in &agent.client.arrivals {
        if arrival.ends_with(" started") {
            started += 1;
        } else if arrival.starts_with("exited ") {
            exited += 1;
            assert!(
                exited <= started,
                "an exit came before the answer to its start: {:?}",
                agent.client.arrivals
            );
        }
    }
    assert_eq!((started, exited), (200, 200));
    agent.shutdown();
}
