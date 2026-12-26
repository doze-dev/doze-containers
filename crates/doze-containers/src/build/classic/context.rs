//! The build context: the tar the client uploads, read into a tree with every file's contents, then the
//! Dockerfile taken from it and `.dockerignore` applied (the docker CLI and Compose apply it before they send; it
//! is applied again here for clients that do not).

use super::ignore::{Ignore, clean};
use super::tree::{Kind, Node, Tree, kind_of};

/// The most context the engine holds in memory.
pub(crate) const MAX_BYTES: u64 = 4 << 30;

/// Reads an uploaded context: a tar, plain, gzip or zstd. A body that is not a tar but text is taken as the
/// Dockerfile itself, with nothing else in the context.
///
/// # Errors
/// A damaged archive, in the words of Moby's.
pub(crate) fn read(body: &[u8]) -> Result<Tree, String> {
    let mut tree = Tree::default();
    if body.is_empty() {
        return Ok(tree);
    }
    match tree.read(body, kind_of(body), 0, &|_| true) {
        Ok(()) => Ok(tree),
        Err(e) => match std::str::from_utf8(body) {
            Ok(text) if !text.contains('\0') => {
                let mut tree = Tree::default();
                tree.nodes.insert(
                    b"Dockerfile".to_vec(),
                    Node {
                        kind: Kind::File,
                        mode: 0o644,
                        uid: 0,
                        gid: 0,
                        mtime: 0,
                        size: body.len() as u64,
                        layer: 0,
                        xattrs: Vec::new(),
                        data: Some(std::sync::Arc::new(body.to_vec())),
                    },
                );
                Ok(tree)
            }
            _ => Err(format!("Error processing tar file({e})")),
        },
    }
}

/// The Dockerfile's text, by the name the client gave (`Dockerfile`, then `dockerfile`, when it gave none).
///
/// # Errors
/// Moby's words when it is not there.
pub(crate) fn dockerfile(tree: &Tree, name: Option<&str>) -> Result<String, String> {
    let asked = name.filter(|n| !n.is_empty()).unwrap_or("Dockerfile");
    let mut candidates = vec![clean(asked).trim_start_matches('/').to_owned()];
    if name.is_none_or(str::is_empty) {
        candidates.push("dockerfile".to_owned());
    }
    for candidate in &candidates {
        let real = tree.resolve(candidate.as_bytes(), true);
        if let Some(Node {
            kind: Kind::File,
            data: Some(data),
            ..
        }) = tree.get(&real)
        {
            return String::from_utf8(data.to_vec())
                .map_err(|_| format!("the Dockerfile ({asked}) is not text"));
        }
    }
    Err(format!("Cannot locate specified Dockerfile: {asked}"))
}

/// Takes out of the context what its `.dockerignore` leaves out.
pub(crate) fn apply_ignore(tree: &mut Tree) {
    let text = tree
        .get(b".dockerignore")
        .and_then(|n| n.data.as_ref())
        .map(|d| String::from_utf8_lossy(d).into_owned());
    let Some(text) = text else {
        return;
    };
    let ignore = Ignore::parse(&text);
    if ignore.is_empty() {
        return;
    }
    tree.nodes
        .retain(|path, _| path.is_empty() || !ignore.excludes(&String::from_utf8_lossy(path)));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn tar(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = tar::Builder::new(Vec::new());
        for (name, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(tar::EntryType::Regular);
            out.append_data(&mut header, name, *data).unwrap();
        }
        out.into_inner().unwrap()
    }

    #[test]
    fn the_dockerfile_and_the_ignore_file() {
        let body = tar(&[
            ("Dockerfile", b"FROM a\n"),
            (".dockerignore", b"*.log\nsecret/\n"),
            ("x.log", b"1"),
            ("secret/key", b"2"),
            ("src/main.c", b"3"),
        ]);
        let mut tree = read(&body).unwrap();
        assert_eq!(dockerfile(&tree, None).unwrap(), "FROM a\n");
        assert!(
            dockerfile(&tree, Some("other"))
                .unwrap_err()
                .contains("Cannot locate")
        );
        apply_ignore(&mut tree);
        assert!(tree.get(b"x.log").is_none());
        assert!(tree.get(b"secret/key").is_none());
        assert!(tree.get(b"src/main.c").is_some());
    }

    #[test]
    fn a_lowercase_dockerfile_and_a_body_that_is_the_dockerfile() {
        let tree = read(&tar(&[("dockerfile", b"FROM b\n")])).unwrap();
        assert_eq!(dockerfile(&tree, None).unwrap(), "FROM b\n");
        let tree = read(b"FROM c\nRUN true\n").unwrap();
        assert_eq!(dockerfile(&tree, None).unwrap(), "FROM c\nRUN true\n");
        assert!(
            read(&[0u8, 1, 2, 3, 0, 9]).is_err()
                || read(&[0u8, 1, 2, 3, 0, 9]).unwrap().nodes.is_empty()
        );
    }
}
