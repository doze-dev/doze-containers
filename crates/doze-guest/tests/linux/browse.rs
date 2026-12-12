//! `list-dir` and `read-file` on a real kernel: a directory's entries in order and cut short, a part of a file, a
//! FIFO and a directory refused without hanging, a kernel file system shown empty, and no link or `..` leading out
//! of the container, running or not. What is outside is a directory of the test's with a secret in it; the same
//! path INSIDE the container holds other content, so each case shows where the path really led.

use doze_containers_proto::files::{DirListing, EntryKind, FileChunk, ListDir, ReadFile};
use doze_containers_proto::guest::{Answer, Op};
use doze_containers_proto::{ErrorCode, Fault};

use crate::{Agent, request};

const OUTSIDE: &str = "/run/doze-guest-test/browse-outside";

const SCRIPT: &str = "set -e
mkdir -p /run/doze-guest-test/browse-outside /h /b/dir /b/many
echo inside > /run/doze-guest-test/browse-outside/secret
ln -s /run/doze-guest-test/browse-outside/secret /h/abs
ln -s ../../../../../../../../run/doze-guest-test/browse-outside/secret /h/climb
ln -s /run/doze-guest-test/browse-outside /h/absdir
ln -s ../../../../../../../.. /h/up
ln -s / /h/root
ln -s /proc/self/root /h/procself
ln -s /proc/1/root /h/proc1
ln -s nowhere /h/dangling
ln -s dir /b/todir
printf 'hello\\n' > /b/hello.txt
mkfifo /b/fifo
for i in 1 2 3 4 5 6 7 8 9 10 11 12; do : > /b/many/f$i; done
echo ready; sleep 100000
";

fn list(agent: &mut Agent, path: &str, most: Option<u32>) -> Result<DirListing, Fault> {
    let op = Op::ListDir(ListDir {
        container: "c".into(),
        path: path.into(),
        most,
    });
    match agent.call(op)? {
        Answer::Files(listing) => Ok(listing),
        other => panic!("list-dir answered {other:?}"),
    }
}

fn read(agent: &mut Agent, path: &str, offset: u64, length: u32) -> Result<FileChunk, Fault> {
    let op = Op::ReadFile(ReadFile {
        container: "c".into(),
        path: path.into(),
        offset,
        length,
    });
    match agent.call(op)? {
        Answer::Chunk(chunk) => Ok(chunk),
        other => panic!("read-file answered {other:?}"),
    }
}

fn has(bytes: &[u8], what: &[u8]) -> bool {
    bytes.windows(what.len()).any(|window| window == what)
}

/// Entries, order, a cut, a part of a file, and what is refused.
fn reads_as_asked(agent: &mut Agent) {
    let b = list(agent, "/b", None).unwrap();
    let names: Vec<_> = b.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["dir", "many", "todir", "fifo", "hello.txt"]);
    assert_eq!(b.total, 5);
    let todir = b.entries.iter().find(|e| e.name == "todir").unwrap();
    assert_eq!(
        (todir.kind, todir.leads_to),
        (EntryKind::Link, Some(EntryKind::Dir))
    );
    assert_eq!(todir.link.as_deref(), Some("dir"));
    let hello = b.entries.iter().find(|e| e.name == "hello.txt").unwrap();
    assert_eq!((hello.kind, hello.size), (EntryKind::File, 6));
    assert_eq!(
        b.entries.iter().find(|e| e.name == "fifo").unwrap().kind,
        EntryKind::Other
    );
    let many = list(agent, "/b/many/", Some(5)).unwrap();
    assert_eq!(
        (many.entries.len(), many.total, many.path.as_str()),
        (5, 12, "/b/many")
    );
    assert!(many.more());
    let through = list(agent, "/b/todir", None).unwrap();
    assert_eq!(through.path, "/b/dir");
    let part = read(agent, "/b/hello.txt", 1, 3).unwrap();
    assert_eq!((part.bytes.as_slice(), part.size), (&b"ell"[..], 6));
    assert!(read(agent, "/b/hello.txt", 99, 3).unwrap().bytes.is_empty());
    for not_a_file in ["/b/fifo", "/b/dir", "/b/todir", "/proc/self/status"] {
        let refused = read(agent, not_a_file, 0, 10).unwrap_err();
        assert!(
            matches!(refused.code, ErrorCode::Invalid | ErrorCode::NotFound),
            "{not_a_file}: {refused:?}"
        );
    }
    assert_eq!(
        list(agent, "/b/hello.txt", None).unwrap_err().code,
        ErrorCode::Invalid
    );
    assert_eq!(
        list(agent, "/nope", None).unwrap_err().code,
        ErrorCode::NotFound
    );
    let h = list(agent, "/h", None).unwrap();
    let dangling = h.entries.iter().find(|e| e.name == "dangling").unwrap();
    assert_eq!((dangling.kind, dangling.leads_to), (EntryKind::Link, None));
}

/// Every way to name the secret through the container's links: never the one outside.
fn nothing_outside_is_read(agent: &mut Agent) {
    let through = "run/doze-guest-test/browse-outside";
    let mut paths = vec![
        "/h/abs".to_owned(),
        "/h/climb".to_owned(),
        "/h/absdir/secret".to_owned(),
        format!("/../../../../../../{through}/secret"),
    ];
    for dir in ["up", "root", "procself", "proc1"] {
        paths.push(format!("/h/{dir}/{through}/secret"));
        paths.push(format!("/h/{dir}/../../../../{through}/secret"));
    }
    let mut inside = Vec::new();
    for path in &paths {
        match read(agent, path, 0, 64) {
            Ok(chunk) => {
                assert!(
                    !has(&chunk.bytes, b"TOP SECRET"),
                    "{path} gave the file outside"
                );
                assert_eq!(chunk.bytes, b"inside\n", "{path}");
                inside.push(path.as_str());
            }
            Err(fault) => assert!(
                fault.code == ErrorCode::NotFound
                    || fault.message.ends_with("too many levels of symbolic links")
                    || fault.message.ends_with("not a directory"),
                "{path}: {fault:?}"
            ),
        }
    }
    // Everything that does not go through /proc leads inside; what does leads nowhere or inside, never out.
    let plain = paths.iter().filter(|p| !p.contains("/h/proc"));
    assert!(
        plain.clone().all(|p| inside.contains(&p.as_str())),
        "{inside:?}"
    );
    eprintln!("led inside: {inside:?}");
    let root = list(agent, "/", None).unwrap();
    // `..` is taken out as text before any link is followed, as `archive-stat` has it: `/h/root/..` is `/h`.
    assert_eq!(list(agent, "/h/root/..", None).unwrap().path, "/h");
    for dir in ["/h/up", "/../..", "/h/root", "/h/up/h/up"] {
        let listing = list(agent, dir, None).unwrap();
        assert_eq!(
            (listing.path.as_str(), &listing.entries),
            ("/", &root.entries),
            "{dir}"
        );
    }
    let absdir = list(agent, "/h/absdir", None).unwrap();
    assert_eq!(absdir.path, format!("/{through}"));
    assert!(list(agent, "/h/procself", None).is_err());
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn browsing_reads_only_inside_a_container_running_or_not() {
    let _ = std::fs::remove_dir_all(OUTSIDE);
    std::fs::create_dir_all(OUTSIDE).unwrap();
    std::fs::write(format!("{OUTSIDE}/secret"), "TOP SECRET\n").unwrap();
    let mut agent = Agent::start("browse");
    agent.prepare("c");
    let stdio = agent.begin("c", &request(SCRIPT)).unwrap();
    agent
        .client
        .wait_output(&stdio, |out| out.stdout.ends_with(b"ready\n"))
        .unwrap();
    reads_as_asked(&mut agent);
    nothing_outside_is_read(&mut agent);
    // A kernel file system is shown as the empty directory it covers.
    let proc = list(&mut agent, "/proc", None).unwrap();
    assert_eq!((proc.entries.len(), proc.total), (0, 0));
    // Stopped: its root is a directory among the agent's own, and `..` from its top would be the agent's state.
    agent.signal("c", 9, true);
    agent.wait(&stdio);
    reads_as_asked(&mut agent);
    nothing_outside_is_read(&mut agent);
    agent.release("c");
    assert_eq!(
        list(&mut agent, "/", None).unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        std::fs::read_to_string(format!("{OUTSIDE}/secret")).unwrap(),
        "TOP SECRET\n"
    );
    agent.shutdown();
}
