#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;

fn entry(path: &str, kind: EntryKind) -> LayerEntry {
    LayerEntry {
        path: path.as_bytes().to_vec(),
        kind,
        mode: 0o755,
        uid: 0,
        gid: 0,
        mtime: 0,
        xattrs: Vec::new(),
    }
}

fn file(path: &str) -> LayerEntry {
    entry(path, EntryKind::File { size: 1 })
}

#[test]
fn layers_stack_as_overlayfs_stacks_them() {
    let mut tree = Tree::default();
    tree.apply(&entry("a", EntryKind::Dir), None, 0);
    tree.apply(&file("a/x"), None, 0);
    tree.apply(&file("a/y"), None, 0);
    tree.apply(&entry("b", EntryKind::Dir), None, 0);
    tree.apply(&file("b/z"), None, 0);
    tree.apply(&entry("a/x", EntryKind::Whiteout), None, 1);
    tree.apply(&entry("b", EntryKind::Opaque), None, 1);
    tree.apply(&file("b/new"), None, 1);
    assert!(tree.get(b"a/x").is_none());
    assert!(tree.get(b"a/y").is_some());
    assert!(tree.get(b"b/z").is_none());
    assert!(tree.get(b"b/new").is_some());
    // A file over a directory hides what was under it.
    tree.apply(&file("a"), None, 2);
    assert!(tree.get(b"a/y").is_none());
    assert!(!tree.is_dir(b"a"));
}

#[test]
fn symlinks_resolve_inside_the_root() {
    let mut tree = Tree::default();
    tree.apply(&entry("run", EntryKind::Dir), None, 0);
    tree.apply(&entry("var", EntryKind::Dir), None, 0);
    tree.apply(
        &entry(
            "var/run",
            EntryKind::Symlink {
                target: b"../run".to_vec(),
            },
        ),
        None,
        0,
    );
    tree.apply(
        &entry(
            "abs",
            EntryKind::Symlink {
                target: b"/var/run".to_vec(),
            },
        ),
        None,
        0,
    );
    tree.apply(
        &entry(
            "up",
            EntryKind::Symlink {
                target: b"../../../etc".to_vec(),
            },
        ),
        None,
        0,
    );
    tree.apply(
        &entry(
            "loop",
            EntryKind::Symlink {
                target: b"loop".to_vec(),
            },
        ),
        None,
        0,
    );
    assert_eq!(tree.resolve(b"var/run/x", false), b"run/x");
    assert_eq!(tree.resolve(b"var/run", false), b"var/run");
    assert_eq!(tree.resolve(b"var/run", true), b"run");
    assert_eq!(tree.resolve(b"abs/y", false), b"run/y");
    assert_eq!(tree.resolve(b"up/passwd", false), b"etc/passwd");
    assert_eq!(tree.resolve(b"a/../b/./c", false), b"b/c");
    let _ = tree.resolve(b"loop/x", true);
    assert!(tree.is_dir(b""));
}

#[test]
fn under_lists_only_what_is_inside() {
    let mut tree = Tree::default();
    for p in ["a", "a/b", "a-c", "ab", "a/b/c"] {
        tree.apply(&entry(p, EntryKind::Dir), None, 0);
    }
    let inside: Vec<_> = tree
        .under(b"a")
        .map(|(p, _)| String::from_utf8(p.clone()).unwrap())
        .collect();
    assert_eq!(inside, vec!["a/b", "a/b/c"]);
    assert_eq!(tree.under(b"").count(), 5);
}
