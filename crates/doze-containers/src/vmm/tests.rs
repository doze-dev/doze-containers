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
        looks: Duration::from_millis(400),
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
    // Its admin channel is broken for a moment, just when the time is up: one look that failed was a kill.
    fn busy(line: &str, from: Instant) -> &'static str {
        if line.contains("status") && from.elapsed() < Duration::from_millis(600) {
            ""
        } else if line.contains("status") {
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

/// Builds `main` with files of the helper's and runs it with a path of its own. Its exit code says which check failed.
#[cfg(target_os = "macos")]
fn helpers_own(files: &[&str], main: &str) {
    let top = std::env::temp_dir().join(format!("dzv-{}-{}", files[0], std::process::id()));
    let own = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vmm");
    std::fs::create_dir_all(&top).unwrap();
    std::fs::write(top.join("main.swift"), main).unwrap();
    let built = Command::new("xcrun")
        .args(["swiftc", "-swift-version", "5", "-o"])
        .arg(top.join("run"))
        .arg(top.join("main.swift"))
        .args(files.iter().map(|f| own.join(f)))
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

/// The helper's own half: the wait goes on while the disk's image is written to or flushed, and ends 5 s after that.
#[cfg(target_os = "macos")]
#[test]
fn the_helper_waits_while_the_disk_is_written_to() {
    let main = r#"
import Foundation
let image = CommandLine.arguments[1]
func write() { usleep(2000); try! Data([1]).write(to: URL(fileURLWithPath: image)) }
write()
var wait = FlushWait(image: image)
func look(_ flushing: Bool = false) -> FlushWait.Look { wait.look(after: 250, flushing: flushing) }
for _ in 0..<200 { write(); guard look() == .goOn else { exit(1) } }
// Then nothing for 5 s, in which a flush of the helper's own does not count: that is the drive's time.
for _ in 0..<100 { guard look(true) == .goOn else { exit(2) } }
for _ in 0..<19 { guard look() == .goOn else { exit(3) } }
// One flush is made before the guest is given up, however long it takes.
if look() != .flush { exit(4) }
for _ in 0..<100 { guard look(true) == .goOn else { exit(5) } }
// It wrote on: everything from the start.
write()
for _ in 0..<20 { guard look() == .goOn else { exit(6) } }
if look() != .flush { exit(7) }
for _ in 0..<100 { guard look(true) == .goOn else { exit(10) } }
// The guest had the drive to itself only now: it gets a second to write on, and is given up if it does not.
for _ in 0..<3 { guard look() == .goOn else { exit(11) } }
if look() != .over { exit(8) }
var endless = FlushWait(image: image)
write()
if endless.look(after: FlushWait.longestMs, flushing: true) != .over { exit(9) }
"#;
    helpers_own(&["lastflush.swift"], main);
}

/// A clock and a flush of the test's own: when each full flush begins, that no two run at once, that nothing happens while
/// the disk is idle, and that a failed one is said and not made again.
#[cfg(target_os = "macos")]
#[test]
fn what_the_guest_wrote_is_flushed_within_half_a_second() {
    let main = r#"
import Foundation
var now = 0
var timers: [(at: Int, then: () -> Void)] = []
var began: [Int] = []
var done: ((Int32) -> Void)?
var failures: [Int32] = []
func check(_ ok: Bool, _ code: Int32) { if !ok { print(code, now, began, failures); exit(code) } }
let clock = FlushClock(withinMs: 500, after: { timers.append((now + $0, $1)) }, flush: {
    check(done == nil, 1)
    began.append(now)
    done = $0
}, failed: { failures.append($0) })
func end(_ error: Int32) { let d = done!; done = nil; d(error) }
func to(_ time: Int) {
    while let next = timers.indices.min(by: { timers[$0].at < timers[$1].at }), timers[next].at <= time {
        let timer = timers.remove(at: next)
        now = timer.at
        timer.then()
    }
    now = time
}
to(10_000)
check(began.isEmpty && timers.isEmpty, 2)
for ms in 10_000..<10_500 { to(ms); clock.wrote() }
to(10_500)
check(began == [10_500], 3)
// A write while it runs is not covered by it, and waits for the end of it if that takes longer.
to(10_510); clock.wrote()
to(11_200)
check(began == [10_500], 4)
end(0)
check(began == [10_500, 11_200], 5)
end(0)
to(60_000)
check(began.count == 2 && timers.isEmpty, 6)
clock.wrote(); to(60_500); end(5)
to(90_000)
check(failures == [5] && began.count == 3 && timers.isEmpty, 7)
clock.wrote(); to(90_500)
check(began.count == 4, 8)
// What the helper asks macOS for, on a descriptor as the helper has it.
let image = CommandLine.arguments[1]
try! Data([1]).write(to: URL(fileURLWithPath: image))
let fd = open(image, O_RDONLY | O_CLOEXEC)
check(fcntl(fd, F_FULLFSYNC) == 0, 9)
check(fcntl(fd, F_BARRIERFSYNC) == 0, 10)
"#;
    helpers_own(&["flushclock.swift"], main);
}

/// Which flushes a write to the image brings, and when, with macOS's answer the test's own.
#[cfg(target_os = "macos")]
#[test]
fn a_write_to_the_image_brings_the_flushes_the_setting_asks_for() {
    let main = r#"
import Foundation
import Virtualization
func log(_ text: String) {}
let path = CommandLine.arguments[1]
/// What was asked for in the 1.2 s after a write, with the milliseconds, and what was said to have failed.
func asked(_ setting: String?, barrier: Int32 = 0) -> (calls: [(what: Int32, ms: Int)], said: String?) {
    try! Data([1]).write(to: URL(fileURLWithPath: path))
    let lock = NSLock()
    var calls: [(what: Int32, ms: Int)] = []
    var said: String?
    var from = Date()
    let flushes = ImageFlush(image: path, guest: guestFlush(setting), ask: { _, what in
        lock.lock()
        calls.append((what, Int(Date().timeIntervalSince(from) * 1000)))
        lock.unlock()
        return what == F_BARRIERFSYNC ? barrier : 0
    })!
    Thread.detachNewThread { let why = flushes.waitForFailure(); lock.lock(); said = why; lock.unlock() }
    usleep(50_000)
    from = Date()
    let file = FileHandle(forWritingAtPath: path)!
    file.write(Data([2]))
    usleep(1_200_000)
    lock.lock()
    defer { lock.unlock() }
    return (calls, said)
}
func check(_ ok: Bool, _ code: Int32, _ got: Any) { if !ok { print(code, got); exit(code) } }
check(guestFlush(nil) == .fsync && guestFlush("full") == .full, 1, "")
let plain = asked(nil)
check(plain.calls.map(\.what) == [F_BARRIERFSYNC, F_FULLFSYNC] && plain.said == nil, 2, plain)
check(plain.calls[0].ms >= 19 && plain.calls[0].ms < 400 && plain.calls[1].ms >= 499, 3, plain)
let full = asked("full")
check(full.calls.map(\.what) == [F_BARRIERFSYNC], 4, full)
// A volume that knows no barrier gets the start of a write-out.
for unknown in [ENOTSUP, ENOTTY, EINVAL] {
    let got = asked("full", barrier: unknown)
    check(got.calls.map(\.what) == [F_BARRIERFSYNC, F_FLUSH_DATA] && got.said == nil, 5, got)
}
// Any other error is one of the drive's, which macOS may tell only once: with --flush full nothing else would say it.
let broken = asked("full", barrier: EIO)
check(broken.calls.map(\.what) == [F_BARRIERFSYNC] && broken.said == String(cString: strerror(EIO)), 6, broken)
"#;
    helpers_own(
        &["imageflush.swift", "flushclock.swift", "socketends.swift"],
        main,
    );
}

/// The Mac is held until the flush has ended, and only then; a question whether it may sleep is answered at once.
#[cfg(target_os = "macos")]
#[test]
fn the_mac_sleeps_once_the_disk_is_flushed() {
    let main = r#"
import Foundation
var done: [() -> Void] = []
var allowed: [Int] = []
let before = BeforeSleep(flush: { done.append($0) })
if !before.listen() { exit(1) }
before.hear(BeforeSleep.maySleep, 1) { allowed.append($0) }
if allowed != [1] || !done.isEmpty { exit(2) }
before.hear(BeforeSleep.willSleep, 2) { allowed.append($0) }
if allowed != [1] || done.count != 1 { exit(3) }
done[0]()
if allowed != [1, 2] { exit(4) }
// It is awake again, which nobody waits for.
before.hear(0xE000_0300, 3) { allowed.append($0) }
if allowed != [1, 2] || done.count != 1 { exit(5) }
"#;
    helpers_own(&["macsleep.swift"], main);
}

/// The setting reaches both, the disk's own flush and the flushes beside it, and the Mac's sleep reaches the latter.
#[test]
fn the_helper_wires_its_flushes() {
    let own = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vmm");
    let helper = std::fs::read_to_string(own.join("vmm.swift")).unwrap();
    for wired in [
        "let guestFlushes = guestFlush(options[\"--flush\"])",
        "synchronizationMode: guestFlushes)",
        "ImageFlush(image: data, guest: guestFlushes)",
        "if !BeforeSleep(flush: { done in imageFlush?.start(then: done) ?? done() }).listen() {",
    ] {
        assert_eq!(helper.matches(wired).count(), 1, "{wired}");
    }
    // The guest asks for its flush before a trim there.
    let flushes = std::fs::read_to_string(own.join("imageflush.swift")).unwrap();
    let port = doze_guest::trims::FLUSH_PORT;
    assert!(flushes.contains(&format!("let imageFlushPort: UInt32 = {port}\n")));
    assert!(helper.contains("\nimageFlush?.serve(vm)\n"));
}

/// Nothing but a power cut shows an end of the helper that forgets the last flush.
#[test]
fn every_end_of_the_helper_flushes_first() {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vmm/vmm.swift");
    let helper = std::fs::read_to_string(source).unwrap();
    let mut ends = helper.lines().filter(|l| l.contains("exit(")).peekable();
    assert!(ends.peek().is_some());
    for line in ends {
        let before_the_disk = line.trim() == "exit(64)";
        assert!(
            before_the_disk || line.contains("cleanup(); exit("),
            "{line}"
        );
    }
    let cleanup = helper.split("func cleanup() {").nth(1).unwrap();
    assert!(cleanup.trim_start().starts_with("imageFlush?.last()"));
}

/// The setting reaches the helper that is started next.
#[test]
fn every_flush_is_full_when_the_setting_says_so() {
    let top = std::env::temp_dir().join(format!("dzv-fullflush-{}", std::process::id()));
    let helper = Helper::new(&Config::new(&top.join("data"), &top, &top));
    assert_eq!(helper.flush_args(), [""; 0]);
    helper.set_full_flush(true);
    assert_eq!(helper.flush_args(), ["--flush", "full"]);
}

/// The helper answers when a flush has failed, however long that takes.
#[test]
fn a_flush_that_fails_is_told() {
    fn fails(line: &str, _: Instant) -> &'static str {
        assert!(line.contains("flush-failed"));
        "{\"ok\":true,\"why\":\"Input/output error\"}\n"
    }
    let (helper, ended) = stand_in("flushfail", PATIENT, Some(fails));
    let (tx, rx) = std::sync::mpsc::channel();
    helper.when_a_flush_fails(Box::new(move |why| tx.send(why).unwrap()));
    assert_eq!(rx.recv().unwrap(), "Input/output error");
    helper.signal("-TERM");
    ended.join().unwrap();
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

/// What the daemon says of a set the helper refused, by what each helper answers.
#[test]
fn a_set_of_folders_that_is_refused_says_why() {
    fn refuses(line: &str, _: Instant) -> &'static str {
        if line.len() > 4096 {
            "{\"ok\":false,\"error\":\"not a request\"}\n"
        } else if line.contains("/shut") {
            "{\"ok\":false,\"error\":\"/shut: Permission denied\"}\n"
        } else if line.contains("/new") {
            "{\"ok\":true,\"keeps\":true}\n"
        } else {
            "{\"ok\":true}\n"
        }
    }
    let (helper, ended) = stand_in("binds", PATIENT, Some(refuses));
    let ask = |dirs: &[String]| {
        let dirs = dirs.iter().map(|d| (d.replace('/', ""), d.clone()));
        helper.set_binds(&dirs.collect(), &BTreeSet::new())
    };
    assert!(ask(&["/new".into()]).unwrap());
    assert!(!ask(&["/old".into()]).unwrap());
    let shut = ask(&["/shut".into()]).unwrap_err().message;
    assert!(shut.ends_with("folder: /shut: Permission denied"), "{shut}");
    let many: Vec<String> = (0..200).map(|n| format!("/Users/me/project-{n}")).collect();
    let over = ask(&many).unwrap_err().message;
    assert!(over.contains("started by an older engine"), "{over}");
    assert!(over.contains("not 200: stop the engine"), "{over}");
    helper.signal("-TERM");
    ended.join().unwrap();
}

/// The helper's own half: what it takes for a folder, a request of 200 folders and one that is too long.
#[cfg(target_os = "macos")]
#[test]
fn the_helper_keeps_a_folder_that_is_gone_and_refuses_a_new_one() {
    let main = r#"
import Foundation
let top = CommandLine.arguments[1]
func check(_ ok: Bool, _ code: Int32) { if !ok { print("check \(code)"); exit(code) } }
func leads(_ to: String) -> String? { try? FileManager.default.destinationOfSymbolicLink(atPath: to) }
func why(_ dirs: [String: String], _ shown: [String: String] = [:], _ gone: Set<String> = []) -> String? {
    do { try folders.turn(dirs, shown: shown, gone: gone); return nil } catch { return (error as! Refused).why }
}
for name in ["", "/a", "/shut", "/binds"] { mkdir(top + name, 0o700) }
symlink("/nowhere", top + "/binds/left")
mkdir(top + "/binds/.gone-left", 0o500)
func there(_ path: String) -> Bool { access(path, F_OK) == 0 }
let folders = BindFolders(run: top)!
check(leads(folders.link("left")) == nil && !there(folders.empty("left")), 1)
let (a, b) = (["a": top + "/a"], ["b": top + "/b"])
check(why(a) == nil && leads(folders.link("a")) == top + "/a", 2)
check(why(b) == top + "/b: No such file or directory", 3)
// Shown already: its link leads to a folder all the same, and back when it is back.
rmdir(top + "/a")
check(why(a, a) == nil && leads(folders.link("a")) == folders.empty("a"), 4)
check(unshowable(folders.link("a")) == nil, 5)
mkdir(top + "/a", 0o700)
check(why(a, a) == nil && leads(folders.link("a")) == top + "/a" && !there(folders.empty("a")), 6)
// Two that are gone at once are two folders to macOS: it counts how often it was given each.
let two = ["a": top + "/a", "c": top + "/c"]
check(why(two, two, ["a", "c"]) == nil && leads(folders.link("a")) != leads(folders.link("c")), 7)
check(there(folders.link("a")) && there(folders.link("c")), 21)
chmod(top + "/shut", 0)
if getuid() != 0 { check(why(["s": top + "/shut"]) == top + "/shut: Permission denied", 8) }
FileManager.default.createFile(atPath: top + "/file", contents: nil)
check(why(["f": top + "/file"]) == top + "/file: Not a directory", 9)
check(why(["../x": top + "/a"]) != nil, 10)
folders.forget(["a", "c"])
check(leads(folders.link("a")) == nil && !there(folders.empty("a")) && !there(folders.empty("c")), 11)
// macOS holds only so much of all the folders a machine was ever shown.
let many = Dictionary(uniqueKeysWithValues: (0..<2000).map { ("\($0)", "/Users/me/projects/one-\($0)") })
check((try? folders.weigh(many, ever: [])) != nil, 12)
check((try? folders.weigh(many, ever: Set(many.values))) != nil, 13)
check((try? folders.weigh(many, ever: Set((0..<2000).map { "/elsewhere/\($0)" }))) == nil, 14)
// A request in pieces, as a socket gives it.
func line(_ text: String, most: Int = longestRequest) -> Data? {
    var left = Array(text.utf8)[...]
    let read = requestLine(most: most) { into, count in
        let part = left.prefix(min(count, 1000))
        part.withUnsafeBytes { into.copyMemory(from: $0.baseAddress!, byteCount: part.count) }
        left = left.dropFirst(part.count)
        return part.count
    }
    check(left.isEmpty, 15)
    return read
}
let long = String(repeating: "x", count: 20000)
check(line(long + "\n") == Data(long.utf8), 16)
check(line(long) == Data(long.utf8), 17)
check(line(long + "\n", most: 19999) == nil, 18)
check(line(long + "\n", most: 20000) != nil, 19)
check(line("\n") == Data(), 20)
chmod(top + "/shut", 0o700)
"#;
    helpers_own(&["bindfolders.swift"], main);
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
        if from.elapsed() < Duration::from_millis(100) {
            ""
        } else if from.elapsed() < Duration::from_millis(300) {
            // Its main queue did not get to it: the deadline is still set.
            "{\"ok\":false}\n"
        } else {
            "{\"ok\":true,\"stopping\":false}\n"
        }
    }
    let (helper, ended) = stand_in("soon", PATIENT, Some(soon));
    let asked = Instant::now();
    assert_eq!(helper.ensure(), Ok(true));
    assert!(asked.elapsed() > Duration::from_millis(250));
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
