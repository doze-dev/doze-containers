#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

fn node(kind: Kind, mode: u32, data: Option<&[u8]>) -> Node {
    Node {
        kind,
        mode,
        uid: 501,
        gid: 20,
        mtime: 1_700_000_000,
        size: data.map_or(0, |d| d.len() as u64),
        layer: 0,
        xattrs: Vec::new(),
        data: data.map(|d| Arc::new(d.to_vec())),
    }
}

fn context() -> Tree {
    let mut tree = Tree::default();
    tree.nodes
        .insert(b"src".to_vec(), node(Kind::Dir, 0o755, None));
    tree.nodes
        .insert(b"src/a.txt".to_vec(), node(Kind::File, 0o644, Some(b"a\n")));
    tree.nodes
        .insert(b"src/b.md".to_vec(), node(Kind::File, 0o644, Some(b"b\n")));
    tree.nodes
        .insert(b"src/sub".to_vec(), node(Kind::Dir, 0o700, None));
    tree.nodes.insert(
        b"src/sub/c.txt".to_vec(),
        node(Kind::File, 0o644, Some(b"c\n")),
    );
    tree.nodes.insert(
        b"src/link".to_vec(),
        node(Kind::Symlink(b"a.txt".to_vec()), 0o777, None),
    );
    tree
}

fn image() -> Tree {
    let mut tree = Tree::default();
    for dir in ["usr", "usr/lib", "etc", "run", "var"] {
        tree.nodes
            .insert(dir.as_bytes().to_vec(), node(Kind::Dir, 0o755, None));
    }
    tree.nodes.insert(
        b"var/run".to_vec(),
        node(Kind::Symlink(b"../run".to_vec()), 0o777, None),
    );
    tree.nodes
        .insert(b"etc/hosts".to_vec(), node(Kind::File, 0o644, Some(b"x")));
    tree
}

fn placed(dest: &str, patterns: &[&str], identity: Identity) -> Result<Vec<String>, String> {
    let ctx = context();
    let image = image();
    let patterns: Vec<String> = patterns.iter().map(|p| (*p).to_owned()).collect();
    let sources = collect(
        &ctx,
        &patterns,
        "file not found in build context or excluded by .dockerignore",
    )?;
    let placement = Placement {
        target: &image,
        dest,
        identity: Some(identity),
        chmod: None,
        now: 1,
    };
    let planned = plan(&placement, &sources, "COPY")?;
    Ok(planned
        .iter()
        .map(|(p, n)| {
            let kind = match n.kind {
                Kind::Dir => "d",
                Kind::Symlink(_) => "l",
                _ => "f",
            };
            format!(
                "{} {kind} {:o} {}:{}",
                String::from_utf8_lossy(p),
                n.mode,
                n.uid,
                n.gid
            )
        })
        .collect())
}

#[test]
fn a_directory_gives_its_contents_owned_by_root() {
    // As Moby made `COPY --from=files /src /srcdir` and `COPY . /all/` (oracle 2, Colima's Moby 29.5.2).
    let got = placed("/srcdir", &["src"], Identity::default()).unwrap();
    assert_eq!(
        got,
        vec![
            "srcdir d 755 0:0",
            "srcdir/a.txt f 644 0:0",
            "srcdir/b.md f 644 0:0",
            "srcdir/link l 777 0:0",
            "srcdir/sub d 700 0:0",
            "srcdir/sub/c.txt f 644 0:0",
        ]
    );
}

#[test]
fn files_into_a_directory_and_onto_a_name() {
    assert_eq!(
        placed("/multi/", &["src/a.txt", "src/b.md"], Identity::default()).unwrap(),
        vec![
            "multi d 755 0:0",
            "multi/a.txt f 644 0:0",
            "multi/b.md f 644 0:0"
        ]
    );
    // An existing directory takes the file inside it even without a slash.
    assert_eq!(
        placed("/etc", &["src/a.txt"], Identity::default()).unwrap(),
        vec!["etc/a.txt f 644 0:0"]
    );
    // A name that is not there is the file's new name; a symlink as the source is followed.
    assert_eq!(
        placed("/linkcopy", &["src/link"], Identity::default()).unwrap(),
        vec!["linkcopy f 644 0:0"]
    );
    // Parents are made 0755, owned as --chown says.
    assert_eq!(
        placed(
            "/opt/app/a.txt",
            &["src/a.txt"],
            Identity {
                uid: 1000,
                gid: 1000
            }
        )
        .unwrap(),
        vec![
            "opt d 755 1000:1000",
            "opt/app d 755 1000:1000",
            "opt/app/a.txt f 644 1000:1000"
        ]
    );
}

/// `COPY --from` of a program with `setcap`'s attribute: read from the other image's layer, and written with it, as is
/// its other name in that layer.
#[test]
fn an_extended_attribute_is_copied_with_its_file() {
    let capability: &[u8] = &[1, 0, 0, 2, 10, 4, 0, 0];
    let mut layer = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_mode(0o755);
    header.set_size(3);
    layer
        .append_pax_extensions([("SCHILY.xattr.security.capability", capability)])
        .unwrap();
    layer
        .append_data(&mut header, "bin/ping", &b"elf"[..])
        .unwrap();
    let mut from = Tree::default();
    let keep = |_: &[u8]| true;
    from.read(
        &layer.into_inner().unwrap()[..],
        doze_oci::LayerKind::Tar,
        0,
        &keep,
    )
    .unwrap();
    let target = Tree::default();
    let placement = Placement {
        target: &target,
        dest: "/ping",
        identity: None,
        chmod: None,
        now: 0,
    };
    let sources = collect(&from, &["bin/ping".to_owned()], "missing").unwrap();
    let written = tar(&plan(&placement, &sources, "COPY").unwrap()).unwrap();
    let mut found = Vec::new();
    doze_oci::read_layer(
        &written[..],
        doze_oci::LayerKind::Tar,
        &doze_oci::LayerLimits::default(),
        |entry, _| {
            found.push((entry.path.clone(), entry.xattrs.clone()));
            Ok(())
        },
    )
    .unwrap();
    let xattrs = vec![(b"security.capability".to_vec(), capability.to_vec())];
    assert_eq!(found, [(b"ping".to_vec(), xattrs)]);
}

#[test]
fn a_destination_through_a_symlink_lands_where_it_points() {
    assert_eq!(
        placed("/var/run/", &["src/a.txt"], Identity::default()).unwrap(),
        vec!["run/a.txt f 644 0:0"]
    );
}

#[test]
fn wildcards_and_moby_errors() {
    assert_eq!(
        placed("/w/", &["src/*.txt"], Identity::default()).unwrap(),
        vec!["w d 755 0:0", "w/a.txt f 644 0:0"]
    );
    assert!(
        placed("/one", &["src/a.txt", "src/b.md"], Identity::default())
            .unwrap_err()
            .contains("must be a directory and end with a /")
    );
    assert_eq!(
        placed("/x", &["nothere"], Identity::default()).unwrap_err(),
        "file not found in build context or excluded by .dockerignore: stat nothere: file does not exist"
    );
    assert_eq!(
        placed("/x/", &["*.none"], Identity::default()).unwrap_err(),
        "no source files were specified"
    );
    assert!(
        placed("/etc/hosts/x", &["src/a.txt"], Identity::default())
            .unwrap_err()
            .contains("not a directory")
    );
}

#[test]
fn the_checksum_follows_contents_not_times_or_owners() {
    let ctx = context();
    let first = checksum(&collect(&ctx, &["src".to_owned()], "x").unwrap());
    assert!(first.starts_with("dir:"));
    let mut touched = ctx.clone();
    for node in touched.nodes.values_mut() {
        node.mtime += 100;
        node.uid = 7;
    }
    assert_eq!(
        first,
        checksum(&collect(&touched, &["src".to_owned()], "x").unwrap())
    );
    let mut changed = ctx.clone();
    changed.nodes.get_mut(b"src/a.txt".as_slice()).unwrap().data = Some(Arc::new(b"A\n".to_vec()));
    assert_ne!(
        first,
        checksum(&collect(&changed, &["src".to_owned()], "x").unwrap())
    );
    assert!(checksum(&collect(&ctx, &["src/a.txt".to_owned()], "x").unwrap()).starts_with("file:"));
    assert!(
        checksum(&collect(&ctx, &["src/a.txt".to_owned(), "src/b.md".to_owned()], "x").unwrap())
            .starts_with("multi:")
    );
}

#[test]
fn the_tar_reads_back_as_the_plan() {
    let ctx = context();
    let image = image();
    let sources = collect(&ctx, &["src".to_owned()], "x").unwrap();
    let placement = Placement {
        target: &image,
        dest: "/app/",
        identity: Some(Identity::default()),
        chmod: Some(0o640),
        now: 5,
    };
    let planned = plan(&placement, &sources, "COPY").unwrap();
    let bytes = tar(&planned).unwrap();
    let mut back = Tree::default();
    back.read(bytes.as_slice(), doze_oci::LayerKind::Tar, 0, &|_| true)
        .unwrap();
    assert_eq!(back.get(b"app/a.txt").unwrap().mode, 0o640);
    assert_eq!(
        back.get(b"app/a.txt")
            .unwrap()
            .data
            .as_deref()
            .map(Vec::as_slice),
        Some(b"a\n".as_slice())
    );
    assert_eq!(
        back.get(b"app/link").unwrap().kind,
        Kind::Symlink(b"a.txt".to_vec())
    );
    assert_eq!(
        back.get(b"app").unwrap().mode,
        0o640,
        "--chmod applies to the directories copied too"
    );
    assert_eq!(parse_chmod("755"), Ok(0o755));
    assert!(parse_chmod("u+x").is_err());
}

#[test]
fn copy_from_an_image_keeps_the_owners_unless_chown_says() {
    // As Moby kept 1000:1000 for `COPY --from=base /opt/a.txt /b.txt` (oracle 1).
    let ctx = context();
    let image = image();
    let sources = collect(&ctx, &["src/a.txt".to_owned()], "x").unwrap();
    let placement = Placement {
        target: &image,
        dest: "/opt/b.txt",
        identity: None,
        chmod: None,
        now: 1,
    };
    let planned = plan(&placement, &sources, "COPY").unwrap();
    let file = &planned[b"opt/b.txt".as_slice()];
    assert_eq!((file.uid, file.gid), (501, 20));
    let made = &planned[b"opt".as_slice()];
    assert_eq!(
        (made.uid, made.gid),
        (0, 0),
        "what is made on the way is root's"
    );
}
