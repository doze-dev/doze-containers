//! Whole trees through a bind: 20,000 files checked byte for byte, a tarball unpacked and read back,
//! `git status` on a real repository, a file past 2 GiB.

use std::path::Path;
use std::process::Command;
use std::time::Instant;

use super::Rig;
use super::files::mac;
use crate::scenarios::Tally;

/// A tree shaped like `node_modules`: `count` small files in packages three directories deep. Each file's
/// content follows from its path, so whoever reads it can check every byte without a list.
pub(crate) fn make_tree(root: &Path, count: usize) {
    for n in 0..count {
        let dir = root.join(format!("pkg{:03}/lib/m{}", n / 100, n % 7));
        std::fs::create_dir_all(&dir).unwrap();
        let relative = format!("pkg{:03}/lib/m{}/f{n}.js", n / 100, n % 7);
        let line = format!("// {relative}\n");
        let size = 200 + (n * 37) % 3800;
        let content: String = line.chars().cycle().take(size).collect();
        std::fs::write(root.join(&relative), content).unwrap();
    }
}

/// Checks a tree made by [`make_tree`] from inside a container: every file there, every byte right.
pub(crate) const CHECK_TREE: &str = r#"
import os, sys, itertools
root, count = sys.argv[1], int(sys.argv[2])
seen = wrong = 0
for directory, _, files in os.walk(root):
    for name in files:
        path = os.path.join(directory, name); relative = os.path.relpath(path, root)
        n = int(name[1:-3]); size = 200 + (n * 37) % 3800
        line = ("// " + relative + "\n").encode()
        want = (line * (size // len(line) + 1))[:size]
        seen += 1
        if open(path, "rb").read() != want: wrong += 1
print("files", seen, "wrong", wrong, "expected", count)
"#;

const DIGEST: &str =
    "cd \"$1\" && find . -type f | LC_ALL=C sort | xargs cat | sha256sum | cut -c1-64";

pub(crate) fn trees(rig: &mut Rig, t: &mut Tally) {
    println!("whole trees");
    let tree = rig.fresh("tree");
    let modules = tree.join("node_modules");
    make_tree(&modules, 20_000);
    std::fs::write(tree.join("check.py"), CHECK_TREE).unwrap();
    let mount = rig.bound(&tree, "/t", false);
    let start = Instant::now();
    let (_, out, err) = rig.sh(
        "python3 /t/check.py /t/node_modules 20000",
        vec![mount.clone()],
    );
    t.check(
        "20,000 files read through the bind, every byte as the Mac wrote it",
        out == "files 20000 wrong 0 expected 20000\n",
        (&out, &err),
    );
    println!("    ({:?} in all)", start.elapsed());

    // An install: a tarball of the tree unpacked into the bind by the container, then read back by it and
    // compared on the Mac.
    // Without the Mac's own metadata: its tar would add a `._name` file for each file with an attribute.
    let packed = Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .args(["--no-mac-metadata", "-cf", "modules.tar", "node_modules"])
        .current_dir(&tree)
        .status();
    assert!(packed.unwrap().success());
    let script = format!(
        "mkdir /t/installed && tar -xf /t/modules.tar -C /t/installed && python3 /t/check.py /t/installed/node_modules 20000 && sh -c '{DIGEST}' sh /t/installed"
    );
    let start = Instant::now();
    let (_, out, err) = rig.sh(&script, vec![mount.clone()]);
    let unpack = start.elapsed();
    let on_mac = mac(
        "sh",
        &[
            "-c",
            &DIGEST.replace("sha256sum", "shasum -a 256"),
            "sh",
            "installed",
        ],
        &tree,
    );
    let same = Command::new("diff")
        .args(["-rq", "node_modules", "installed/node_modules"])
        .current_dir(&tree)
        .status();
    t.check(
        "a tarball of 20,000 files unpacked into the bind: read back right, and the Mac has the same tree",
        out.starts_with("files 20000 wrong 0 expected 20000\n")
            && out.lines().nth(1) == Some(on_mac.trim())
            && on_mac.trim().len() == 64
            && same.unwrap().success(),
        (&out, &err, &on_mac),
    );
    println!("    (unpack, check and digest in {unpack:?})");
    git_status(rig, t, &tree, mount.clone());
    two_gigabytes(rig, t, &tree, mount);
}

fn git_status(rig: &mut Rig, t: &mut Tally, tree: &Path, mount: doze_runspec::Mount) {
    // A real repository: this one, cloned on the Mac (no network), then changed on the Mac.
    let source = format!("file://{}", crate::repo().display());
    let cloned = Command::new("git")
        .args(["clone", "-q", "--depth", "1", "--no-local", &source, "repo"])
        .current_dir(tree)
        .status();
    assert!(cloned.unwrap().success(), "git clone");
    let repo = tree.join("repo");
    std::fs::write(repo.join("Cargo.toml"), "changed on the Mac\n").unwrap();
    std::fs::write(repo.join("untracked-file.txt"), "new\n").unwrap();
    std::fs::remove_file(repo.join("README.md")).unwrap();
    std::fs::create_dir_all(repo.join("crates/new-dir")).unwrap();
    std::fs::write(repo.join("crates/new-dir/x.rs"), "fn x() {}\n").unwrap();
    let files = mac("git", &["ls-files"], &repo).lines().count();
    let on_mac = mac("git", &["status", "--porcelain"], &repo);
    let script =
        "git config --global --add safe.directory '*'; cd /t/repo && git status --porcelain";
    let start = Instant::now();
    let (_, first, err) = rig.sh(script, vec![mount.clone()]);
    let took = start.elapsed();
    let (_, second, _) = rig.sh(script, vec![mount]);
    let back = mac("git", &["status", "--porcelain"], &repo);
    t.check(
        &format!("git status on a repository of {files} files says the same in the container as on the Mac"),
        !on_mac.is_empty() && first == on_mac && second == on_mac && back == on_mac,
        (&first, &on_mac, &err),
    );
    println!(
        "    ({} lines of status; the first run in the container took {took:?})",
        on_mac.lines().count()
    );
}

const BIG: &str = r#"
import hashlib, os, sys
size = (2 << 30) + 12345
# Written here: a pattern that differs at every megabyte, so a block read from the wrong place is seen.
h = hashlib.sha256()
with open("/t/big-from-guest", "wb") as f:
    left, n = size, 0
    while left:
        chunk = (n.to_bytes(8, "little") * 131072)[:min(left, 1 << 20)]
        f.write(chunk); h.update(chunk); left -= len(chunk); n += 1
print("wrote", os.stat("/t/big-from-guest").st_size, h.hexdigest())
h = hashlib.sha256()
with open("/t/big-from-mac", "rb") as f:
    while True:
        chunk = f.read(1 << 20)
        if not chunk: break
        h.update(chunk)
    f.seek(size - 8); tail = f.read()
print("read", os.stat("/t/big-from-mac").st_size, h.hexdigest(), len(tail))
"#;

fn two_gigabytes(rig: &mut Rig, t: &mut Tally, tree: &Path, mount: doze_runspec::Mount) {
    // The Mac's file: 2 GiB and a bit, each megabyte different.
    let size: u64 = (2 << 30) + 12345;
    let writer = "import sys\nsize=(2<<30)+12345\nf=open('big-from-mac','wb')\nn=0\nwhile size:\n    c=(n.to_bytes(8,'little')*131072)[:min(size,1<<20)]\n    f.write(c); size-=len(c); n+=7\n";
    assert!(
        Command::new("python3")
            .args(["-c", writer])
            .current_dir(tree)
            .status()
            .unwrap()
            .success()
    );
    let (_, out, err) = rig.py(BIG, vec![mount]);
    let digest = |name: &str| {
        mac("shasum", &["-a", "256", name], tree)
            .split(' ')
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    let (from_guest, from_mac) = (digest("big-from-guest"), digest("big-from-mac"));
    let lines: Vec<&str> = out.lines().collect();
    t.check(
        "a file of 2 GiB and 12,345 bytes: written in the container and hashed on the Mac, and the reverse",
        lines.first() == Some(&format!("wrote {size} {from_guest}").as_str())
            && lines.get(1) == Some(&format!("read {size} {from_mac} 8").as_str()),
        (&out, &err, &from_guest, &from_mac),
    );
    let _ = std::fs::remove_file(tree.join("big-from-guest"));
    let _ = std::fs::remove_file(tree.join("big-from-mac"));
}
