//! File events: what a watcher in a container hears when a file changes on the Mac, first as the kernel
//! leaves it and then with the host's watcher passing changes on (`file-events`).

use std::io::{BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use doze_containers_proto::StreamTicket;
use doze_containers_proto::guest::{Answer, Op, Raised};
use doze_guest::hostwatch::{Changes, Seen};
use doze_runspec::ContainerRequest;

use super::Rig;
use crate::scenarios::Tally;
use crate::{repo, shell};

/// The engine's part in file events: the host's watcher, the echo filter, and the request to the agent.
pub(super) struct Bridge {
    helper: Child,
    reports: Receiver<String>,
    changes: Changes,
    /// What was asked of the agent and what it did.
    pub(super) sent: u32,
    pub(super) raised: Raised,
    pub(super) echoes: u32,
    /// The time spent in `file-events` requests.
    pub(super) spent: Duration,
}

impl Bridge {
    fn start(directory: &Path) -> Self {
        let out = std::env::var_os("DOZE_OUT").map_or_else(
            || repo().join("spikes/e0-containers/guest-boot/out"),
            PathBuf::from,
        );
        let mut helper = Command::new(out.join("fswatch"))
            .arg(directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("guest-boot/out/fswatch (run guest-boot/build.sh)");
        let mut lines = BufReader::new(helper.stdout.take().unwrap()).lines();
        assert_eq!(lines.next().unwrap().unwrap(), "!watching");
        let (send, reports) = channel();
        std::thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                if let Some((_, path)) = line.split_once('\t') {
                    let _ = send.send(path.to_owned());
                }
            }
        });
        Self {
            helper,
            reports,
            changes: Changes::default(),
            sent: 0,
            raised: Raised::default(),
            echoes: 0,
            spent: Duration::ZERO,
        }
    }

    /// Passes on what the watcher has reported so far.
    pub(super) fn pump(&mut self, rig: &mut Rig) {
        let mut paths = Vec::new();
        while let Ok(path) = self.reports.try_recv() {
            let now = std::fs::symlink_metadata(&path).ok().map(|meta| Seen {
                modified_ns: i128::from(meta.mtime()) * 1_000_000_000
                    + i128::from(meta.mtime_nsec()),
                size: meta.size(),
                inode: meta.ino(),
            });
            // The agent's own way of raising an event in a share's top directory.
            if path.ends_with(doze_guest::binds::EVENT_FILE) {
                self.echoes += 1;
            } else if self.changes.changed(&path, now) {
                paths.push(path);
            } else {
                self.echoes += 1;
            }
        }
        if paths.is_empty() {
            return;
        }
        self.sent += u32::try_from(paths.len()).unwrap();
        // The caller may be waiting for output a few milliseconds at a time; a request gets its full wait.
        let patience = std::mem::replace(&mut rig.vm.client.patience, Duration::from_secs(60));
        if std::env::var_os("DOZE_WATCH_LOG").is_some() {
            println!("      passing on {paths:?}");
        }
        let (count, start) = (paths.len(), Instant::now());
        let answer = rig.vm.call(Op::FileEvents { paths });
        self.spent += start.elapsed();
        let _ = count;
        rig.vm.client.patience = patience;
        let Ok(Answer::Raised(raised)) = answer else {
            panic!("file-events: {answer:?}")
        };
        if std::env::var_os("DOZE_WATCH_LOG").is_some() {
            println!("      raised {raised:?}");
        }
        self.raised.files += raised.files;
        self.raised.directories += raised.directories;
        self.raised.skipped += raised.skipped;
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.helper.kill();
        let _ = self.helper.wait();
    }
}

/// How long each action is given to be heard: long enough for anything that is coming, since the kernel
/// forgets a name after a second.
const WINDOW: Duration = Duration::from_millis(1500);

/// The five things an editor or a tool does to a file on the Mac.
const ACTIONS: [&str; 5] = [
    "edit in place",
    "create",
    "delete",
    "rename",
    "save by rename",
];

fn act(tree: &Path, action: &str) {
    match action {
        "edit in place" => {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(tree.join("edited.txt"))
                .unwrap();
            std::io::Write::write_all(&mut file, b"more\n").unwrap();
        }
        "create" => std::fs::write(tree.join("created.txt"), "new\n").unwrap(),
        "delete" => std::fs::remove_file(tree.join("doomed.txt")).unwrap(),
        "rename" => std::fs::rename(tree.join("created.txt"), tree.join("renamed.txt")).unwrap(),
        _ => {
            std::fs::write(tree.join(".saved.tmp"), "second version\n").unwrap();
            std::fs::rename(tree.join(".saved.tmp"), tree.join("saved.txt")).unwrap();
        }
    }
}

fn seed(tree: &Path) {
    for name in ["edited.txt", "doomed.txt", "saved.txt"] {
        std::fs::write(tree.join(name), "first version\n").unwrap();
    }
    let _ = std::fs::remove_file(tree.join("created.txt"));
    let _ = std::fs::remove_file(tree.join("renamed.txt"));
}

/// Does each action on the Mac and gives what the watcher in the container printed after it, with how long
/// the first line took. With a bridge, the host's reports are passed on meanwhile.
fn observe(
    rig: &mut Rig,
    stdio: &StreamTicket,
    tree: &Path,
    (mut bridge, window): (Option<&mut Bridge>, Duration),
) -> Vec<(String, Vec<String>, Option<Duration>)> {
    let mut seen = Vec::new();
    rig.vm.client.patience = Duration::from_millis(2);
    for action in ACTIONS {
        let before = rig.vm.client.stdout(stdio).len();
        let start = Instant::now();
        act(tree, action);
        let mut first = None;
        while start.elapsed() < window {
            if let Some(bridge) = bridge.as_deref_mut() {
                bridge.pump(rig);
            }
            let _ = rig
                .vm
                .client
                .wait_output(stdio, |o| o.stdout.len() > before);
            if first.is_none() && rig.vm.client.stdout(stdio).len() > before {
                first = Some(start.elapsed());
            }
        }
        let out = rig.vm.client.stdout(stdio);
        let lines = out
            .get(before..)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        seen.push((action.to_owned(), lines, first));
    }
    rig.vm.client.patience = Duration::from_secs(60);
    seen
}

fn report(what: &str, seen: &[(String, Vec<String>, Option<Duration>)]) {
    println!("    {what}:");
    for (action, lines, first) in seen {
        let after = first.map_or_else(
            || "nothing".to_owned(),
            |d| format!("first after {:.1} ms", d.as_secs_f64() * 1000.0),
        );
        println!("      {action:<15} {after}: {lines:?}");
    }
}

fn watcher(rig: &mut Rig, name: &str, node: bool, mount: doze_runspec::Mount) -> StreamTicket {
    // inotifyd prints one line for each event: its letter, the watched directory, the name. The letters:
    // c modify, e attributes, w closed after writing, m moved from, y moved to, n create, d delete.
    // The node watcher reads the file on every event, as a dev server does, and prints what it got.
    let request = if node {
        let script = "const fs=require('fs');fs.watch('/w',(e,f)=>{let c;try{c=fs.readFileSync('/w/'+f,'utf8').split('\\n')[0]}catch(x){c='<'+x.code+'>'}console.log(e,f,JSON.stringify(c))});console.log('watching')";
        ContainerRequest {
            mounts: vec![mount],
            command: Some(vec!["node".into(), "-e".into(), script.into()]),
            ..ContainerRequest::default()
        }
    } else {
        ContainerRequest {
            mounts: vec![mount],
            ..shell("echo watching; exec inotifyd - /w:cewmyndDM")
        }
    };
    let image = if node { &rig.node } else { &rig.tools };
    rig.vm.prepare(name, image);
    let spec = rig.vm.spec(name, image, &request);
    let stdio = rig.vm.start(name, spec).unwrap();
    rig.vm
        .client
        .wait_output(&stdio, |o| o.stdout.starts_with(b"watching"))
        .unwrap();
    // The watch is set a moment after the line is printed.
    std::thread::sleep(Duration::from_millis(300));
    stdio
}

fn stop(rig: &mut Rig, name: &str, stdio: &StreamTicket) {
    crate::scenarios::signal(&mut rig.vm, name, 9, true);
    let _ = rig.vm.client.wait_exit(stdio);
    rig.vm.release(name);
}

pub(crate) fn events(rig: &mut Rig, t: &mut Tally) {
    println!("file events");
    let tree = rig.fresh("watched");
    seed(&tree);
    let mount = rig.bound(&tree, "/w", false);

    // As the kernel leaves it.
    let stdio = watcher(rig, "b-inotify", false, mount.clone());
    let bare = observe(rig, &stdio, &tree, (None, WINDOW));
    report(
        "inotify in a container, changes made on the Mac, nothing passed on",
        &bare,
    );
    // The watcher does work: a change made in the guest is heard.
    let before = rig.vm.client.stdout(&stdio).len();
    rig.sh("echo x >> /w/edited.txt", vec![mount.clone()]);
    std::thread::sleep(Duration::from_millis(200));
    let _ = rig
        .vm
        .client
        .wait_output(&stdio, |o| o.stdout.len() > before);
    let own = rig
        .vm
        .client
        .stdout(&stdio)
        .get(before..)
        .unwrap_or_default()
        .to_owned();
    stop(rig, "b-inotify", &stdio);
    t.check(
        "without help, no event reaches a container for any change made on the Mac (and a change made in the guest is heard)",
        bare.iter().all(|(_, lines, _)| lines.is_empty()) && own.contains("c\t/w\tedited.txt"),
        (&bare, &own),
    );

    // With the host's watcher and `file-events`.
    seed(&tree);
    std::thread::sleep(Duration::from_millis(300));
    let mut bridge = Bridge::start(&tree);
    let stdio = watcher(rig, "b-inotify2", false, mount.clone());
    let helped = observe(rig, &stdio, &tree, (Some(&mut bridge), WINDOW));
    report(
        "the same with the host's watcher passing changes on",
        &helped,
    );
    stop(rig, "b-inotify2", &stdio);
    let heard = |action: &str, wanted: &str| {
        let found = helped.iter().find(|(a, _, _)| a == action);
        found.is_some_and(|(_, lines, _)| lines.iter().any(|line| line == wanted))
    };
    t.check(
        "with the host's watcher: a modify event for the edit, the created file, the renamed file and the saved file, and one on the directory for the delete",
        heard("edit in place", "c\t/w\tedited.txt")
            && heard("create", "c\t/w\tcreated.txt")
            && heard("rename", "c\t/w\trenamed.txt")
            && heard("save by rename", "c\t/w\tsaved.txt")
            && heard("delete", &format!("n\t/w\t{}", doze_guest::binds::EVENT_FILE)),
        &helped,
    );
    let slowest = helped.iter().filter_map(|(_, _, first)| *first).max();
    println!("    slowest first event: {slowest:?}");

    // A dev server's view: node's fs.watch, reading the file on each event.
    seed(&tree);
    std::thread::sleep(Duration::from_millis(300));
    bridge.pump(rig);
    let beside = watcher(rig, "b-beside", false, mount.clone());
    let stdio = watcher(rig, "b-node", true, mount.clone());
    let node = observe(rig, &stdio, &tree, (Some(&mut bridge), WINDOW * 3));
    if std::env::var_os("DOZE_WATCH_LOG").is_some() {
        println!(
            "      inotifyd beside node: {:?}",
            rig.vm.client.stdout(&beside)
        );
        println!(
            "      node: {:?} {:?}",
            rig.vm.client.stdout(&stdio),
            rig.vm.client.stderr(&stdio)
        );
    }
    stop(rig, "b-beside", &beside);
    report("node's fs.watch, reading the file on each event", &node);
    stop(rig, "b-node", &stdio);
    let read = |action: &str, wanted: &str| {
        let found = node.iter().find(|(a, _, _)| a == action);
        found.is_some_and(|(_, lines, _)| lines.iter().any(|line| line.ends_with(wanted)))
    };
    t.check(
        "node's fs.watch hears each change and reads the new content, also right after a save by rename",
        read("edit in place", "edited.txt \"first version\"")
            && read("create", "created.txt \"new\"")
            && read("save by rename", "saved.txt \"second version\""),
        &node,
    );
    println!(
        "    passed on: {} paths; the agent raised {} on files, {} on directories, skipped {}; {} echoes dropped on the host",
        bridge.sent,
        bridge.raised.files,
        bridge.raised.directories,
        bridge.raised.skipped,
        bridge.echoes
    );
    super::watchcost::stale_names(rig, t, &tree, mount, &mut bridge);
    super::watchcost::cost(rig, &tree, &mut bridge);
}
