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

mod write;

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
