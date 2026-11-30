//! A container that makes cgroups of its own under its cgroup, as BuildKit's entrypoint does: it moves itself
//! to a child `/init` and turns controllers on for its children. An `exec` then cannot go into the container's
//! own cgroup (cgroup v2: no processes in a cgroup that hands controllers to its children) and goes where the
//! first process is, as runc puts it.

use doze_containers_proto::guest::{Answer, Op};
use doze_runspec::{ContainerRequest, Resources, cgroup_plan};

use crate::{Agent, request};

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn an_exec_into_a_container_that_nested_its_cgroup_goes_where_its_first_process_is() {
    let mut agent = Agent::start("nested");
    let cpus = agent.capabilities.cpus;
    agent.prepare("c");
    let asked = ContainerRequest {
        privileged: true,
        resources: Resources {
            memory: 128 << 20,
            ..Resources::default()
        },
        ..request(
            "mkdir -p /sys/fs/cgroup/init && echo $$ > /sys/fs/cgroup/init/cgroup.procs && echo +pids > /sys/fs/cgroup/cgroup.subtree_control && echo nested; exec sleep 1000",
        )
    };
    let main = agent.begin("c", &asked).unwrap();
    agent
        .client
        .wait_output(&main, |o| o.stdout.ends_with(b"nested\n"))
        .unwrap();

    // The exec: refused before with "clone3: Resource busy".
    let stdio = agent
        .exec("c", &request("echo exec-ok; cat /proc/self/cgroup"))
        .unwrap();
    let (exit, out, err) = agent.wait(&stdio);
    assert_eq!(
        (exit.code, out.as_str()),
        (0, "exec-ok\n0::/init\n"),
        "{err}"
    );
    // Twice more, and one that stays: each lands in /init.
    let long = agent.exec("c", &request("sleep 300")).unwrap();
    // Every process of the container is in /init now, the agent's helpers of the execs included; none is left
    // in the container's own cgroup, which the kernel would not allow.
    let script = "wc -l < /sys/fs/cgroup/init/cgroup.procs; wc -l < /sys/fs/cgroup/cgroup.procs";
    let stdio = agent.exec("c", &request(script)).unwrap();
    let (_, counts, _) = agent.wait(&stdio);
    let counts: Vec<u32> = counts
        .split_whitespace()
        .filter_map(|n| n.parse().ok())
        .collect();
    assert!(
        counts.len() == 2 && counts[0] >= 3 && counts[1] == 0,
        "{counts:?}"
    );

    // `top` finds them in the nested cgroup, `stats` counts them, `update` still applies to the container.
    let Ok(Answer::Processes(all)) = agent.call(Op::Top {
        container: "c".into(),
    }) else {
        panic!()
    };
    assert_eq!(all.len(), 2, "{all:?}");
    let Ok(Answer::Stats(stats)) = agent.call(Op::Stats) else {
        panic!()
    };
    assert!(
        stats
            .iter()
            .any(|s| s.container == "c" && s.pids >= 2 && s.memory_bytes > 0),
        "{stats:?}"
    );
    let bigger = Resources {
        memory: 256 << 20,
        ..Resources::default()
    };
    let written = agent.call(Op::Update {
        container: "c".into(),
        files: cgroup_plan(&bigger, cpus).unwrap().files,
    });
    assert!(
        matches!(&written, Ok(Answer::Updated(files)) if files.iter().any(|f| f == "memory.max")),
        "{written:?}"
    );
    let stdio = agent
        .exec("c", &request("cat /sys/fs/cgroup/memory.max"))
        .unwrap();
    assert_eq!(agent.wait(&stdio).1, "268435456\n");

    // A signal to all reaches the nested processes too (not only SIGKILL's `cgroup.kill`): the exec ends.
    agent.signal("c", 15, true);
    assert_eq!(agent.client.wait_exit(&long).unwrap().code, 143);
    // The first process is the container's process 1, which a signal without a handler does not end.
    agent.signal("c", 9, true);
    assert_eq!(agent.wait(&main).0.code, 137);
    agent.release("c");
    agent.shutdown();
}
