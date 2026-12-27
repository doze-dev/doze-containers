//! Copy-up: an empty volume filled from the image, exactly, and only when it should be.

use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};

use doze_containers_proto::guest::Op;
use doze_runspec::Mount;

use crate::volumes::{create, volume, volumes, with};
use crate::{Agent, rootfs};

/// One line per entry of a tree: what kind it is, who owns it, its mode, its size and content, where a link
/// points, which entries are the same file, and how many blocks a file really takes.
fn manifest(top: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    let mut inodes: std::collections::BTreeMap<u64, String> = std::collections::BTreeMap::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        let path = top.join(&relative);
        let meta = std::fs::symlink_metadata(&path).unwrap();
        let kind = meta.file_type();
        let mut line = format!(
            "{} {:o} {}:{} mtime={}",
            relative.display(),
            meta.mode(),
            meta.uid(),
            meta.gid(),
            meta.mtime()
        );
        if kind.is_dir() {
            let mut names: Vec<_> = std::fs::read_dir(&path)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            names.sort();
            pending.extend(names.into_iter().rev().map(|name| relative.join(name)));
        } else if kind.is_symlink() {
            line += &format!(" -> {}", std::fs::read_link(&path).unwrap().display());
        } else if kind.is_file() {
            let content = std::fs::read(&path).unwrap();
            let sum = content.iter().fold(0u64, |sum, byte| {
                sum.wrapping_mul(1_099_511_628_211)
                    .wrapping_add(u64::from(*byte))
            });
            line += &format!(
                " size={} sum={sum:x} sparse={}",
                meta.size(),
                meta.blocks() * 512 < meta.size()
            );
            if meta.nlink() > 1 {
                let first = inodes
                    .entry(meta.ino())
                    .or_insert_with(|| relative.display().to_string());
                line += &format!(" same-as={first}");
            }
        } else {
            line += &format!(" rdev={:x}", meta.rdev());
        }
        let xattrs = std::process::Command::new("getfattr")
            .args(["-h", "-d", "-m", "-", "--absolute-names"])
            .arg(&path)
            .output()
            .unwrap();
        let attrs: Vec<&str> = std::str::from_utf8(&xattrs.stdout)
            .unwrap()
            .lines()
            .filter(|l| l.contains('='))
            .collect();
        if !attrs.is_empty() {
            line += &format!(" xattrs={attrs:?}");
        }
        lines.push(line);
    }
    lines
}

/// A layer whose `/content` holds one of everything a copy has to get right.
fn awkward_layer() -> String {
    let layer = PathBuf::from("/run/doze-guest-test/copy-layer");
    let _ = std::fs::remove_dir_all(&layer);
    let dir = layer.join("content");
    std::fs::create_dir_all(dir.join("sub/deeper")).unwrap();
    std::fs::create_dir_all(dir.join("empty-dir")).unwrap();
    std::fs::write(dir.join("plain"), b"plain content\n").unwrap();
    std::fs::write(dir.join("sub/deeper/file"), vec![7u8; 100_000]).unwrap();
    std::fs::write(dir.join("setuid"), b"#!/bin/sh\n").unwrap();
    std::fs::hard_link(dir.join("plain"), dir.join("sub/hard-link")).unwrap();
    symlink("plain", dir.join("link")).unwrap();
    symlink("/nowhere/at/all", dir.join("dangling")).unwrap();
    symlink("../../../../../../etc/passwd", dir.join("climbing")).unwrap();
    let sh = |script: &str| {
        assert!(
            std::process::Command::new("sh")
                .arg("-c")
                .arg(script)
                .current_dir(&dir)
                .status()
                .unwrap()
                .success(),
            "{script}"
        )
    };
    sh(
        "chown 1234:5678 plain sub; chmod 4755 setuid; chmod 0700 sub; chmod 1777 empty-dir; chown -h 42:43 link",
    );
    sh("mkfifo fifo; mknod null c 1 3; mknod disk b 7 0; chmod 600 fifo");
    sh(
        "truncate -s 8M sparse; printf tail | dd of=sparse bs=1 seek=8388000 conv=notrunc 2>/dev/null",
    );
    sh(
        "setfattr -n user.note -v hello plain; setfattr -n security.capability -v 0sAQAAAgAgAAAAAAAAAAAAAAAAAAA= setuid; setfattr -n user.on-dir -v x sub",
    );
    sh(
        "touch -d '2001-02-03 04:05:06' plain sub/deeper/file sub empty-dir; touch -h -d '2002-03-04 05:06:07' link",
    );
    sh("chown 999:998 .; chmod 2750 .; touch -d '1999-12-31 23:59:59' .");
    layer.display().to_string()
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn an_empty_volume_is_filled_from_the_image_exactly_and_only_once() {
    let layer = awkward_layer();
    let want = manifest(Path::new(&layer).join("content").as_path());
    assert!(
        want.iter().any(|l| l.contains("sparse=true"))
            && want.iter().any(|l| l.contains("same-as=plain"))
            && want.iter().any(|l| l.contains("security.capability")),
        "{want:#?}"
    );
    let mut agent = Agent::start("vol-copy");
    let data = Agent::data("vol-copy").join("volumes");
    let run = |agent: &mut Agent, id: &str, mounts: Vec<Mount>, script: &str| {
        agent
            .prepare_layers(id, &[rootfs(), layer.clone()], false)
            .unwrap();
        let stdio = agent
            .begin(id, &with(mounts, script))
            .unwrap_or_else(|fault| panic!("{}", fault.message));
        let out = agent.wait(&stdio);
        agent.release(id);
        out
    };
    // The first mount of an empty volume copies the image's directory in: every entry, and the directory's own
    // owner, mode and time.
    let (exit, out, err) = run(
        &mut agent,
        "c1",
        vec![volume("copied", "/content")],
        "cat /content/plain; echo added > /content/added",
    );
    assert_eq!((exit.code, out.as_str()), (0, "plain content\n"), "{err}");
    let mut got = manifest(&data.join("copied/_data"));
    let added = got
        .iter()
        .position(|l| l.starts_with("added "))
        .expect("what the container wrote is in the volume");
    got.remove(added);
    // The container wrote into the directory, which moved its time on; everything else must be the image's.
    let strip_top = |lines: &[String]| -> Vec<String> {
        lines
            .iter()
            .map(|l| {
                if l.starts_with(' ') {
                    l.split(" mtime=").next().unwrap().to_owned()
                } else {
                    l.clone()
                }
            })
            .collect()
    };
    assert_eq!(strip_top(&got), strip_top(&want));
    assert!(
        !data.join("copied/.copying").exists(),
        "the marker is gone once the copy is whole"
    );

    // A volume that has content is never touched again, even by an image that has other content there.
    std::fs::write(data.join("copied/_data/plain"), "changed in the volume\n").unwrap();
    std::fs::remove_file(data.join("copied/_data/sparse")).unwrap();
    let (_, out, _) = run(
        &mut agent,
        "c2",
        vec![volume("copied", "/content")],
        "cat /content/plain; ls /content/sparse 2>&1 | grep -c 'No such'",
    );
    assert_eq!(out, "changed in the volume\n1\n");

    // nocopy: nothing is copied. Read-only: it is still filled. A path the image does not have: an empty volume.
    let nocopy = Mount::Volume {
        name: Some("bare".into()),
        target: "/content".into(),
        read_only: false,
        nocopy: true,
        subpath: None,
    };
    assert_eq!(
        run(&mut agent, "c3", vec![nocopy], "ls -A /content | wc -l").1,
        "0\n"
    );
    let read_only = Mount::Volume {
        name: Some("filled-ro".into()),
        target: "/content".into(),
        read_only: true,
        nocopy: false,
        subpath: None,
    };
    assert_eq!(
        run(
            &mut agent,
            "c4",
            vec![read_only],
            "cat /content/plain; (echo x > /content/y) 2>&1 | grep -c Read-only"
        )
        .1,
        "plain content\n1\n"
    );
    assert_eq!(
        run(
            &mut agent,
            "c5",
            vec![volume("nothing-there", "/not/in/the/image")],
            "ls -A /not/in/the/image | wc -l; stat -c '%u %a' /not/in/the/image"
        )
        .1,
        "0\n0 755\n"
    );
    // An empty directory of the image still gives the volume its owner and mode.
    assert_eq!(
        run(
            &mut agent,
            "c6",
            vec![volume("just-meta", "/content/empty-dir")],
            "stat -c '%u %a' /content/empty-dir; ls -A /content/empty-dir | wc -l"
        )
        .1,
        "0 1777\n0\n"
    );

    // Cut off mid-copy: what was copied is undone, and the volume is filled again, not taken as whole.
    create(&mut agent, "cut-off");
    let staged = doze_guest::voldir::stage(&data.join("cut-off")).unwrap();
    std::fs::write(staged.join("half-a-file"), "tr").unwrap();
    assert_eq!(
        run(
            &mut agent,
            "c7",
            vec![volume("cut-off", "/content")],
            "ls /content/half-a-file 2>&1 | grep -c 'No such'; cat /content/plain"
        )
        .1,
        "1\nplain content\n"
    );
    assert!(!data.join("cut-off/.filling").exists());

    // Files beside an older agent's marker: refused where it would be filled, and kept where it would not.
    create(&mut agent, "older");
    std::fs::write(data.join("older/_data/PG_VERSION"), "18").unwrap();
    std::fs::write(data.join("older/.copying"), "").unwrap();
    agent
        .prepare_layers("c9", &[rootfs(), layer.clone()], false)
        .unwrap();
    let fill = with(vec![volume("older", "/content")], "true");
    let why = agent.begin("c9", &fill).unwrap_err();
    assert!(why.message.contains("older:/path:nocopy"), "{why:?}");
    assert_eq!(why.exit_code, Some(125));
    agent.release("c9");
    let keep = Mount::Volume {
        name: Some("older".into()),
        target: "/content".into(),
        read_only: false,
        nocopy: true,
        subpath: None,
    };
    assert_eq!(
        run(&mut agent, "c9", vec![keep], "ls -A /content").1,
        "PG_VERSION\n"
    );
    assert!(!data.join("older/.copying").exists());

    // An anonymous volume (the image's VOLUME, or -v /path) is filled the same way: to the agent it is a volume
    // with a name, the one the engine drew.
    let anonymous = Mount::Volume {
        name: None,
        target: "/content".into(),
        read_only: false,
        nocopy: false,
        subpath: None,
    };
    agent
        .prepare_layers("c8", &[rootfs(), layer.clone()], false)
        .unwrap();
    let stdio = agent
        .begin(
            "c8",
            &with(
                vec![anonymous],
                "cat /content/plain; grep -c ' /content ' /proc/self/mountinfo",
            ),
        )
        .unwrap();
    assert_eq!(agent.wait(&stdio).1, "plain content\n1\n");
    let kept = agent.release_keeping("c8");
    let [name] = kept.as_slice() else {
        panic!("one anonymous volume: {kept:?}");
    };
    assert!(name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(data.join(name).join("_data/plain").exists());
    assert!(
        volumes(&mut agent, false)
            .0
            .iter()
            .any(|v| v.name == *name && v.anonymous && v.used_by.is_empty()),
        "listed, anonymous, and nobody's after the release"
    );
    agent.call(Op::VolumeRemove { name: name.clone() }).unwrap();
    assert!(!data.join(name).exists());
    agent.shutdown();
}
