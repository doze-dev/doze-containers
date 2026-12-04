//! Archives written into a container whose entries try to land outside it: through the container's links,
//! through `/proc`, by names that climb, and by links the archive itself makes on the way.

use doze_containers_proto::ErrorCode;
use doze_guest::tar::{Entry, Kind};

use super::{LINKS, OUTSIDE, file, link, outside, outside_now, ready, sh};
use crate::archive::{build_tar, listing};
use crate::{Agent, request};

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn no_archive_entry_is_written_outside_a_container() {
    outside();
    let before = outside_now();
    let mut agent = Agent::start("cp-hostile-write");
    agent.prepare("c");
    let script = format!("{LINKS}\necho ready; sleep 100000");
    let stdio = agent.begin("c", &request(&script)).unwrap();
    ready(&mut agent, &stdio);
    let put = |agent: &mut Agent, path: &str, entries: &[(Entry, Vec<u8>)]| {
        agent
            .client
            .archive_put("c", path, &build_tar(entries), (false, None))
    };
    // Into a directory named through the container's links: it is the directory inside.
    for (n, path) in [
        "/h/absdir",
        "/h/up/run/doze-guest-test/outside",
        "/h/chain/run/doze-guest-test/outside/.",
    ]
    .iter()
    .enumerate()
    {
        put(&mut agent, path, &[file(&format!("through-{n}"), "x")]).unwrap();
    }
    assert_eq!(
        sh(&mut agent, "c", "ls /run/doze-guest-test/outside"),
        "empty\nsecret\nthrough-0\nthrough-1\nthrough-2\n"
    );
    // Through /proc: not a place copy writes.
    for path in [
        "/h/proc1/w",
        "/proc/1/root/w",
        "/proc",
        "/sys/kernel",
        "/dev",
    ] {
        let refused = put(&mut agent, path, &[file("planted", "x")]);
        assert!(refused.is_err(), "{path} was written into");
    }
    // Names that climb, as text: refused. An absolute name is a name under the directory.
    for name in [
        "../planted",
        "a/../../planted",
        "../../../../../run/doze-guest-test/outside/planted",
    ] {
        let refused = put(&mut agent, "/w", &[file(name, "x")]).unwrap_err();
        assert!(
            refused.message.contains("is outside of \"/w\""),
            "{}",
            refused.message
        );
    }
    put(
        &mut agent,
        "/w",
        &[file("/run/doze-guest-test/outside/empty/abs", "x")],
    )
    .unwrap();
    assert_eq!(
        sh(
            &mut agent,
            "c",
            "cat /w/run/doze-guest-test/outside/empty/abs"
        ),
        "x"
    );
    // A link made by the archive, then an entry through it: the link is followed inside the container.
    let through_new_link = [
        link("evil", Kind::Symlink, "/run/doze-guest-test/outside/empty"),
        file("evil/planted", "x"),
    ];
    put(&mut agent, "/w", &through_new_link).unwrap();
    assert_eq!(
        sh(
            &mut agent,
            "c",
            "cat /run/doze-guest-test/outside/empty/planted"
        ),
        "x"
    );
    // The same to a directory that is outside and not inside: there is nowhere to write.
    let nowhere = [
        link(
            "lost",
            Kind::Symlink,
            "/run/doze-guest-test/outside/empty/../../outside-only",
        ),
        file("lost/planted", "x"),
    ];
    std::fs::create_dir_all("/run/doze-guest-test/outside-only").unwrap();
    assert!(put(&mut agent, "/w", &nowhere).is_err());
    assert!(
        std::fs::read_dir("/run/doze-guest-test/outside-only")
            .unwrap()
            .next()
            .is_none()
    );
    // A link whose target climbs out of the directory, as text: refused before it is made.
    let climbing = [
        link("up", Kind::Symlink, "../../../run/doze-guest-test/outside"),
        file("up/planted", "x"),
    ];
    let refused = put(&mut agent, "/w", &climbing).unwrap_err();
    assert!(
        refused.message.starts_with("invalid symlink \"/w/up\""),
        "{}",
        refused.message
    );
    // A file over a link that the container made: the link is replaced, never written through.
    sh(
        &mut agent,
        "c",
        "ln -s /run/doze-guest-test/outside/secret /w/over",
    );
    put(&mut agent, "/w", &[file("over", "replaced")]).unwrap();
    assert_eq!(
        sh(
            &mut agent,
            "c",
            "cat /w/over /run/doze-guest-test/outside/secret"
        ),
        "replacedinside\n"
    );
    // Hard links: to a path that climbs (refused as text), to one outside through a link (the file
    // inside is what gets the second name), to one that is not there.
    let refused = put(
        &mut agent,
        "/w",
        &[link(
            "stolen",
            Kind::Hardlink,
            "../../run/doze-guest-test/outside/secret",
        )],
    );
    assert!(refused.unwrap_err().message.starts_with("invalid hardlink"));
    let through = [
        link("e", Kind::Symlink, "/run/doze-guest-test/outside"),
        link("s", Kind::Hardlink, "e/secret"),
    ];
    put(&mut agent, "/w", &through).unwrap();
    assert_eq!(
        sh(&mut agent, "c", "cat /w/s; stat -c %h /w/s"),
        "inside\n2\n"
    );
    let missing = put(
        &mut agent,
        "/w",
        &[link("none", Kind::Hardlink, "e/empty/.keep")],
    )
    .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound, "{}", missing.message);
    // Device nodes are made, as Docker makes them: a container may make its own, and what it may OPEN
    // is decided by its device rules, which a node does not change.
    let node = |path: &str, kind: Kind, device: (u32, u32)| {
        let entry = Entry {
            path: path.into(),
            kind,
            mode: 0o666,
            device,
            ..Entry::default()
        };
        (entry, Vec::new())
    };
    let nodes = [
        node("null", Kind::Char, (1, 3)),
        node("mem", Kind::Char, (1, 1)),
        node("disk", Kind::Block, (7, 0)),
    ];
    put(&mut agent, "/w", &nodes).unwrap();
    let seen = sh(
        &mut agent,
        "c",
        "stat -c '%F %t,%T %a' /w/null /w/mem /w/disk; echo ok > /w/null
         (head -c 1 /w/mem; head -c 1 /w/disk) 2>&1 | grep -c 'not permitted'",
    );
    assert_eq!(
        seen,
        "character special file 1,3 666\ncharacter special file 1,1 666\nblock special file 7,0 666\n2\n"
    );
    assert_eq!(
        outside_now(),
        before,
        "something was written outside the container"
    );
    assert_eq!(
        std::fs::read_to_string(format!("{OUTSIDE}/secret")).unwrap(),
        "TOP SECRET\n"
    );
    agent.signal("c", 9, true);
    agent.wait(&stdio);
    // The same entries once it has stopped.
    put(
        &mut agent,
        "/w",
        &[
            link("evil2", Kind::Symlink, "/run/doze-guest-test/outside/empty"),
            file("evil2/planted2", "x"),
        ],
    )
    .unwrap();
    put(
        &mut agent,
        "/h/up/run/doze-guest-test/outside",
        &[file("stopped", "x")],
    )
    .unwrap();
    assert!(put(&mut agent, "/w", &[file("../../../../planted", "x")]).is_err());
    let (_, tar) = agent
        .client
        .archive_get("c", "/run/doze-guest-test/outside")
        .unwrap();
    let names = listing(&tar).join("\n");
    assert!(
        names.contains("outside/empty/planted2") && names.contains("outside/stopped"),
        "{names}"
    );
    assert_eq!(
        outside_now(),
        before,
        "something was written outside the stopped container"
    );
    agent.release("c");
    agent.shutdown();
}
