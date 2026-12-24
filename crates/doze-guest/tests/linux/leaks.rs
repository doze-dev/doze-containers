//! Nothing accumulates: mounts, cgroups, descriptors, processes and zombies are counted before and after.

use std::collections::BTreeSet;
use std::path::Path;

use doze_containers_proto::guest::Op;
use doze_runspec::ContainerRequest;

use crate::{Agent, request, rootfs};

/// Everything of the agent's that a leak would show up in.
#[derive(Debug, PartialEq, Eq)]
struct Census {
    mounts: usize,
    fds: BTreeSet<String>,
    cgroups: Vec<String>,
    state: Vec<String>,
    threads: usize,
    children: Vec<String>,
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn census(agent: &Agent) -> Census {
    let proc_dir = format!("/proc/{}", agent.pid());
    let fds = names(Path::new(&format!("{proc_dir}/fd")))
        .into_iter()
        .map(|fd| {
            format!(
                "{fd} -> {}",
                std::fs::read_link(format!("{proc_dir}/fd/{fd}"))
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            )
        })
        .collect();
    let mut children = Vec::new();
    for task in names(Path::new(&format!("{proc_dir}/task"))) {
        let list =
            std::fs::read_to_string(format!("{proc_dir}/task/{task}/children")).unwrap_or_default();
        for child in list.split_whitespace() {
            let stat = std::fs::read_to_string(format!("/proc/{child}/stat")).unwrap_or_default();
            children.push(stat.split(' ').take(3).collect::<Vec<_>>().join(" "));
        }
    }
    Census {
        mounts: std::fs::read_to_string(format!("{proc_dir}/mountinfo"))
            .unwrap()
            .lines()
            .count(),
        fds,
        cgroups: names(&agent.cgroup)
            .into_iter()
            .filter(|n| agent.cgroup.join(n).is_dir())
            .collect(),
        state: names(&agent.state.join("c")),
        threads: names(Path::new(&format!("{proc_dir}/task"))).len(),
        children,
    }
}

/// The agent's threads wind down a moment after the last exit is reported; give them that moment.
fn settled(agent: &Agent, want: &Census) -> Census {
    let mut now = census(agent);
    for _ in 0..300 {
        if now == *want {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        now = census(agent);
    }
    now
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn two_hundred_cycles_leak_nothing() {
    let mut agent = Agent::start("cycles");
    // One cycle first: whatever is made once and kept (there should be nothing) is in the baseline.
    agent.run("warm", &request("true"));
    let before = census(&agent);
    assert_eq!(before.cgroups, Vec::<String>::new());
    assert_eq!(before.state, Vec::<String>::new());
    assert_eq!(before.children, Vec::<String>::new());
    for n in 0..200 {
        let id = format!("c{n}");
        let (exit, out, _) = match n % 4 {
            0 => agent.run(&id, &request("echo hi")),
            1 => agent.run(
                &id,
                &ContainerRequest {
                    tty: true,
                    ..request("echo hi")
                },
            ),
            2 => agent.run(
                &id,
                &ContainerRequest {
                    init: Some(true),
                    user: Some("app".into()),
                    ..request("echo hi")
                },
            ),
            _ => {
                // A start that fails, then one that works, then an exec, then a kill.
                agent.prepare(&id);
                agent
                    .begin(
                        &id,
                        &ContainerRequest {
                            command: Some(vec!["nosuch".into()]),
                            ..Default::default()
                        },
                    )
                    .unwrap_err();
                let main = agent.begin(&id, &request("echo hi; sleep 100")).unwrap();
                let side = agent.exec(&id, &request("true")).unwrap();
                agent.wait(&side);
                agent.signal(&id, 9, true);
                let done = agent.wait(&main);
                agent.release(&id);
                (
                    doze_guest::client::Exit {
                        code: 0,
                        oom: false,
                        dropped_bytes: 0,
                    },
                    done.1,
                    done.2,
                )
            }
        };
        assert_eq!(exit.code, 0, "cycle {n}");
        assert!(out.starts_with("hi"), "cycle {n}: {out:?}");
        agent.client.output.clear();
        agent.client.exits.clear();
    }
    let after = settled(&agent, &before);
    assert_eq!(after, before, "after 200 cycles");
    let mine = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
    assert!(
        !mine.contains("doze-guest-test/cycles"),
        "no mount of the agent's is left:\n{mine}"
    );
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn prepare_is_undone_exactly() {
    let mut agent = Agent::start("undo");
    let mounts = || {
        std::fs::read_to_string("/proc/self/mountinfo")
            .unwrap()
            .lines()
            .filter(|l| l.contains("doze-guest-test/undo"))
            .count()
    };
    assert_eq!(mounts(), 0);
    agent.prepare("a");
    agent.prepare_layers("b", &[rootfs()], true).unwrap();
    assert_eq!(
        mounts(),
        3,
        "an overlay each; and for the read-only one, the small tmpfs its mount points are made on"
    );
    let on_disk = |name: &str| Agent::data("undo").join("containers").join(name);
    assert!(
        on_disk("a").join("upper").is_dir(),
        "the writable layer is on the data disk"
    );
    assert!(!on_disk("b").exists(), "a read-only root has none there");
    assert!(agent.state.join("c/a/root/bin/sh").exists());
    // Twice is refused, and changes nothing.
    assert_eq!(
        agent
            .prepare_layers("a", &[rootfs()], false)
            .unwrap_err()
            .code,
        doze_containers_proto::ErrorCode::Unchanged
    );
    assert_eq!(mounts(), 3);
    // A prepare that fails half way leaves nothing: the second layer does not exist.
    let fault = agent
        .prepare_layers("bad", &[rootfs(), "/no/such/layer".into()], false)
        .unwrap_err();
    assert!(
        fault.message.contains("/no/such/layer"),
        "{}",
        fault.message
    );
    assert_eq!(mounts(), 3);
    assert!(!agent.state.join("c/bad").exists());
    agent.release("a");
    agent.release("b");
    assert_eq!(mounts(), 0);
    assert_eq!(names(&agent.state.join("c")), Vec::<String>::new());
    assert_eq!(
        names(&Agent::data("undo").join("containers")),
        Vec::<String>::new(),
        "and nothing of them on the data disk"
    );
    assert_eq!(
        agent
            .call(Op::Release {
                container: "a".into(),
                volumes: Vec::new(),
            })
            .unwrap_err()
            .code,
        doze_containers_proto::ErrorCode::NotFound
    );
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn more_layers_than_one_option_string_holds() {
    // 300 layers: their paths together are several pages of text, which mount(2)'s one page of options could not
    // carry. Each layer has its own file and a shared one; the top layer's copy of the shared one must win.
    let base = Path::new("/run/doze-guest-test/many-layers");
    let mut layers = vec![rootfs()];
    for n in 0..300 {
        let dir = base.join(format!("layer-number-{n:04}"));
        std::fs::create_dir_all(dir.join("stack")).unwrap();
        std::fs::write(dir.join("stack").join(format!("own-{n}")), "").unwrap();
        std::fs::write(dir.join("stack/shared"), format!("{n}\n")).unwrap();
        layers.push(dir.display().to_string());
    }
    assert!(layers.iter().map(String::len).sum::<usize>() > 2 * 4096);
    let mut agent = Agent::start("many");
    agent
        .prepare_layers("c", &layers, false)
        .unwrap_or_else(|fault| panic!("{}", fault.message));
    let stdio = agent
        .begin(
            "c",
            &request("ls /stack | wc -l; cat /stack/shared; ls /bin/sh"),
        )
        .unwrap();
    let (exit, out, err) = agent.wait(&stdio);
    assert_eq!(
        (exit.code, out.as_str()),
        (0, "301\n299\n/bin/sh\n"),
        "{err}"
    );
    agent.release("c");
    agent.shutdown();
}

/// The interfaces on `bridge`, as `ip` lists them.
fn links_on(bridge: &str) -> Vec<String> {
    let out = std::process::Command::new("ip")
        .args(["-o", "link", "show", "master", bridge])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

/// A program that cannot be run (a mistyped command) fails after its network was attached. Nothing of that
/// network may stay: an interface left on the bridge keeps answering for an address the engine has given back
/// and will hand to the next container.
#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_start_that_fails_leaves_no_interface_on_its_network() {
    use doze_containers_proto::guest::NetworkSpec;
    use doze_runspec::net::{Cidr, Interface, Mac, NetPlan};
    let mut agent = Agent::start("failed-start-net");
    let bridge = "dzt-failed";
    let spec = NetworkSpec {
        name: "n".into(),
        bridge: bridge.into(),
        addresses: vec![Cidr::new("10.253.0.1".parse().unwrap(), 24).unwrap()],
        mtu: 1500,
        inter_container: true,
    };
    agent.call(Op::NetworkCreate(spec)).unwrap();
    let net = || NetPlan {
        interfaces: vec![Interface {
            name: "eth0".into(),
            network: "n".into(),
            bridge: bridge.into(),
            mac: Mac::from_random([1, 2, 3, 4, 5, 6]),
            mtu: 1500,
            addresses: vec![Cidr::new("10.253.0.2".parse().unwrap(), 24).unwrap()],
        }],
        ..NetPlan::default()
    };
    let start = |agent: &mut Agent, id: &str, command: &str| {
        let request = ContainerRequest {
            command: Some(vec![command.into()]),
            ..Default::default()
        };
        let plan = agent.spec(id, &request).with_net(net());
        agent.prepare(id);
        let stdio = agent.ticket();
        agent.client.start(id, plan, &stdio).map(|_| stdio)
    };

    let fault = start(&mut agent, "bad", "nosuch").unwrap_err();
    assert_eq!(fault.exit_code, Some(127), "{}", fault.message);
    // The kernel takes the pair away once the namespace's last holder has let go: a moment later.
    let mut left = links_on(bridge);
    for _ in 0..300 {
        if left.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        left = links_on(bridge);
    }
    assert_eq!(left, Vec::<String>::new(), "the failed start's interface");

    // The same address, given to the next container, is that container's alone.
    let stdio = start(&mut agent, "good", "true").unwrap();
    let (exit, _, _) = agent.wait(&stdio);
    assert_eq!(exit.code, 0);
    agent.release("bad");
    agent.release("good");
    agent.call(Op::NetworkRemove { name: "n".into() }).unwrap();
    agent.shutdown();
}

/// Something may hold an ended container's network namespace open for long: a socket in it whose other end, on the Mac,
/// has not hung up. The engine has given its address back by then, and an interface that stayed on the bridge would
/// answer for it: the next container's connections went to the dead one, and were refused.
#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn an_ended_containers_interface_goes_while_its_namespace_is_still_held() {
    use doze_containers_proto::guest::NetworkSpec;
    use doze_runspec::net::{Cidr, Interface, Mac, NetPlan};
    let mut agent = Agent::start("held-net");
    let bridge = "dzt-held";
    let spec = NetworkSpec {
        name: "n".into(),
        bridge: bridge.into(),
        addresses: vec![Cidr::new("10.251.0.1".parse().unwrap(), 24).unwrap()],
        mtu: 1500,
        inter_container: true,
    };
    agent.call(Op::NetworkCreate(spec)).unwrap();
    let net = NetPlan {
        interfaces: vec![Interface {
            name: "eth0".into(),
            network: "n".into(),
            bridge: bridge.into(),
            mac: Mac::from_random([1, 2, 3, 4, 5, 8]),
            mtu: 1500,
            addresses: vec![Cidr::new("10.251.0.2".parse().unwrap(), 24).unwrap()],
        }],
        ..NetPlan::default()
    };
    let plan = agent.spec("c", &request("sleep 100")).with_net(net);
    agent.prepare("c");
    let stdio = agent.ticket();
    let pid = agent.client.start("c", plan, &stdio).unwrap();
    let held = std::fs::File::open(format!("/proc/{pid}/ns/net")).unwrap();
    assert_eq!(links_on(bridge).len(), 1, "its interface is on the bridge");

    agent.signal("c", 9, true);
    let _ = agent.wait(&stdio);
    // Not a moment later: the engine gives the address to the next container as soon as it hears of the exit.
    assert_eq!(links_on(bridge), Vec::<String>::new(), "after its exit");

    drop(held);
    agent.release("c");
    agent.call(Op::NetworkRemove { name: "n".into() }).unwrap();
    agent.shutdown();
}

/// An exec that cannot be run (`docker exec c bash` in an image without bash, a health check whose program is
/// missing) fails by the same road as a failed start, with no network of its own. The running container's
/// network is not its to end: its DNS server, its address for connections and its counters stay.
#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn an_exec_that_fails_leaves_the_running_containers_network_held() {
    use doze_containers_proto::guest::NetworkSpec;
    use doze_runspec::net::{Cidr, Interface, Mac, NetPlan};
    let mut agent = Agent::start("failed-exec-net");
    let bridge = "dzt-exec";
    let spec = NetworkSpec {
        name: "n".into(),
        bridge: bridge.into(),
        addresses: vec![Cidr::new("10.252.0.1".parse().unwrap(), 24).unwrap()],
        mtu: 1500,
        inter_container: true,
    };
    agent.call(Op::NetworkCreate(spec)).unwrap();
    let net = NetPlan {
        interfaces: vec![Interface {
            name: "eth0".into(),
            network: "n".into(),
            bridge: bridge.into(),
            mac: Mac::from_random([1, 2, 3, 4, 5, 7]),
            mtu: 1500,
            addresses: vec![Cidr::new("10.252.0.2".parse().unwrap(), 24).unwrap()],
        }],
        ..NetPlan::default()
    };
    let plan = agent
        .spec("c", &request("while :; do sleep 0.05; done"))
        .with_net(net);
    agent.prepare("c");
    let stdio = agent.ticket();
    agent.client.start("c", plan, &stdio).unwrap();
    assert!(
        agent.stats("c").rx_bytes.is_some(),
        "a running container on a network has counters"
    );

    let missing = ContainerRequest {
        command: Some(vec!["nosuch".into()]),
        ..Default::default()
    };
    let fault = agent.exec("c", &missing).unwrap_err();
    assert_eq!(fault.exit_code, Some(127), "{}", fault.message);

    assert!(
        agent.stats("c").rx_bytes.is_some(),
        "the failed exec took the container's network away"
    );
    assert_eq!(links_on(bridge).len(), 1, "its interface is on the bridge");

    agent.signal("c", 9, true);
    let _ = agent.wait(&stdio);
    agent.release("c");
    agent.call(Op::NetworkRemove { name: "n".into() }).unwrap();
    agent.shutdown();
}
