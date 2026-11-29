//! What files do through a bind: both sides seeing each other's writes, mmap, locks, rename and unlink of an
//! open file, links, holes, a file past 2 GiB, odd names, extended attributes; then whole trees: 20,000 files
//! checked byte for byte, `git status`, a tarball unpacked and read back.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use doze_runspec::ContainerRequest;

use super::Rig;
use crate::scenarios::Tally;
use crate::shell;

/// Runs a command on the Mac and gives its standard output.
pub(crate) fn mac(program: &str, args: &[&str], dir: &Path) -> String {
    let output = Command::new(program).args(args).current_dir(dir).output();
    let output = output.unwrap_or_else(|e| panic!("{program}: {e}"));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn wait_for(path: &Path) -> Duration {
    let start = Instant::now();
    while !path.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{} never appeared",
            path.display()
        );
        std::thread::sleep(Duration::from_micros(200));
    }
    start.elapsed()
}

const BOTH_WAYS: &str = r#"
import os, time
def wait(path, want=None):
    start = time.time()
    while time.time() - start < 20:
        try:
            data = open(path).read()
            if want is None or data == want: return round((time.time() - start) * 1000, 1), data
        except FileNotFoundError: pass
    return None, None
open("/w/from-container", "w").write("c1")
print("new file from the Mac after ms:", *wait("/w/from-mac"))
open("/w/seen-1", "w").write("")
print("in-place change from the Mac after ms:", *wait("/w/from-mac", "m1-then-m2"))
open("/w/seen-2", "w").write("")
print("replaced by rename on the Mac after ms:", *wait("/w/from-mac", "m3"))
open("/w/seen-3", "w").write("")
start = time.time()
while os.path.exists("/w/from-container") and time.time() - start < 20: pass
print("removed on the Mac, gone here after ms:", round((time.time() - start) * 1000, 1), os.path.exists("/w/from-container"))
"#;

const INSIDE: &str = r#"
import os, mmap, fcntl, hashlib
os.chdir("/w")
# mmap: read what the Mac wrote, write through a shared mapping.
with open("mapped", "r+b") as f:
    m = mmap.mmap(f.fileno(), 0)
    print("mmap read:", m[:8], hashlib.sha256(m[:]).hexdigest()[:16])
    m[0:8] = b"CHANGED!"; m[1048576-8:] = b"THE-END!"; m.flush(); m.close()
# Rename over an open file, and unlink of an open file.
open("a", "w").write("old a"); held = open("a")
open("b", "w").write("new a"); os.rename("b", "a")
print("rename over open:", repr(held.read()), repr(open("a").read()))
gone = open("doomed", "w+"); gone.write("still here"); gone.flush(); os.unlink("doomed")
gone.seek(0); print("unlinked open:", repr(gone.read()), os.path.exists("doomed"), os.fstat(gone.fileno()).st_nlink)
gone.write(" and written"); gone.flush(); gone.seek(0); print("unlinked written:", repr(gone.read()))
# Hard links.
open("one", "w").write("linked"); os.link("one", "two")
s1, s2 = os.stat("one"), os.stat("two")
print("hard link:", s1.st_nlink, s1.st_ino == s2.st_ino, open("two").read())
# A sparse file: 1 GiB long, 8 kB written.
with open("sparse", "wb") as f:
    f.write(b"x" * 4096); f.seek((1 << 30) - 4096); f.write(b"y" * 4096)
s = os.stat("sparse"); print("sparse:", s.st_size, s.st_blocks * 512 < (16 << 20))
with open("sparse", "rb") as f:
    f.seek(512 << 20); print("hole reads zero:", f.read(4096) == bytes(4096), f.seek(0, os.SEEK_DATA), f.seek(4096, os.SEEK_HOLE) < (1 << 30))
# Extended attributes.
for name in ["user.doze", "trusted.doze", "security.capability"]:
    try:
        os.setxattr("one", name, b"\x01\x00\x00\x02\x00\x04\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00" if "cap" in name else b"v")
        print("xattr", name, "set, reads back", len(os.getxattr("one", name)), os.listxattr("one"))
    except OSError as e: print("xattr", name, e.strerror)
"#;

const LOCKER: &str = r#"
import fcntl, os, sys, time
kind, path, hold = sys.argv[1], sys.argv[2], float(sys.argv[3])
f = open(path, "a+")
try:
    if kind == "flock": fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
    else: fcntl.lockf(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
    print(kind, "taken", flush=True)
    open(path + "." + kind + ".held", "w").write("")
    time.sleep(hold)
except OSError as e: print(kind, "refused:", e.strerror, flush=True)
"#;

pub(crate) fn semantics(rig: &mut Rig, t: &mut Tally) {
    println!("file semantics through the bind");
    let tree = rig.fresh("files");
    let mount = rig.bound(&tree, "/w", false);

    // Both ways, while a container runs.
    let request = ContainerRequest {
        mounts: vec![mount.clone()],
        entrypoint: Some(vec![String::new()]),
        command: Some(vec!["python3".into(), "-c".into(), BOTH_WAYS.to_owned()]),
        ..ContainerRequest::default()
    };
    rig.vm.prepare("b-both", &rig.tools);
    let spec = rig.vm.spec("b-both", &rig.tools, &request);
    let stdio = rig.vm.start("b-both", spec).unwrap();
    let seen = wait_for(&tree.join("from-container"));
    std::fs::write(tree.join("from-mac"), "m1").unwrap();
    wait_for(&tree.join("seen-1"));
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(tree.join("from-mac"))
        .unwrap();
    std::io::Write::write_all(&mut file, b"-then-m2").unwrap();
    drop(file);
    wait_for(&tree.join("seen-2"));
    std::fs::write(tree.join(".tmp"), "m3").unwrap();
    std::fs::rename(tree.join(".tmp"), tree.join("from-mac")).unwrap();
    wait_for(&tree.join("seen-3"));
    std::fs::remove_file(tree.join("from-container")).unwrap();
    let exit = rig.vm.wait_progressing("b-both", &stdio).unwrap();
    let out = rig.vm.client.stdout(&stdio);
    rig.vm.release("b-both");
    println!(
        "{}",
        out.trim_end()
            .replace('\n', "\n    ")
            .replacen("", "    ", 1)
    );
    println!("    the container's new file was on the Mac within {seen:?} of being looked for");
    t.check(
        "a write on either side is seen on the other: new file, change in place, replace by rename, removal",
        exit.code == 0
            && out.contains("m1\n")
            && out.contains("m1-then-m2\n")
            && out.contains(" m3\n")
            && out.ends_with("False\n"),
        (&out, rig.vm.client.stderr(&stdio)),
    );

    // One container: mmap, rename and unlink of open files, links, holes, xattrs.
    let megabyte: Vec<u8> = (0..1_048_576u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(tree.join("mapped"), &megabyte).unwrap();
    let (exit, out, err) = rig.py(INSIDE, vec![mount.clone()]);
    println!(
        "{}",
        out.trim_end()
            .replace('\n', "\n    ")
            .replacen("", "    ", 1)
    );
    let after = std::fs::read(tree.join("mapped")).unwrap();
    t.check(
        "mmap: the Mac's bytes are read through a mapping, and a shared mapping's writes are on the Mac",
        out.contains("mmap read: b'\\x00\\x01\\x02\\x03\\x04\\x05\\x06\\x07'")
            && after.starts_with(b"CHANGED!")
            && after.ends_with(b"THE-END!")
            && after.len() == megabyte.len()
            && after.get(8..1000) == megabyte.get(8..1000),
        (&out, &err),
    );
    t.check(
        "rename over an open file: the open one keeps the old content, the name has the new",
        out.contains("rename over open: 'old a' 'new a'"),
        &out,
    );
    t.check(
        "an unlinked open file is still read and written; its name is gone",
        out.contains("unlinked open: 'still here' False")
            && out.contains("unlinked written: 'still here and written'")
            && !tree.join("doomed").exists(),
        &out,
    );
    let links =
        std::os::unix::fs::MetadataExt::nlink(&std::fs::metadata(tree.join("one")).unwrap());
    t.check(
        "a hard link: two names, one inode, link count 2 on both sides",
        out.contains("hard link: 2 True linked") && links == 2,
        (&out, links),
    );
    let blocks =
        std::os::unix::fs::MetadataExt::blocks(&std::fs::metadata(tree.join("sparse")).unwrap());
    t.check(
        "a sparse file stays sparse on the Mac, and its hole reads as zeros",
        out.contains("sparse: 1073741824 True")
            && out.contains("hole reads zero: True")
            && blocks * 512 < (16 << 20),
        (&out, blocks),
    );
    let on_mac = mac("xattr", &["-l", "one"], &tree);
    println!("    xattrs of the file on the Mac: {:?}", on_mac.trim());
    t.check(
        "extended attributes: what happens is recorded",
        exit.code == 0 && out.contains("xattr user.doze"),
        &err,
    );
    locks(rig, t, &tree, mount);
}

/// Locks between two containers, and between a container and a process on the Mac.
fn locks(rig: &mut Rig, t: &mut Tally, tree: &Path, mount: doze_runspec::Mount) {
    std::fs::write(tree.join("locker.py"), LOCKER).unwrap();
    let mut verdicts = Vec::new();
    for kind in ["flock", "fcntl"] {
        // Container A takes the lock and holds it; container B asks for it.
        let hold = ContainerRequest {
            mounts: vec![mount.clone()],
            ..shell(&format!("python3 /w/locker.py {kind} /w/lockfile 3"))
        };
        let name = format!("b-lock-{kind}");
        rig.vm.prepare(&name, &rig.tools);
        let spec = rig.vm.spec(&name, &rig.tools, &hold);
        let stdio = rig.vm.start(&name, spec).unwrap();
        wait_for(&tree.join(format!("lockfile.{kind}.held")));
        let (_, second, _) = rig.sh(
            &format!("python3 /w/locker.py {kind} /w/lockfile 0"),
            vec![mount.clone()],
        );
        // A process on the Mac asks for it too, while A still holds it.
        let on_mac = mac("python3", &["locker.py", kind, "lockfile", "0"], tree);
        rig.vm.wait_progressing(&name, &stdio).unwrap();
        rig.vm.release(&name);
        std::fs::remove_file(tree.join(format!("lockfile.{kind}.held"))).unwrap();
        // The other way: the Mac holds it, a container asks.
        let mut holder = Command::new("python3")
            .args(["locker.py", kind, "lockfile", "3"])
            .current_dir(tree)
            .spawn()
            .unwrap();
        wait_for(&tree.join(format!("lockfile.{kind}.held")));
        let (_, against_mac, _) = rig.sh(
            &format!("python3 /w/locker.py {kind} /w/lockfile 0"),
            vec![mount.clone()],
        );
        holder.wait().unwrap();
        std::fs::remove_file(tree.join(format!("lockfile.{kind}.held"))).unwrap();
        verdicts.push((
            kind,
            second.trim().to_owned(),
            on_mac.trim().to_owned(),
            against_mac.trim().to_owned(),
        ));
    }
    for (kind, second, on_mac, against_mac) in &verdicts {
        println!(
            "    {kind}: held by a container, a second container: {second:?}; a Mac process: {on_mac:?}; held by the Mac, a container: {against_mac:?}"
        );
    }
    t.check(
        "flock and fcntl locks hold between two containers",
        verdicts
            .iter()
            .all(|(_, second, _, _)| second.contains("refused")),
        &verdicts,
    );
    let across = verdicts
        .iter()
        .all(|(_, _, mac, guest)| mac.contains("refused") && guest.contains("refused"));
    println!("    locks between a container and a Mac process hold: {across}");
}

const NAMES: &str = r#"
import os, unicodedata
os.chdir("/n")
names = sorted(os.listdir("."))
form = lambda n: "NFC" if unicodedata.normalize("NFC", n) == n and unicodedata.normalize("NFD", n) != n else ("NFD" if unicodedata.normalize("NFD", n) == n and unicodedata.normalize("NFC", n) != n else "plain")
for n in names: print("listed", n.encode(), form(n))
nfc, nfd = "café-mac-nfc", "café-mac-nfd"
for label, made, other in [("made NFC on the Mac", nfc, unicodedata.normalize("NFD", nfc)), ("made NFD on the Mac", nfd, unicodedata.normalize("NFC", nfd))]:
    print(label, "| by its own bytes:", os.path.exists(made), "| by the other form:", os.path.exists(other))
open("ü-guest", "w").write("nfc from the guest")
try:
    fd = os.open("ü-guest", os.O_CREAT | os.O_EXCL | os.O_WRONLY); os.write(fd, b"nfd from the guest"); print("second form: made as another file")
except FileExistsError: print("second form: exists already (one file on the Mac)")
print("guest forms listed:", [n.encode() for n in sorted(os.listdir(".")) if n.endswith("-guest")])
# Case.
print("Mac's Readme.md opened as README.MD:", os.path.exists("README.MD"), "| listed as:", [n for n in os.listdir(".") if n.lower() == "readme.md"])
open("case.txt", "w").write("lower")
try:
    fd = os.open("CASE.TXT", os.O_CREAT | os.O_EXCL | os.O_WRONLY); print("CASE.TXT: made as another file")
except FileExistsError: print("CASE.TXT: exists already")
open("CASE.TXT", "w").write("UPPER")
print("after writing CASE.TXT:", [n for n in sorted(os.listdir(".")) if n.lower() == "case.txt"], "case.txt holds", open("case.txt").read())
os.mkdir("Dir"); 
try: os.mkdir("dir"); print("dir and Dir: two directories")
except FileExistsError: print("dir and Dir: one directory")
# Long names.
for length in [255, 256]:
    try: open("L" * length, "w").close(); print("name of", length, "bytes: made")
    except OSError as e: print("name of", length, "bytes:", e.strerror)
try: open("é" * 128, "w").close(); print("128 two-byte characters (256 bytes): made")
except OSError as e: print("128 two-byte characters (256 bytes):", e.strerror)
deep, longest = "/n/deep", 0
os.mkdir(deep)
for level in range(40):
    deep += "/" + "d" * 50
    try: os.mkdir(deep); open(deep + "/leaf", "w").write("deep"); longest = len(deep + "/leaf") - len("/n/")
    except OSError as e: print("a path beneath the bind of", len(deep) - len("/n/"), "bytes:", e.strerror); break
print("longest path beneath the bind that worked:", longest, "bytes")
"#;

pub(crate) fn names(rig: &mut Rig, t: &mut Tally) {
    println!("names: unicode forms, case, length");
    let tree = rig.fresh("names");
    std::fs::write(tree.join("caf\u{e9}-mac-nfc"), "nfc").unwrap();
    std::fs::write(tree.join("cafe\u{301}-mac-nfd"), "nfd").unwrap();
    std::fs::write(tree.join("Readme.md"), "readme").unwrap();
    let insensitive = tree.join("README.MD").exists();
    let mount = rig.bound(&tree, "/n", false);
    let (exit, out, err) = rig.py(NAMES, vec![mount]);
    println!("    (the Mac's volume is case-insensitive: {insensitive})");
    println!(
        "{}",
        out.trim_end()
            .replace('\n', "\n    ")
            .replacen("", "    ", 1)
    );
    let on_mac: Vec<String> = std::fs::read_dir(&tree)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| {
            n.to_lowercase() == "case.txt" || n.ends_with("-guest") || n.to_lowercase() == "dir"
        })
        .collect();
    println!("    on the Mac afterwards: {on_mac:?}");
    println!(
        "    (the bound directory's own path on the Mac is {} bytes)",
        tree.to_string_lossy().len()
    );
    t.check(
        "names: every probe ran; a 255-byte name is made, a 256-byte one refused",
        exit.code == 0
            && out.contains("name of 255 bytes: made")
            && out.contains("name of 256 bytes: Filename too long")
            && out.contains("longest path beneath the bind that worked:"),
        (&out, &err),
    );
    t.check(
        "names made on the Mac in either unicode form are listed with the Mac's bytes and open by them",
        out.contains("made NFC on the Mac | by its own bytes: True")
            && out.contains("made NFD on the Mac | by its own bytes: True"),
        &out,
    );
}
