//! Anonymous volumes as Docker has them: a name of 64 hex digits, listed, kept when the container is released
//! unless the release names them, removable and prunable like any volume.

use doze_containers_proto::guest::{Answer, Op, VolumeListing};
use doze_containers_proto::{ErrorCode, StreamTicket};
use doze_runspec::Mount;

use crate::volumes::{create, volume, volumes, with};
use crate::{Agent, request};

fn unnamed(target: &str) -> Mount {
    Mount::Volume {
        name: None,
        target: target.into(),
        read_only: false,
        nocopy: false,
        subpath: None,
    }
}

fn listed(agent: &mut Agent) -> Vec<VolumeListing> {
    volumes(agent, false).0
}

fn names(agent: &mut Agent) -> Vec<String> {
    listed(agent).into_iter().map(|v| v.name).collect()
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn an_anonymous_volume_outlives_its_container_and_its_data_can_be_recovered() {
    let mut agent = Agent::start("anon-keeps");
    let data = Agent::data("anon-keeps").join("volumes");
    // `docker run -v /data`: the engine (here the test's client) draws the name and makes the volume.
    agent.prepare("first");
    let stdio = agent
        .begin(
            "first",
            &with(
                vec![unnamed("/data")],
                "echo precious > /data/f; grep -c ' /data ' /proc/self/mountinfo",
            ),
        )
        .unwrap();
    assert_eq!(agent.wait(&stdio).1, "1\n");
    let all = listed(&mut agent);
    let [one] = all.as_slice() else {
        panic!("one volume: {all:?}");
    };
    assert!(one.name.len() == 64 && one.name.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(one.anonymous && one.used_by == ["first"], "{one:?}");
    assert!(data.join(&one.name).join(".anonymous").exists());
    // The same container started again has the same volume.
    let again = agent
        .begin("first", &with(vec![unnamed("/data")], "cat /data/f"))
        .unwrap();
    assert_eq!(agent.wait(&again).1, "precious\n");
    // In use: not removable, by name or in a prune.
    let name = one.name.clone();
    let refused = agent
        .call(Op::VolumeRemove { name: name.clone() })
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    // `docker rm`: the volume stays, listed, nobody's.
    assert_eq!(agent.release_keeping("first"), std::slice::from_ref(&name));
    let all = listed(&mut agent);
    assert!(
        matches!(all.as_slice(), [v] if v.name == name && v.anonymous && v.used_by.is_empty()),
        "{all:?}"
    );
    // The data is recovered by mounting it by name; a new container with `-v /data` gets a new, empty one.
    let out = agent.sh("rescue", "cat /v/f", with(vec![volume(&name, "/v")], ""));
    assert_eq!(out, "precious\n");
    let out = agent.sh(
        "first",
        "ls /data | wc -l",
        with(vec![unnamed("/data")], ""),
    );
    assert_eq!(out, "0\n");
    assert_eq!(
        names(&mut agent),
        std::slice::from_ref(&name),
        "that one went with its container"
    );
    // The mark is on the disk: an agent that starts again still says which volumes are anonymous.
    create(&mut agent, "named");
    agent.child.kill().unwrap();
    agent.child.wait().unwrap();
    let mut agent = Agent::start("anon-keeps");
    let marks: Vec<_> = listed(&mut agent)
        .into_iter()
        .map(|v| (v.name, v.anonymous))
        .collect();
    assert_eq!(marks, [(name.clone(), true), ("named".to_owned(), false)]);
    // `docker volume prune` is the engine's choice of names: the anonymous one goes, like any volume.
    let pruned = agent.call(Op::VolumePrune {
        names: vec![name.clone()],
    });
    assert_eq!(pruned, Ok(Answer::Pruned(vec![name])));
    assert_eq!(names(&mut agent), ["named"]);
    agent
        .call(Op::VolumeRemove {
            name: "named".into(),
        })
        .unwrap();
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_release_takes_the_anonymous_volumes_it_names_and_no_others() {
    let mut agent = Agent::start("anon-rm-v");
    create(&mut agent, "named");
    agent.prepare("a");
    let mounts = vec![unnamed("/one"), unnamed("/two"), volume("named", "/n")];
    let a = agent
        .begin(
            "a",
            &with(mounts, "echo x > /one/f; echo y > /two/f; echo z > /n/f"),
        )
        .unwrap();
    assert_eq!(agent.wait(&a).0.code, 0);
    let own = agent.client.anonymous_volumes("a");
    let [one, two] = own.as_slice() else {
        panic!("two anonymous volumes: {own:?}");
    };
    // Another container mounts one of them by name and keeps running.
    agent.prepare("b");
    let b = agent
        .begin(
            "b",
            &with(vec![volume(two, "/shared")], "cat /shared/f; sleep 600"),
        )
        .unwrap();
    agent
        .client
        .wait_output(&b, |out| out.stdout.ends_with(b"y\n"))
        .unwrap();
    // `docker rm -v a`: its own anonymous volume that nobody else mounts goes. The one `b` mounts stays, the
    // volume with a name stays although the release names it, one that is not there is nobody's error.
    let mut asked = own.clone();
    asked.extend(["named".to_owned(), "not-there".to_owned()]);
    agent
        .call(Op::Release {
            container: "a".into(),
            volumes: asked,
        })
        .unwrap();
    assert_eq!(names(&mut agent), {
        let mut left = vec![two.clone(), "named".to_owned()];
        left.sort();
        left
    });
    assert!(!Agent::data("anon-rm-v").join("volumes").join(one).exists());
    agent.signal("b", 9, true);
    agent.wait(&b);
    // `b` named the volume, so it is not `b`'s own: `docker rm -v b` leaves it (the engine does not name it).
    agent.release("b");
    assert_eq!(names(&mut agent).len(), 2);
    agent.call(Op::VolumeRemove { name: two.clone() }).unwrap();
    agent
        .call(Op::VolumeRemove {
            name: "named".into(),
        })
        .unwrap();
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_plan_with_a_volume_nobody_named_is_refused_and_says_what_to_do() {
    let mut agent = Agent::start("anon-unnamed");
    agent.prepare("c");
    let plan = agent.spec("c", &with(vec![unnamed("/data")], "true"));
    let start = Op::Start {
        container: "c".into(),
        plan: Some(Box::new(plan)),
        stop_signal: 15,
        stop_secs: 0,
        stdio: StreamTicket("raw".into()),
    };
    let fault = agent.client.call_as_it_is(start).unwrap_err();
    assert_eq!(
        (fault.code, fault.exit_code),
        (ErrorCode::Invalid, Some(125))
    );
    assert!(
        fault.message.contains("a volume at /data without a name")
            && fault.message.contains("anonymous"),
        "{}",
        fault.message
    );
    assert!(names(&mut agent).is_empty(), "nothing was made");
    // The container is none the worse: it starts with a plan that is finished.
    let ok = agent.begin("c", &request("echo fine")).unwrap();
    assert_eq!(agent.wait(&ok).1, "fine\n");
    agent.release("c");
    agent.shutdown();
}
