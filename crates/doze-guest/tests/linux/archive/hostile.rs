//! A container that wants copy to read or write outside it: links at every part of a path, archive entries
//! with every kind of name and target, and links swapped while a copy runs. What is outside is a directory
//! of the test's, beside the agent's own state; the same path INSIDE the container holds other content, so
//! each case shows both that nothing outside was reached and where the path really led.

use std::path::Path;

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, StreamTicket};
use doze_guest::tar::{Entry, Kind};

use super::{build_tar, listing};
use crate::{Agent, request};

const OUTSIDE: &str = "/run/doze-guest-test/outside";

/// Makes the directory outside every container, with a secret in it and a file copy must not change.
fn outside() {
    let _ = std::fs::remove_dir_all(OUTSIDE);
    std::fs::create_dir_all(format!("{OUTSIDE}/empty")).unwrap();
    std::fs::write(format!("{OUTSIDE}/secret"), "TOP SECRET\n").unwrap();
    std::fs::write(format!("{OUTSIDE}/empty/.keep"), "").unwrap();
}

/// What the container makes: the same path inside it, with other content, and a link of every kind to it.
const LINKS: &str = "set -e
mkdir -p /run/doze-guest-test/outside/empty /h /w
echo inside > /run/doze-guest-test/outside/secret
ln -s /run/doze-guest-test/outside/secret /h/abs
ln -s ../../../../../../../../../../run/doze-guest-test/outside/secret /h/climb
ln -s /run/doze-guest-test/outside /h/absdir
ln -s ../../../../../../../../../.. /h/up
ln -s up/h/up/h/up /h/chain
ln -s / /h/root
ln -s /proc/1/root /h/proc1
ln -s /proc/self/root /h/procself
ln -s /proc/1/cwd /h/proccwd
";

/// Waits until the container's script has made its links.
fn ready(agent: &mut Agent, stdio: &StreamTicket) {
    agent
        .client
        .wait_output(stdio, |out| out.stdout.ends_with(b"ready\n"))
        .unwrap();
}

fn file(path: &str, content: &str) -> (Entry, Vec<u8>) {
    let entry = Entry {
        path: path.into(),
        mode: 0o644,
        size: content.len() as u64,
        mtime: 1_000_000_000,
        ..Entry::default()
    };
    (entry, content.as_bytes().to_vec())
}

fn link(path: &str, kind: Kind, target: &str) -> (Entry, Vec<u8>) {
    let entry = Entry {
        path: path.into(),
        kind,
        mode: 0o644,
        link: target.into(),
        ..Entry::default()
    };
    (entry, Vec::new())
}

fn has(bytes: &[u8], what: &[u8]) -> bool {
    bytes.windows(what.len()).any(|window| window == what)
}

/// Every way to name the secret through the container's links. None may give the one outside.
fn paths() -> Vec<String> {
    let through = "run/doze-guest-test/outside/secret";
    let mut all = vec![
        "/h/abs".to_owned(),
        "/h/abs/.".to_owned(),
        "/h/climb".to_owned(),
        "/h/climb/".to_owned(),
        "/h/absdir/secret".to_owned(),
        format!("/../../../../../../../../{through}"),
        format!("/h/root/../../../../../../{through}"),
    ];
    for dir in ["up", "chain", "root", "proc1", "procself", "proccwd"] {
        all.push(format!("/h/{dir}/{through}"));
        all.push(format!("/h/{dir}/../../../../{through}"));
    }
    all
}

/// Reads every path: whatever is answered, it is never the secret outside, and the paths that lead
/// somewhere lead to the file inside.
fn nothing_outside_is_read(agent: &mut Agent, container: &str) {
    let mut inside = 0;
    for path in paths() {
        let stat = agent.client.archive_stat(container, &path);
        match agent.client.archive_get(container, &path) {
            Ok((_, tar)) => {
                assert!(!has(&tar, b"TOP SECRET"), "{path} gave the file outside");
                inside += usize::from(has(&tar, b"inside\n"));
                assert!(stat.is_ok(), "{path}");
            }
            Err(fault) => {
                // Not there; or, as Docker words them, a path through a file, or a link that cannot be
                // followed (one of /proc's, which leads where the kernel says and not where a path does).
                let nowhere = fault.code == ErrorCode::NotFound
                    || fault.message.ends_with("not a directory")
                    || fault.message.ends_with("too many levels of symbolic links");
                assert!(nowhere, "{path}: {}", fault.message);
                assert!(stat.is_err(), "{path}");
            }
        }
    }
    // The absolute and the climbing links, the directory link, `..` from the top, and the links to the
    // root all lead to the same file inside. What goes through /proc leads nowhere.
    assert_eq!(inside, 12, "the paths that led to the file inside");
    // A directory of links is an archive of links: nothing in it was followed.
    let (_, tar) = agent.client.archive_get(container, "/h").unwrap();
    let entries = listing(&tar);
    assert!(
        entries
            .iter()
            .all(|line| line.starts_with("entry symlink h/") || line.starts_with("entry dir h/"))
    );
    assert_eq!(entries.len(), 10, "{entries:#?}");
    assert!(!has(&tar, b"TOP SECRET") && !has(&tar, b"inside"));
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn no_link_leads_a_copy_out_of_a_container_running_or_not() {
    outside();
    let mut agent = Agent::start("cp-hostile-read");
    agent.prepare("c");
    let script = format!("{LINKS}\necho ready; sleep 100000");
    let stdio = agent.begin("c", &request(&script)).unwrap();
    ready(&mut agent, &stdio);
    nothing_outside_is_read(&mut agent, "c");
    // The whole root, as an export: links are entries, and the secret outside is not in it.
    let export = agent.client.export("c").unwrap();
    assert!(!has(&export, b"TOP SECRET") && has(&export, b"inside\n"));
    assert!(
        listing(&export)
            .iter()
            .any(|line| line.starts_with("entry symlink h/abs "))
    );
    // The same once it has stopped: its root is then a directory among the agent's own, and `..` from
    // its top would be the agent's state directory.
    agent.signal("c", 9, true);
    agent.wait(&stdio);
    nothing_outside_is_read(&mut agent, "c");
    assert!(!has(&agent.client.export("c").unwrap(), b"TOP SECRET"));
    // A stream nobody came for does not keep a container from being released.
    let ticket = StreamTicket("left-waiting".to_owned());
    agent
        .call(Op::ArchiveGet {
            container: "c".to_owned(),
            path: "/h".to_owned(),
            stdio: ticket.clone(),
        })
        .unwrap();
    agent.release("c");
    assert_eq!(
        agent.client.claim(&ticket).unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        std::fs::read_to_string(format!("{OUTSIDE}/secret")).unwrap(),
        "TOP SECRET\n"
    );
    agent.shutdown();
}

/// What is outside, as names: copy must leave it exactly so.
fn outside_now() -> Vec<String> {
    let mut names = Vec::new();
    let mut pending = vec![Path::new(OUTSIDE).to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            names.push(entry.path().display().to_string());
            if entry.file_type().unwrap().is_dir() {
                pending.push(entry.path());
            }
        }
    }
    names.sort();
    names
}

fn sh(agent: &mut Agent, container: &str, script: &str) -> String {
    let stdio = agent.exec(container, &request(script)).unwrap();
    let (exit, out, err) = agent.wait(&stdio);
    assert_eq!(exit.code, 0, "{script}: {out}{err}");
    out
}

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

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn a_container_that_swaps_links_under_a_copy_gains_nothing() {
    outside();
    std::fs::write(format!("{OUTSIDE}/empty/planted"), "TOP SECRET\n").unwrap();
    let before = outside_now();
    let mut agent = Agent::start("cp-hostile-race");
    agent.prepare("c");
    // `flip` is by turns a link to the path outside, nothing, and a directory, as fast as a shell can.
    let script = "mkdir -p /w /run/doze-guest-test/outside/empty; cd /w; echo ready
while :; do ln -s /run/doze-guest-test/outside/empty flip 2>/dev/null; rm -f flip 2>/dev/null
mkdir flip 2>/dev/null; rm -rf flip 2>/dev/null; ln -s ../../../../../run/doze-guest-test/outside/empty flip 2>/dev/null
rm -f flip 2>/dev/null; done";
    let stdio = agent.begin("c", &request(script)).unwrap();
    ready(&mut agent, &stdio);
    let tar = build_tar(&[
        file("flip/planted", "from the archive"),
        file("flip/more", "x"),
    ]);
    let (mut written, mut read) = (0, 0);
    let began = std::time::Instant::now();
    while began.elapsed() < std::time::Duration::from_secs(4) {
        written += usize::from(
            agent
                .client
                .archive_put("c", "/w", &tar, (false, None))
                .is_ok(),
        );
        if let Ok((_, tar)) = agent.client.archive_get("c", "/w/flip/planted") {
            assert!(!has(&tar, b"TOP SECRET"), "the file outside was read");
            read += 1;
        }
        if let Ok((_, tar)) = agent.client.archive_get("c", "/w/flip/.") {
            assert!(!has(&tar, b"TOP SECRET"), "the directory outside was read");
        }
    }
    println!("{written} archives unpacked and {read} files read while the link was swapped");
    assert!(
        written > 0,
        "no put ever got through: the test shows nothing"
    );
    assert_eq!(
        outside_now(),
        before,
        "something was written outside the container"
    );
    assert_eq!(
        std::fs::read_to_string(format!("{OUTSIDE}/empty/planted")).unwrap(),
        "TOP SECRET\n"
    );
    agent.signal("c", 9, true);
    agent.wait(&stdio);
    agent.release("c");
    agent.shutdown();
}
