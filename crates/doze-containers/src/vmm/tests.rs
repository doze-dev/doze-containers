//! The helper as the engine drives it: a stand-in process that holds its lock and answers its admin socket.

#![allow(clippy::unwrap_used)]
use super::*;

/// A helper as this process sees one: the lock is held while a child process lives (its pid is in it), and the admin
/// socket gives `answer`s, `None` for no socket at all. How the child ended.
fn stand_in(
    name: &str,
    script: &str,
    answer: Option<fn(&str, Instant) -> &'static str>,
) -> (Helper, std::thread::JoinHandle<std::process::ExitStatus>) {
    let top = std::env::temp_dir().join(format!("dzv-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    std::fs::create_dir_all(&top).unwrap();
    let mut helper = Helper::new(&Config::new(&top.join("data"), &top, &top));
    helper.waits = Waits {
        margin: Duration::from_millis(300),
        after_term: Duration::from_millis(300),
        claim: Duration::from_millis(900),
    };
    let mut child = Command::new("/bin/sh")
        .args(["-c", script])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Its traps are set once it has said so.
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut String::new())
        .unwrap();
    let mut lock = File::create(top.join("vmm.lock")).unwrap();
    lock.lock().unwrap();
    writeln!(lock, "{}", child.id()).unwrap();
    if let Some(answer) = answer {
        let admin = std::os::unix::net::UnixListener::bind(top.join("vmm.sock")).unwrap();
        let from = Instant::now();
        std::thread::spawn(move || {
            for client in admin.incoming() {
                let mut client = client.unwrap();
                let mut line = String::new();
                BufReader::new(client.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                let _ = client.write_all(answer(&line, from).as_bytes());
            }
        });
    }
    let ended = std::thread::spawn(move || {
        let status = child.wait().unwrap();
        drop(lock);
        status
    });
    (helper, ended)
}

const PATIENT: &str = "trap 'exit 0' TERM; echo up; while :; do sleep 0.02; done";

/// The guest was still writing its files to the disk when the time for a stop was up, and the helper was killed.
#[test]
fn a_helper_whose_guest_still_flushes_is_waited_for() {
    fn busy(line: &str, _: Instant) -> &'static str {
        if line.contains("status") {
            "{\"ok\":true,\"state\":\"stopping\",\"flushing\":true}\n"
        } else {
            "{\"ok\":true}\n"
        }
    }
    let (helper, ended) = stand_in("flush", "echo up; sleep 2", Some(busy));
    helper.stop(Duration::from_millis(50)).unwrap();
    let status = ended.join().unwrap();
    assert!(status.success(), "ended by itself: {status}");
}

/// The helper's own half: the wait goes on while the disk's image is written to, and ends 5 s after the last write.
#[cfg(target_os = "macos")]
#[test]
fn the_helper_waits_while_the_disk_is_written_to() {
    let top = std::env::temp_dir().join(format!("dzv-lastflush-{}", std::process::id()));
    std::fs::create_dir_all(&top).unwrap();
    let main = r#"
import Foundation
let image = CommandLine.arguments[1]
func write() { usleep(2000); try! Data([1]).write(to: URL(fileURLWithPath: image)) }
write()
var wait = FlushWait(image: image)
for _ in 0..<200 { write(); guard wait.goesOn(after: 250) else { exit(1) } }
for _ in 0..<19 { guard wait.goesOn(after: 250) else { exit(2) } }
if wait.goesOn(after: 250) { exit(3) }
var endless = FlushWait(image: image)
write()
if endless.goesOn(after: FlushWait.longestMs) { exit(4) }
"#;
    std::fs::write(top.join("main.swift"), main).unwrap();
    let built = Command::new("xcrun")
        .args(["swiftc", "-swift-version", "5", "-o"])
        .arg(top.join("run"))
        .arg(top.join("main.swift"))
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vmm/lastflush.swift"))
        .status()
        .unwrap();
    assert!(built.success());
    let ran = Command::new(top.join("run"))
        .arg(top.join("image"))
        .status()
        .unwrap();
    std::fs::remove_dir_all(&top).unwrap();
    assert!(ran.success(), "{ran}");
}

/// What a guest's flush is on the Mac is one word in the helper, and nothing but a power cut shows a wrong one.
#[test]
fn a_guests_flush_reaches_the_medium_unless_it_is_measured_without() {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vmm/vmm.swift");
    let helper = std::fs::read_to_string(source).unwrap();
    let chosen = "getenv(\"DOZE_VMM_PLAIN_FSYNC\") == nil ? .full : .fsync";
    assert!(helper.contains(chosen));
    assert_eq!(helper.matches("synchronizationMode:").count(), 1);
    assert!(helper.contains("synchronizationMode: sync)"));
}

/// One that does not flush gets the time it always had.
#[test]
fn a_helper_that_neither_ends_nor_flushes_is_killed() {
    let (helper, ended) = stand_in(
        "hung",
        "echo up; exec sleep 30",
        Some(|_, _| "{\"ok\":true}\n"),
    );
    let from = Instant::now();
    helper.stop(Duration::from_millis(50)).unwrap();
    assert!(!ended.join().unwrap().success());
    assert!(from.elapsed() < Duration::from_secs(10));
}

/// A stop request that did not get through (a full descriptor table, a socket somebody removed) was followed by
/// SIGKILL at once, with containers running.
#[test]
fn a_stop_that_cannot_be_asked_is_a_sigterm_first() {
    let (helper, ended) = stand_in("deaf", PATIENT, None);
    helper.stop(Duration::from_millis(50)).unwrap();
    let status = ended.join().unwrap();
    assert!(status.success(), "ended by its own handler: {status}");
    let deaf = "trap '' TERM; echo up; while :; do sleep 0.02; done";
    let (helper, ended) = stand_in("deafer", deaf, None);
    helper.stop(Duration::from_millis(50)).unwrap();
    assert!(!ended.join().unwrap().success(), "and SIGKILL after");
}

/// The deadline the daemon before left was not taken away, and the VM was used all the same: it stopped under the
/// containers that had just started.
#[test]
fn a_vm_whose_deadline_stays_is_not_taken_over() {
    let (helper, ended) = stand_in("late", PATIENT, None);
    let why = helper.ensure().unwrap_err();
    assert!(why.message.contains("deadline"), "{why:?}");
    helper.stop(Duration::ZERO).unwrap();
    ended.join().unwrap();
    // One that answers a moment later is.
    fn soon(_: &str, from: Instant) -> &'static str {
        if from.elapsed() < Duration::from_millis(200) {
            ""
        } else {
            "{\"ok\":true,\"stopping\":false}\n"
        }
    }
    let (helper, ended) = stand_in("soon", PATIENT, Some(soon));
    assert_eq!(helper.ensure(), Ok(true));
    let pid = std::fs::read_to_string(helper.path("vmm.lock")).unwrap();
    Command::new("/bin/kill").arg(pid.trim()).status().unwrap();
    ended.join().unwrap();
}

/// Only a name that is not there makes a new disk. Anything else in its place may be the disk with the data: a link to
/// a volume that is not mounted was replaced by an empty disk.
#[test]
fn a_disk_is_made_only_where_nothing_is() {
    let top = std::env::temp_dir().join(format!("doze-disk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    std::fs::create_dir_all(top.join("data/vm")).unwrap();
    let config = Config::new(&top.join("data"), &top.join("run"), &top);
    let disk = config.data_disk();
    let helper = Helper::new(&config);
    std::os::unix::fs::symlink("/nowhere/data.img", &disk).unwrap();
    assert_eq!(helper.missing_disk(), Ok(None));
    assert_eq!(helper.ensure_data_disk(), Ok(disk.clone()));
    assert!(std::fs::symlink_metadata(&disk).unwrap().is_symlink());
    std::fs::remove_dir_all(top.join("data/vm")).unwrap();
    std::fs::write(top.join("data/vm"), "in the way").unwrap();
    assert!(helper.missing_disk().is_err(), "a look that fails");
    std::fs::remove_file(top.join("data/vm")).unwrap();
    assert_eq!(helper.missing_disk(), Ok(Some(disk.clone())));
    helper.ensure_data_disk().unwrap();
    let made = std::fs::metadata(&disk).unwrap().len();
    std::fs::remove_dir_all(&top).unwrap();
    assert!(made > 0);
}
