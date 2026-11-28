//! The data disk under writable layers, many volumes, and a disk that is full.

use std::path::Path;

use doze_containers_proto::guest::{Answer, Op};
use doze_runspec::{ContainerRequest, Mount};

use crate::volumes::{create, volume, volumes, with};
use crate::{Agent, request};

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn the_writable_layer_survives_a_stop_a_start_and_a_new_agent() {
    let mut agent = Agent::start("layer-keeps");
    agent.prepare("c");
    let first = agent
        .begin(
            "c",
            &request("echo written-once > /kept; mkdir -p /a/b; echo deep > /a/b/c"),
        )
        .unwrap();
    assert_eq!(agent.wait(&first).0.code, 0);
    // Stop and start: the same container sees what it wrote.
    let second = agent
        .begin("c", &request("cat /kept /a/b/c; echo again >> /kept"))
        .unwrap();
    assert_eq!(agent.wait(&second).1, "written-once\ndeep\n");
    // The agent dies (killed, not shut down) and a new one is told about the container again.
    agent.child.kill().unwrap();
    agent.child.wait().unwrap();
    let mut agent = Agent::start("layer-keeps");
    agent.prepare("c");
    let third = agent.begin("c", &request("cat /kept")).unwrap();
    assert_eq!(agent.wait(&third).1, "written-once\nagain\n");
    // Release is what removes it.
    agent.release("c");
    agent.prepare("c");
    let fourth = agent
        .begin("c", &request("ls /kept 2>&1 | grep -c 'No such'"))
        .unwrap();
    assert_eq!(agent.wait(&fourth).1, "1\n");
    agent.release("c");
    assert_eq!(
        std::fs::read_dir(Agent::data("layer-keeps").join("containers"))
            .unwrap()
            .count(),
        0
    );
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_hundred_volumes_made_mounted_and_removed_leave_nothing() {
    let mut agent = Agent::start("vol-cycles");
    let data = Agent::data("vol-cycles");
    let fds = |agent: &Agent| {
        std::fs::read_dir(format!("/proc/{}/fd", agent.pid()))
            .unwrap()
            .count()
    };
    agent.run("warm", &request("true"));
    let before = fds(&agent);
    for n in 0..100 {
        let name = format!("v{n}");
        if n % 2 == 0 {
            create(&mut agent, &name);
        }
        let anonymous = Mount::Volume {
            name: None,
            target: "/etc".into(),
            read_only: false,
            nocopy: n % 3 == 0,
            subpath: None,
        };
        let out = agent.sh(
            "c",
            "echo data > /v/file; cat /v/file; ls /etc | wc -l",
            with(vec![volume(&name, "/v"), anonymous], ""),
        );
        assert!(out.starts_with("data\n"), "cycle {n}: {out}");
        agent.call(Op::VolumeRemove { name }).unwrap();
    }
    assert_eq!(
        std::fs::read_dir(data.join("volumes")).unwrap().count(),
        0,
        "no volume, no leftover"
    );
    assert_eq!(
        std::fs::read_dir(data.join("containers")).unwrap().count(),
        0
    );
    assert!(
        fds(&agent) <= before + 1,
        "descriptors {before} -> {}",
        fds(&agent)
    );
    let mounts = std::fs::read_to_string(format!("/proc/{}/mountinfo", agent.pid())).unwrap();
    assert!(!mounts.contains("vol-cycles/volumes"), "{mounts}");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_full_data_disk_is_the_containers_trouble_and_not_the_agents() {
    // A 96 MiB ext4 file system of its own, mounted as the data disk is: the blocks kept in reserve are for
    // CAP_SYS_RESOURCE only, which a container's root does not have.
    let mut agent = Agent::start_on("full", Path::new("/run/doze-guest-data-small/full"));
    agent.prepare("idle");
    let idle = agent
        .begin("idle", &request("while :; do sleep 0.05; done"))
        .unwrap();
    let (_, _, free_before) = volumes(&mut agent, false);

    let (exit, out, _) = agent.run("hog", &with(vec![volume("fill", "/v")], "dd if=/dev/zero of=/v/big bs=1M 2>&1 | grep -c 'No space left'; echo x > /v/more 2>&1 || echo refused; echo y > /on-the-layer 2>&1 || echo layer-refused"));
    assert_eq!(
        (exit.code, out.as_str()),
        (0, "1\nrefused\nlayer-refused\n"),
        "the container gets ENOSPC, in a volume and in its writable layer"
    );
    let (listed, disk, free) = volumes(&mut agent, true);
    assert!(
        free < 64 * 1024 && free_before > 60 << 20 && disk > free_before,
        "free for containers: {free_before} before, {free} now, of {disk}"
    );
    assert!(listed[0].bytes.unwrap() > 60 << 20, "{listed:?}");

    // The agent is alive and can still do its own work, out of the reserve: answer, exec, prepare, make a volume.
    assert!(matches!(agent.call(Op::Stats), Ok(Answer::Stats(stats)) if stats.len() == 1));
    let alive = agent.exec("idle", &request("echo still running")).unwrap();
    assert_eq!(agent.wait(&alive).1, "still running\n");
    create(&mut agent, "made-while-full");
    // A new container cannot be started while the disk is full if its mount points have to be made (this
    // image has no /etc/resolv.conf): the agent says why, in words, and is none the worse.
    agent.prepare("new");
    // (Whether there is room for three empty files depends on what the file system had put aside when the
    // disk filled; both outcomes are right, and a refusal must be this one.)
    match agent.begin("new", &request("true")) {
        Ok(started) => {
            agent.wait(&started);
        }
        Err(fault) => {
            assert!(
                fault.message.ends_with("no space left on device"),
                "{}",
                fault.message
            );
            assert_eq!(fault.exit_code, Some(125));
        }
    }
    agent.release("new");

    // Removing the volume gives the space back.
    agent
        .call(Op::VolumeRemove {
            name: "fill".into(),
        })
        .unwrap();
    let (_, _, free_after) = volumes(&mut agent, false);
    assert!(free_after > 60 << 20, "{free_after}");
    assert_eq!(
        agent.sh(
            "after",
            "echo fits > /file; cat /file",
            ContainerRequest::default()
        ),
        "fits\n"
    );
    agent.signal("idle", 9, true);
    agent.wait(&idle);
    agent.release("idle");
    agent
        .call(Op::VolumeRemove {
            name: "made-while-full".into(),
        })
        .unwrap();
    agent.shutdown();
}
