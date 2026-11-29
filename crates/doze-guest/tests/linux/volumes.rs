//! Volumes and writable layers on the data disk (here: a directory of an ext4 file system on a loop device,
//! made and mounted as the real data disk is).

use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, Op, VolumeListing};
use doze_runspec::{ContainerRequest, Mount};

use crate::{Agent, request};

pub(crate) fn volume(name: &str, target: &str) -> Mount {
    Mount::Volume {
        name: Some(name.into()),
        target: target.into(),
        read_only: false,
        nocopy: false,
        subpath: None,
    }
}

pub(crate) fn with(mounts: Vec<Mount>, script: &str) -> ContainerRequest {
    ContainerRequest {
        mounts,
        ..request(script)
    }
}

pub(crate) fn volumes(agent: &mut Agent, sizes: bool) -> (Vec<VolumeListing>, u64, u64) {
    match agent.call(Op::VolumeList { sizes }) {
        Ok(Answer::Volumes {
            volumes,
            disk_bytes,
            disk_free_bytes,
        }) => (volumes, disk_bytes, disk_free_bytes),
        other => panic!("{other:?}"),
    }
}

pub(crate) fn create(agent: &mut Agent, name: &str) {
    agent
        .call(Op::VolumeCreate {
            name: name.into(),
            uid: 0,
            gid: 0,
            mode: 0o755,
            anonymous: false,
        })
        .unwrap();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn volumes_are_made_listed_and_removed() {
    let mut agent = Agent::start("vol-ops");
    let data = Agent::data("vol-ops").join("volumes");
    agent
        .call(Op::VolumeCreate {
            name: "pgdata".into(),
            uid: 999,
            gid: 998,
            mode: 0o700,
            anonymous: false,
        })
        .unwrap();
    let meta = std::fs::metadata(data.join("pgdata/_data")).unwrap();
    assert_eq!(
        (meta.uid(), meta.gid(), meta.permissions().mode() & 0o7777),
        (999, 998, 0o700)
    );
    let again = agent
        .call(Op::VolumeCreate {
            name: "pgdata".into(),
            uid: 0,
            gid: 0,
            mode: 0o755,
            anonymous: false,
        })
        .unwrap_err();
    assert_eq!(again.code, ErrorCode::Unchanged);
    assert_eq!(
        std::fs::metadata(data.join("pgdata/_data")).unwrap().uid(),
        999,
        "and it was not touched"
    );
    create(&mut agent, "other");
    for bad in [
        "", ".", "..", "../x", "a/b", "/abs", ".hidden", "_made-up", "sp ace",
    ] {
        let fault = agent
            .call(Op::VolumeCreate {
                name: bad.into(),
                uid: 0,
                gid: 0,
                mode: 0o755,
                anonymous: false,
            })
            .unwrap_err();
        assert_eq!(fault.code, ErrorCode::Invalid, "{bad:?}");
        assert_eq!(
            agent
                .call(Op::VolumeRemove { name: bad.into() })
                .unwrap_err()
                .code,
            ErrorCode::Invalid,
            "{bad:?}"
        );
    }
    assert_eq!(
        std::fs::read_dir(&data).unwrap().count(),
        2,
        "nothing was made for the bad names"
    );

    // Sizes: a megabyte written through a container shows up, to the block.
    let out = agent.sh(
        "c",
        "dd if=/dev/urandom of=/v/blob bs=1024 count=1024 2>/dev/null; sync; echo ok",
        with(vec![volume("pgdata", "/v")], ""),
    );
    assert_eq!(out, "ok\n");
    let (listed, disk, free) = volumes(&mut agent, true);
    assert_eq!(
        listed.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
        ["other", "pgdata"]
    );
    let pgdata = &listed[1];
    assert!(
        pgdata.complete && (1 << 20..(1 << 20) + 65536).contains(&pgdata.bytes.unwrap()),
        "{pgdata:?}"
    );
    assert_eq!(listed[0].bytes, Some(0));
    assert!(disk > free && free > 0, "{disk} {free}");
    assert_eq!(
        volumes(&mut agent, false).0[1].bytes,
        None,
        "no walk unless asked"
    );

    // Prune takes what it can of a list: one that is there, one that is not, one that is no name.
    let pruned = agent.call(Op::VolumePrune {
        names: vec!["other".into(), "ghost".into(), "../x".into()],
    });
    assert_eq!(pruned, Ok(Answer::Pruned(vec!["other".into()])));
    agent
        .call(Op::VolumeRemove {
            name: "pgdata".into(),
        })
        .unwrap();
    let gone = agent
        .call(Op::VolumeRemove {
            name: "pgdata".into(),
        })
        .unwrap_err();
    assert_eq!(
        (gone.code, gone.message.as_str()),
        (ErrorCode::NotFound, "get pgdata: no such volume")
    );
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_volume_outlives_containers_is_shared_and_cannot_be_removed_while_mounted() {
    let mut agent = Agent::start("vol-share");
    // The first mount of a name makes the volume, as `docker run -v name:/path` does.
    let out = agent.sh(
        "first",
        "echo from-first > /v/note; cat /v/note",
        with(vec![volume("shared", "/v")], ""),
    );
    assert_eq!(out, "from-first\n");
    assert_eq!(volumes(&mut agent, false).0[0].name, "shared");
    // A new container on the same volume finds it; two at once see each other's writes.
    agent.prepare("a");
    agent.prepare("b");
    let a = agent
        .begin(
            "a",
            &with(
                vec![volume("shared", "/v")],
                "cat /v/note; while [ ! -f /v/from-b ]; do sleep 0.02; done; cat /v/from-b",
            ),
        )
        .unwrap();
    let b = agent
        .begin(
            "b",
            &with(
                vec![volume("shared", "/other/place")],
                "echo hello-from-b > /other/place/from-b",
            ),
        )
        .unwrap();
    assert_eq!(agent.wait(&b).0.code, 0);
    assert_eq!(agent.wait(&a).1, "from-first\nhello-from-b\n");
    assert_eq!(volumes(&mut agent, false).0[0].used_by, ["a", "b"]);
    // Mounted, even by a container that has stopped, it cannot be removed.
    let refused = agent
        .call(Op::VolumeRemove {
            name: "shared".into(),
        })
        .unwrap_err();
    assert_eq!(
        (refused.code, refused.message.as_str()),
        (
            ErrorCode::Conflict,
            "remove shared: volume is in use - [a, b]"
        )
    );
    assert_eq!(
        agent.call(Op::VolumePrune {
            names: vec!["shared".into()]
        }),
        Ok(Answer::Pruned(vec![]))
    );
    agent.release("a");
    // Read-only: the container cannot write, and can read.
    let read_only = Mount::Volume {
        name: Some("shared".into()),
        target: "/v".into(),
        read_only: true,
        nocopy: false,
        subpath: None,
    };
    let out = agent.sh(
        "ro",
        "(echo no > /v/x) 2>&1; cat /v/from-b",
        with(vec![read_only], ""),
    );
    assert!(
        out.contains("Read-only file system") && out.ends_with("hello-from-b\n"),
        "{out}"
    );
    assert_eq!(
        agent
            .call(Op::VolumeRemove {
                name: "shared".into()
            })
            .unwrap_err()
            .code,
        ErrorCode::Conflict,
        "b still holds it"
    );
    agent.release("b");
    agent
        .call(Op::VolumeRemove {
            name: "shared".into(),
        })
        .unwrap();
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_subpath_stays_inside_its_volume() {
    let mut agent = Agent::start("vol-subpath");
    let data = Agent::data("vol-subpath").join("volumes/tree/_data");
    create(&mut agent, "tree");
    std::fs::create_dir_all(data.join("real/inner")).unwrap();
    std::fs::write(data.join("real/inner/file"), "inside\n").unwrap();
    // Symlinks in the volume that point out of it, for a subpath to follow.
    let outside = Path::new("/run/doze-guest-test/subpath-outside");
    std::fs::create_dir_all(outside).unwrap();
    std::fs::write(outside.join("secret"), "the agent's side\n").unwrap();
    symlink(outside, data.join("absolute")).unwrap();
    symlink(
        "../../../../../../../../run/doze-guest-test/subpath-outside",
        data.join("climbing"),
    )
    .unwrap();
    symlink("real/inner", data.join("fine")).unwrap();
    let sub = |subpath: &str| Mount::Volume {
        name: Some("tree".into()),
        target: "/v".into(),
        read_only: false,
        nocopy: true,
        subpath: Some(subpath.into()),
    };
    assert_eq!(
        agent.sh("c", "cat /v/file", with(vec![sub("real/inner")], "")),
        "inside\n"
    );
    assert_eq!(
        agent.sh(
            "c",
            "cat /v/file; echo more > /v/made",
            with(vec![sub("fine")], "")
        ),
        "inside\n",
        "a link that stays inside is followed"
    );
    assert!(data.join("real/inner/made").exists());
    // A subpath that climbs by its own text never reaches the agent: the plan refuses it.
    let climbing = doze_runspec::mount_plan(&with(vec![sub("../../..")], "true"), &[]).unwrap_err();
    assert!(
        climbing
            .to_string()
            .contains("subpath must be a relative path within the volume")
    );
    for escape in ["absolute", "climbing", "absolute/secret", "nonexistent"] {
        agent.prepare("c");
        match agent.begin(
            "c",
            &with(vec![sub(escape)], "ls -A /v; cat /v/secret 2>&1"),
        ) {
            // Refused: the link leads to nothing inside the volume.
            Err(fault) => assert!(
                fault.message.contains("subpath"),
                "{escape}: {}",
                fault.message
            ),
            // Or it resolved to something inside the volume; never to the directory outside.
            Ok(stdio) => {
                let out = agent.wait(&stdio).1;
                assert!(
                    !out.contains("the agent's side") && !out.contains("secret\n"),
                    "{escape}: {out}"
                );
            }
        }
        agent.release("c");
    }
    assert_eq!(
        std::fs::read_dir(outside).unwrap().count(),
        1,
        "nothing was made outside"
    );
    agent.shutdown();
}
