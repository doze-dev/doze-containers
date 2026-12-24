//! The rules about volumes: what is in use, what an anonymous volume is, and what a release takes with it.

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, Op, VolumeListing};
use doze_runspec::{ContainerRequest, Mount};

use super::{Fake, ask, prepare, ticket};
use crate::agent::Agent;
use crate::plan::tests::plan_of;

const ANON: &str = "e9b865135ec94c74f56d2d90765b300bfb561a9756d7e1bcfc690c07a72d728f";
const OTHER: &str = "05a28df6ac4ccaa989d8163510a9e9a4501c80d7ee90ed68053e94b433fd9a67";

fn create(agent: &mut Agent<Fake>, name: &str, anonymous: bool) {
    let op = Op::VolumeCreate {
        name: name.into(),
        uid: 0,
        gid: 0,
        mode: 0o755,
        anonymous,
    };
    assert_eq!(ask(agent, op), Ok(Answer::Done {}));
}

/// Prepares and starts `container` with each of `volumes` mounted by name, as the engine's plan has them.
fn run(agent: &mut Agent<Fake>, container: &str, volumes: &[&str]) -> u32 {
    let mounts = volumes.iter().enumerate().map(|(n, name)| Mount::Volume {
        name: Some((*name).to_owned()),
        target: format!("/v{n}"),
        read_only: false,
        nocopy: false,
        subpath: None,
    });
    let request = ContainerRequest {
        command: Some(vec!["sh".into()]),
        mounts: mounts.collect(),
        ..ContainerRequest::default()
    };
    ask(agent, prepare(container)).unwrap();
    let start = Op::Start {
        container: container.into(),
        plan: Some(Box::new(plan_of(&request))),
        stop_signal: 15,
        stop_secs: 0,
        stdio: ticket(&format!("t-{container}")),
    };
    match ask(agent, start) {
        Ok(Answer::Started { pid }) => pid,
        other => panic!("not started: {other:?}"),
    }
}

fn end(agent: &mut Agent<Fake>, pid: u32) {
    agent.runtime().running.remove(&pid);
    agent
        .exited(pid, crate::runtime::ExitStatus::Code(0))
        .unwrap();
}

fn release(
    agent: &mut Agent<Fake>,
    container: &str,
    volumes: &[&str],
) -> Result<Answer, ErrorCode> {
    let op = Op::Release {
        container: container.into(),
        volumes: volumes.iter().map(|v| (*v).to_owned()).collect(),
    };
    ask(agent, op).map_err(|fault| fault.code)
}

fn listed(agent: &mut Agent<Fake>) -> Vec<VolumeListing> {
    match ask(agent, Op::VolumeList { sizes: false }) {
        Ok(Answer::Volumes { volumes, .. }) => volumes,
        other => panic!("not volumes: {other:?}"),
    }
}

fn names(agent: &mut Agent<Fake>) -> Vec<String> {
    listed(agent).into_iter().map(|v| v.name).collect()
}

#[test]
fn an_anonymous_volume_is_a_volume_with_a_mark_and_the_list_says_so() {
    let mut agent = Agent::new(Fake::default());
    create(&mut agent, ANON, true);
    create(&mut agent, "pgdata", false);
    assert_eq!(
        agent.runtime().calls,
        [
            format!("volume_create {ANON} 0:0 755 anonymous"),
            "volume_create pgdata 0:0 755".to_owned()
        ]
    );
    let pid = run(&mut agent, "db", &[ANON, "pgdata"]);
    let all = listed(&mut agent);
    let seen: Vec<_> = all
        .iter()
        .map(|v| (v.name.as_str(), v.anonymous, v.used_by.join(",")))
        .collect();
    assert_eq!(
        seen,
        [
            (ANON, true, "db".to_owned()),
            ("pgdata", false, "db".to_owned())
        ]
    );
    // In use is in use, anonymous or not, by name and in a prune.
    for name in [ANON, "pgdata"] {
        let refused = ask(&mut agent, Op::VolumeRemove { name: name.into() }).unwrap_err();
        assert_eq!(refused.code, ErrorCode::Conflict);
        assert_eq!(
            refused.message,
            format!("remove {name}: volume is in use - [db]")
        );
    }
    let prune = Op::VolumePrune {
        names: vec![ANON.into(), "pgdata".into()],
    };
    assert_eq!(ask(&mut agent, prune), Ok(Answer::Pruned(Vec::new())));
    end(&mut agent, pid);
}

#[test]
fn a_release_removes_no_volume_unless_it_names_it() {
    let mut agent = Agent::new(Fake::default());
    create(&mut agent, ANON, true);
    create(&mut agent, "pgdata", false);
    let pid = run(&mut agent, "db", &[ANON, "pgdata"]);
    end(&mut agent, pid);
    // `docker rm`: the container goes, its anonymous volume stays, listed and nobody's.
    assert_eq!(release(&mut agent, "db", &[]), Ok(Answer::Done {}));
    assert_eq!(names(&mut agent), [ANON, "pgdata"]);
    assert!(listed(&mut agent).iter().all(|v| v.used_by.is_empty()));
    // And it can then be removed like any volume, by name or in a prune.
    let prune = Op::VolumePrune {
        names: vec![ANON.into()],
    };
    assert_eq!(
        ask(&mut agent, prune),
        Ok(Answer::Pruned(vec![ANON.to_owned()]))
    );
    assert_eq!(names(&mut agent), ["pgdata"]);
}

#[test]
fn a_release_with_volumes_removes_the_anonymous_ones_nobody_else_mounts() {
    let mut agent = Agent::new(Fake::default());
    create(&mut agent, ANON, true);
    create(&mut agent, OTHER, true);
    create(&mut agent, "pgdata", false);
    let db = run(&mut agent, "db", &[ANON, OTHER, "pgdata"]);
    let second = run(&mut agent, "second", &[OTHER]);
    end(&mut agent, db);
    // `docker rm -v db`: its own anonymous volume goes; the one another container mounts stays, without an
    // error; a volume with a name stays even if the engine names it here; one that is not there is no error.
    assert_eq!(
        release(&mut agent, "db", &[ANON, OTHER, "pgdata", "gone"]),
        Ok(Answer::Done {})
    );
    assert_eq!(names(&mut agent), [OTHER, "pgdata"]);
    let removals: Vec<_> = agent
        .runtime()
        .calls
        .iter()
        .filter(|call| call.starts_with("volume_remove"))
        .cloned()
        .collect();
    assert_eq!(removals, [format!("volume_remove {ANON}")]);
    // The container that still mounts the other one keeps it until its own release says so.
    end(&mut agent, second);
    assert_eq!(release(&mut agent, "second", &[OTHER]), Ok(Answer::Done {}));
    assert_eq!(names(&mut agent), ["pgdata"]);
}

#[test]
fn a_release_that_is_refused_removes_no_volume() {
    let mut agent = Agent::new(Fake::default());
    create(&mut agent, ANON, true);
    let pid = run(&mut agent, "db", &[ANON]);
    // Running: refused, and the volume is there.
    assert_eq!(release(&mut agent, "db", &[ANON]), Err(ErrorCode::Conflict));
    assert_eq!(names(&mut agent), [ANON]);
    end(&mut agent, pid);
    // A name that is no volume's name refuses the whole request: the container is still held.
    for bad in ["../escape", "a/b", ".hidden", ""] {
        assert_eq!(
            release(&mut agent, "db", &[ANON, bad]),
            Err(ErrorCode::Invalid),
            "{bad:?}"
        );
    }
    assert!(agent.phase("db").is_some());
    // The runtime refuses the release itself: nothing is removed either.
    agent.runtime().refuse.insert("release");
    assert_eq!(release(&mut agent, "db", &[ANON]), Err(ErrorCode::Host));
    assert_eq!(names(&mut agent), [ANON]);
    agent.runtime().refuse.clear();
    // An unknown container is refused before any volume is looked at.
    assert_eq!(
        release(&mut agent, "nope", &[ANON]),
        Err(ErrorCode::NotFound)
    );
    assert_eq!(names(&mut agent), [ANON]);
    assert_eq!(release(&mut agent, "db", &[ANON]), Ok(Answer::Done {}));
    assert!(names(&mut agent).is_empty());
}

#[test]
fn a_volume_that_cannot_be_removed_does_not_fail_the_release() {
    let mut agent = Agent::new(Fake::default());
    create(&mut agent, ANON, true);
    let pid = run(&mut agent, "db", &[ANON]);
    end(&mut agent, pid);
    agent.runtime().refuse.insert("volume_remove");
    assert_eq!(release(&mut agent, "db", &[ANON]), Ok(Answer::Done {}));
    assert!(agent.phase("db").is_none(), "the container is released");
}

/// An agent that does not hold the container (an agent before it prepared it) still removes the anonymous
/// volumes a release names, with the writable layer; one not named stays.
#[test]
fn releasing_a_container_not_held_removes_the_anonymous_volumes_it_names() {
    let mut agent = Agent::new(Fake::default());
    create(&mut agent, ANON, true);
    create(&mut agent, OTHER, true);
    assert_eq!(release(&mut agent, "db", &[ANON]), Err(ErrorCode::NotFound));
    assert_eq!(names(&mut agent), [OTHER]);
}
