//! Against a real tar (the bsdtar every Mac has at /usr/bin/tar): it reads what the writer writes, and the
//! reader reads what it writes in each of its formats.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::process::{Command, Stdio};

use super::tests::{archive, read};
use super::*;

const TAR: &str = "/usr/bin/tar";

#[test]
fn a_real_tar_extracts_what_the_writer_writes() {
    let long = format!("{}/{}", "deep".repeat(40), "name".repeat(30));
    let entry = |path: &str, kind: Kind, mode: u32, link: &str, size: usize| Entry {
        path: path.into(),
        kind,
        mode,
        size: size as u64,
        mtime: 981_173_106,
        link: link.into(),
        // A real tar run by a user who is not root gives files to that user whatever the archive says.
        ..Entry::default()
    };
    let big = vec![0x5a; 70_000];
    let entries = vec![
        (entry("top", Kind::Dir, 0o750, "", 0), vec![]),
        (
            entry("top/plain", Kind::File, 0o640, "", 6),
            b"hello\n".to_vec(),
        ),
        (
            entry("top/big", Kind::File, 0o755, "", big.len()),
            big.clone(),
        ),
        (entry("top/link", Kind::Symlink, 0o777, "plain", 0), vec![]),
        (
            entry("top/hard", Kind::Hardlink, 0o640, "top/plain", 0),
            vec![],
        ),
        (entry(&long, Kind::File, 0o600, "", 4), b"far\n".to_vec()),
        (entry("top/caf\u{e9}", Kind::File, 0o644, "", 0), vec![]),
    ];
    let bytes = archive(&entries);
    let dir = tempfile::tempdir().unwrap();
    let tar = dir.path().join("a.tar");
    std::fs::write(&tar, &bytes).unwrap();
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let done = Command::new(TAR)
        .arg("-xpf")
        .arg(&tar)
        .arg("-C")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let meta = |path: &str| std::fs::symlink_metadata(out.join(path)).unwrap();
    assert_eq!(meta("top").permissions().mode() & 0o7777, 0o750);
    assert_eq!(std::fs::read(out.join("top/plain")).unwrap(), b"hello\n");
    assert_eq!(meta("top/plain").permissions().mode() & 0o7777, 0o640);
    assert_eq!(meta("top/plain").mtime(), 981_173_106);
    assert_eq!(std::fs::read(out.join("top/big")).unwrap(), big);
    assert_eq!(
        std::fs::read_link(out.join("top/link")).unwrap().to_str(),
        Some("plain")
    );
    assert_eq!(meta("top/hard").ino(), meta("top/plain").ino());
    assert_eq!(std::fs::read(out.join(&long)).unwrap(), b"far\n");
    assert!(out.join("top/caf\u{e9}").exists());
}

#[test]
fn the_reader_reads_what_a_real_tar_writes_in_each_format() {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("tree");
    let long = "long-directory-name-".repeat(8);
    std::fs::create_dir_all(top.join(&long).join(&long)).unwrap();
    std::fs::write(top.join("plain"), b"hello\n").unwrap();
    std::fs::write(top.join(&long).join(&long).join("far"), vec![9u8; 5000]).unwrap();
    std::fs::set_permissions(top.join("plain"), std::fs::Permissions::from_mode(0o4750)).unwrap();
    symlink("plain", top.join("link")).unwrap();
    symlink("t".repeat(180), top.join("long-link")).unwrap();
    std::fs::hard_link(top.join("plain"), top.join("zz-hard")).unwrap();
    for format in ["ustar", "pax", "gnutar", "v7"] {
        let made = Command::new(TAR)
            .args(["-cf", "-", "--format", format, "-C"])
            .arg(dir.path())
            .arg("tree")
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        // ustar and v7 cannot hold the long names: the tar says so and leaves them out, which is its affair.
        let strict = matches!(format, "pax" | "gnutar");
        assert!(made.status.success() || !strict, "{format}");
        let (entries, ended) = read(&made.stdout, 1000).unwrap_or_else(|e| panic!("{format}: {e}"));
        assert!(ended, "{format}");
        let find = |path: &str| entries.iter().find(|(e, _)| e.path == path.as_bytes());
        let (plain, content) = find("tree/plain").unwrap_or_else(|| panic!("{format}: plain"));
        assert_eq!(
            (plain.kind, plain.mode, content.as_slice()),
            (Kind::File, 0o4750, b"hello\n".as_slice()),
            "{format}"
        );
        assert_eq!(find("tree").unwrap().0.kind, Kind::Dir, "{format}");
        let (link, _) = find("tree/link").unwrap();
        assert_eq!(
            (link.kind, link.link.as_slice()),
            (Kind::Symlink, b"plain".as_slice()),
            "{format}"
        );
        let (hard, _) = find("tree/zz-hard").unwrap();
        assert_eq!(
            (hard.kind, hard.link.as_slice()),
            (Kind::Hardlink, b"tree/plain".as_slice()),
            "{format}"
        );
        if strict {
            let far = format!("tree/{long}/{long}/far");
            assert_eq!(find(&far).unwrap().1, vec![9u8; 5000], "{format}");
            assert_eq!(
                find("tree/long-link").unwrap().0.link,
                "t".repeat(180).as_bytes(),
                "{format}"
            );
        }
    }
}
