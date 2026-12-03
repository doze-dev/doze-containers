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

/// Waits for the next `disk` event and gives it.
fn disk_event(agent: &mut Agent, seen: usize) -> (bool, u64) {
    agent
        .client
        .until("a disk event", |client| client.disk.len() > seen)
        .unwrap();
    agent.client.disk[seen]
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
#[allow(clippy::too_many_lines)] // WHY: one scripted story of a disk that fills and is emptied, read top to bottom
fn a_full_data_disk_is_the_containers_trouble_and_not_the_agents() {
    // A 96 MiB ext4 file system of its own, mounted as the data disk is: the blocks kept in reserve are for
    // CAP_SYS_RESOURCE only, which a container's root does not have.
    let mut agent = Agent::start_on("full", Path::new("/run/doze-guest-data-small/full"));
    agent.prepare("idle");
    let idle = agent
        .begin("idle", &request("while :; do sleep 0.05; done"))
        .unwrap();
    let (_, disk, free_before) = volumes(&mut agent, false);
    let (full_under, room_from) = doze_guest::diskfull::marks(disk);
    assert!(agent.client.disk.is_empty(), "room is not news");

    // One container fills the disk and then goes on trying, as a program that logs does: whatever is freed
    // it takes at once. The fill ends in blocks: from Linux 6.16 ext4 writes a file in large folios, and a
    // `write` of 1 MiB is refused whole when less than a folio is left (7.0, 3 Dec: 10 blocks were still free
    // after `dd bs=1M` stopped, and the writes below took them; `diskfull-probe.sh`).
    agent.prepare("hog");
    let hog = agent
        .begin("hog", &with(vec![volume("fill", "/v")], "dd if=/dev/zero of=/v/big bs=1M 2>&1 | grep -c 'No space left'; dd if=/dev/zero of=/v/tail bs=4k 2>/dev/null; echo x > /v/more 2>&1 || echo refused; echo y > /on-the-layer 2>&1 || echo layer-refused; while :; do echo more >> /v/log 2>/dev/null; done"))
        .unwrap();
    agent
        .client
        .wait_output(&hog, |out| out.stdout.ends_with(b"layer-refused\n"))
        .unwrap();
    assert_eq!(
        agent.client.stdout(&hog),
        "1\nrefused\nlayer-refused\n",
        "the container gets ENOSPC, in a volume and in its writable layer"
    );
    // The engine is told, once.
    let (full, free_at_event) = disk_event(&mut agent, 0);
    assert!(full && free_at_event < full_under, "{free_at_event}");
    let (listed, _, free) = volumes(&mut agent, true);
    assert!(
        free < 64 * 1024 && free_before > 60 << 20 && disk > free_before,
        "free for containers: {free_before} before, {free} now, of {disk}"
    );
    assert!(listed[0].bytes.unwrap() > 60 << 20, "{listed:?}");

    // The agent is alive and can still do its own work, out of the reserve: answer, exec, prepare, make a volume.
    assert!(matches!(agent.call(Op::Stats), Ok(Answer::Stats(stats)) if stats.len() == 2));
    let alive = agent.exec("idle", &request("echo still running")).unwrap();
    assert_eq!(agent.wait(&alive).1, "still running\n");
    create(&mut agent, "made-while-full");
    // A new container starts, although its mount points have to be made (this image has no
    // /etc/resolv.conf, nothing at /a/new/place and no /work/dir) and the hog is still writing: the agent
    // makes them out of the reserve. It runs, and writes where there is room: a tmpfs, not the disk.
    let new = ContainerRequest {
        mounts: vec![volume("made-while-full", "/a/new/place")],
        tmpfs: [("/scratch".to_owned(), String::new())].into(),
        working_dir: Some("/work/dir".into()),
        ..request(
            "pwd; echo fits > /scratch/f; cat /scratch/f; ls -d /a/new/place /etc/resolv.conf; echo z > /on-the-layer 2>&1 || echo layer-refused; echo v > /a/new/place/f 2>&1 || echo volume-refused",
        )
    };
    let reserve_before = std::fs::read_dir("/run/doze-guest-data-small/full/containers")
        .unwrap()
        .count();
    let (exit, out, err) = agent.run("new", &new);
    assert_eq!(
        (exit.code, out.as_str()),
        (
            0,
            "/work/dir\nfits\n/a/new/place\n/etc/resolv.conf\nlayer-refused\nvolume-refused\n"
        ),
        "{err}"
    );
    // And again, and a second new one: the reserve is not a thing that works once.
    for n in 0..5 {
        let (exit, out, err) = agent.run(&format!("new{n}"), &new);
        assert_eq!(
            (exit.code, out.lines().next()),
            (0, Some("/work/dir")),
            "{n}: {err}"
        );
    }
    assert_eq!(
        std::fs::read_dir("/run/doze-guest-data-small/full/containers")
            .unwrap()
            .count(),
        reserve_before,
        "every released container gave back what it took"
    );
    assert_eq!(
        agent.client.disk.len(),
        1,
        "full was said once: {:?}",
        agent.client.disk
    );
    // What a start would copy into a new volume is the container's data, not the agent's: it gets no part of
    // the reserve, the start says so in Docker's way, and the reserve is there for the next container.
    agent.prepare("copies");
    let fault = agent
        .begin("copies", &with(vec![volume("copy-of-bin", "/bin")], "true"))
        .unwrap_err();
    assert!(
        fault.message.contains("No space left on device") && fault.exit_code == Some(125),
        "{fault:?}"
    );
    agent.release("copies");
    agent
        .call(Op::VolumeRemove {
            name: "copy-of-bin".into(),
        })
        .unwrap();
    let (exit, _, err) = agent.run("after-the-copy", &new);
    assert_eq!(exit.code, 0, "{err}");

    // Deleting data gives the space back, without a restart of anything: the hog's volume is removed once
    // the hog is gone, the engine is told there is room, and a container can write to the disk again.
    agent.signal("hog", 9, true);
    agent.wait(&hog);
    agent.release("hog");
    agent
        .call(Op::VolumeRemove {
            name: "fill".into(),
        })
        .unwrap();
    let (full, free_at_event) = disk_event(&mut agent, 1);
    assert!(!full && free_at_event >= room_from, "{free_at_event}");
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
    assert_eq!(agent.client.disk.len(), 2, "{:?}", agent.client.disk);
    agent.shutdown();
}
