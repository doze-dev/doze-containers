//! A file tree read from tar archives: an image's layers stacked as overlayfs stacks them (whiteouts, opaque
//! directories, a file over a directory), or the build context. What the builder needs of an image without a
//! container: which directories exist, where symlinks lead, the users and groups, and the files `COPY --from`
//! takes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{self, Read};
use std::sync::{Arc, Mutex};

use doze_fs::fs::{Fs, FsFile};
use doze_oci::{Digest, EntryKind, LayerEntry, LayerKind, LayerLimits, read_layer};

use crate::engine::Engine;
use crate::state::ImageRecord;

/// What a path is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    Dir,
    File,
    Symlink(Vec<u8>),
    /// Another name of a file of the same layer (its path).
    Hardlink(Vec<u8>),
    Char(u32, u32),
    Block(u32, u32),
    Fifo,
}

/// One path of a tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Node {
    pub kind: Kind,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub mtime: i64,
    pub size: u64,
    /// The layer it comes from (an image's), counted from the lowest.
    pub layer: usize,
    /// Its contents, when they were kept.
    pub data: Option<Arc<Vec<u8>>>,
}

impl Node {
    pub(crate) fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }
}

/// Paths (no leading slash, `/` between parts; the root is the empty path) and what is at each.
#[derive(Debug, Clone, Default)]
pub(crate) struct Tree {
    pub nodes: BTreeMap<Vec<u8>, Node>,
}

/// `path` and a name under it.
pub(crate) fn join(path: &[u8], name: &[u8]) -> Vec<u8> {
    if path.is_empty() {
        return name.to_vec();
    }
    if name.is_empty() {
        return path.to_vec();
    }
    let mut out = path.to_vec();
    out.push(b'/');
    out.extend_from_slice(name);
    out
}

/// The directory a path is in, and its last part.
pub(crate) fn split_last(path: &[u8]) -> (&[u8], &[u8]) {
    match path.iter().rposition(|b| *b == b'/') {
        Some(i) => (path.get(..i).unwrap_or_default(), path.get(i + 1..).unwrap_or_default()),
        None => (&[], path),
    }
}

/// Whether `path` is `dir` or under it.
pub(crate) fn within(path: &[u8], dir: &[u8]) -> bool {
    dir.is_empty() || path == dir || (path.starts_with(dir) && path.get(dir.len()) == Some(&b'/'))
}

impl Tree {
    pub(crate) fn get(&self, path: &[u8]) -> Option<&Node> {
        self.nodes.get(path)
    }

    /// Whether a path is a directory: the root always is.
    pub(crate) fn is_dir(&self, path: &[u8]) -> bool {
        path.is_empty() || self.get(path).is_some_and(Node::is_dir)
    }

    /// Everything under `dir` (not `dir` itself), in path order.
    pub(crate) fn under<'a>(&'a self, dir: &'a [u8]) -> impl Iterator<Item = (&'a Vec<u8>, &'a Node)> + 'a {
        let mut from = dir.to_vec();
        if !dir.is_empty() {
            from.push(b'/');
        }
        self.nodes
            .range(from..)
            .take_while(move |(p, _)| within(p, dir))
            .filter(|(p, _)| !p.is_empty())
    }

    fn remove_under(&mut self, dir: &[u8], below: Option<usize>) {
        let gone: Vec<Vec<u8>> = self
            .under(dir)
            .filter(|(_, n)| below.is_none_or(|layer| n.layer < layer))
            .map(|(p, _)| p.clone())
            .collect();
        for path in gone {
            self.nodes.remove(&path);
        }
    }

    /// Puts one layer entry on the tree as overlayfs would show it.
    pub(crate) fn apply(&mut self, entry: &LayerEntry, data: Option<Vec<u8>>, layer: usize) {
        let path = entry.path.clone();
        let kind = match &entry.kind {
            EntryKind::Whiteout => {
                self.remove_under(&path, None);
                self.nodes.remove(&path);
                return;
            }
            EntryKind::Opaque => {
                self.remove_under(&path, Some(layer));
                return;
            }
            EntryKind::Dir => Kind::Dir,
            EntryKind::File { .. } => Kind::File,
            EntryKind::Symlink { target } => Kind::Symlink(target.clone()),
            EntryKind::Hardlink { target } => Kind::Hardlink(target.clone()),
            EntryKind::CharDevice { major, minor } => Kind::Char(*major, *minor),
            EntryKind::BlockDevice { major, minor } => Kind::Block(*major, *minor),
            EntryKind::Fifo => Kind::Fifo,
        };
        if kind != Kind::Dir {
            self.remove_under(&path, None);
        }
        let size = match &entry.kind {
            EntryKind::File { size } => *size,
            _ => 0,
        };
        let size = match &kind {
            Kind::Hardlink(target) => self.get(target).map_or(size, |n| n.size),
            _ => size,
        };
        self.nodes.insert(
            path,
            Node {
                kind,
                mode: entry.mode,
                uid: entry.uid,
                gid: entry.gid,
                mtime: entry.mtime,
                size,
                layer,
                data: data.map(Arc::new),
            },
        );
    }

    /// A path with its symlinks followed inside the tree (Moby's `FollowSymlinkInScope`): `..` never leaves the
    /// root, an absolute target starts again at the root. `follow_last` follows a symlink at the end too.
    pub(crate) fn resolve(&self, path: &[u8], follow_last: bool) -> Vec<u8> {
        let mut pending: Vec<Vec<u8>> = path
            .split(|b| *b == b'/')
            .filter(|p| !p.is_empty() && *p != b".")
            .map(<[u8]>::to_vec)
            .rev()
            .collect();
        let mut current: Vec<Vec<u8>> = Vec::new();
        let mut hops = 0;
        while let Some(part) = pending.pop() {
            if part == b".." {
                current.pop();
                continue;
            }
            current.push(part);
            let here = current.join(&b'/');
            let last = pending.is_empty();
            if let Some(Node {
                kind: Kind::Symlink(target),
                ..
            }) = self.get(&here)
                && (!last || follow_last)
                && hops < 255
            {
                hops += 1;
                current.pop();
                if target.starts_with(b"/") {
                    current.clear();
                }
                pending.extend(
                    target
                        .split(|b| *b == b'/')
                        .filter(|p| !p.is_empty() && *p != b".")
                        .map(<[u8]>::to_vec)
                        .rev(),
                );
            }
        }
        current.join(&b'/')
    }

    /// Reads a tar (plain, gzip or zstd) onto the tree as one layer; the contents of files `keep` names are kept.
    ///
    /// # Errors
    /// What the layer reader refuses.
    pub(crate) fn read(
        &mut self,
        source: impl Read,
        kind: LayerKind,
        layer: usize,
        keep: &dyn Fn(&[u8]) -> bool,
    ) -> Result<(), doze_oci::Error> {
        read_layer(source, kind, &LayerLimits::default(), |entry, body| {
            let data = if matches!(entry.kind, EntryKind::File { .. }) && keep(&entry.path) {
                let mut bytes = Vec::new();
                body.read_to_end(&mut bytes)?;
                Some(bytes)
            } else {
                None
            };
            self.apply(entry, data, layer);
            Ok(())
        })
        .map(|_| ())
    }
}

/// The kind of a tar by its first bytes.
pub(crate) fn kind_of(magic: &[u8]) -> LayerKind {
    match magic {
        [0x1f, 0x8b, ..] => LayerKind::TarGzip,
        [0x28, 0xb5, 0x2f, 0xfd, ..] => LayerKind::TarZstd,
        _ => LayerKind::Tar,
    }
}

/// A blob of the store read front to back.
struct Blob<T: FsFile> {
    file: T,
    at: u64,
}

impl<T: FsFile> Read for Blob<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read_at(buf, self.at)?;
        self.at += n as u64;
        Ok(n)
    }
}

/// A layer blob of the engine's store as a reader, with its kind.
fn open_layer<F: Fs>(engine: &Engine<F>, blob: &Digest) -> io::Result<(impl Read + use<F>, LayerKind)> {
    let file = engine.blobs().open_blob(blob).map_err(|e| io::Error::other(e.to_string()))?;
    let mut magic = [0u8; 4];
    let got = file.read_at(&mut magic, 0)?;
    let kind = kind_of(magic.get(..got).unwrap_or_default());
    Ok((io::BufReader::with_capacity(1 << 20, Blob { file, at: 0 }), kind))
}

/// Files whose contents an image's tree keeps: what `--chown` looks names up in.
fn kept(path: &[u8]) -> bool {
    path == b"etc/passwd" || path == b"etc/group"
}

/// Trees of images read before, by image config: the trees of the images a build makes are put here too.
static TREES: Mutex<Vec<(Digest, Arc<Tree>)>> = Mutex::new(Vec::new());
const KEEP_TREES: usize = 16;

/// Remembers the tree of an image.
pub(crate) fn remember(config: &Digest, tree: Arc<Tree>) {
    let mut trees = TREES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    trees.retain(|(d, _)| d != config);
    trees.push((config.clone(), tree));
    if trees.len() > KEEP_TREES {
        trees.remove(0);
    }
}

/// The tree of an image, if it was read or made before.
pub(crate) fn remembered(config: &Digest) -> Option<Arc<Tree>> {
    TREES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(d, _)| d == config)
        .map(|(_, t)| Arc::clone(t))
}

/// The tree of an image made of a known one (or of nothing, `scratch`) and one layer more, remembered. Nothing
/// is done when the parent's tree is not at hand: it is read from the layers when it is needed.
pub(crate) fn extend(parent: Option<&Tree>, scratch: bool, layer: &[u8], index: usize, config: &Digest) {
    let mut tree = match (parent, scratch) {
        (Some(tree), _) => tree.clone(),
        (None, true) => Tree::default(),
        (None, false) => return,
    };
    if tree.read(layer, kind_of(layer), index, &kept).is_ok() {
        remember(config, Arc::new(tree));
    }
}

/// The tree of an image, from its layers (once per image while the daemon lives).
///
/// # Errors
/// A layer that is not in the store or cannot be read.
pub(crate) fn of_image<F: Fs>(engine: &Engine<F>, image: &ImageRecord) -> Result<Arc<Tree>, String> {
    if let Some(tree) = remembered(&image.config) {
        return Ok(tree);
    }
    let mut tree = Tree::default();
    for (n, layer) in image.layers.iter().enumerate() {
        let (reader, kind) = open_layer(engine, &layer.blob)
            .map_err(|e| format!("layer {} of the image cannot be read: {e}", layer.blob))?;
        tree.read(reader, kind, n, &kept)
            .map_err(|e| format!("layer {} of the image cannot be read: {e}", layer.blob))?;
    }
    let tree = Arc::new(tree);
    remember(&image.config, Arc::clone(&tree));
    Ok(tree)
}

/// The contents of files of an image, each read from the layer its node says (a hard link from the file it
/// names, in the same layer).
///
/// # Errors
/// A layer that cannot be read.
pub(crate) fn contents<F: Fs>(
    engine: &Engine<F>,
    image: &ImageRecord,
    tree: &Tree,
    paths: &BTreeSet<Vec<u8>>,
) -> Result<HashMap<Vec<u8>, Arc<Vec<u8>>>, String> {
    let mut wanted: BTreeMap<usize, BTreeSet<Vec<u8>>> = BTreeMap::new();
    for path in paths {
        let Some(node) = tree.get(path) else {
            continue;
        };
        let source = match &node.kind {
            Kind::Hardlink(target) => target.clone(),
            Kind::File => path.clone(),
            _ => continue,
        };
        wanted.entry(node.layer).or_default().insert(source);
    }
    let mut out: HashMap<Vec<u8>, Arc<Vec<u8>>> = HashMap::new();
    for (layer, names) in &wanted {
        let Some(record) = image.layers.get(*layer) else {
            continue;
        };
        let (reader, kind) = open_layer(engine, &record.blob).map_err(|e| e.to_string())?;
        read_layer(reader, kind, &LayerLimits::default(), |entry, body| {
            if matches!(entry.kind, EntryKind::File { .. }) && names.contains(&entry.path) {
                let mut bytes = Vec::new();
                body.read_to_end(&mut bytes)?;
                out.insert(entry.path.clone(), Arc::new(bytes));
            }
            Ok(())
        })
        .map_err(|e| format!("layer {} cannot be read: {e}", record.blob))?;
    }
    let mut found = HashMap::new();
    for path in paths {
        let source = match tree.get(path).map(|n| &n.kind) {
            Some(Kind::Hardlink(target)) => target.clone(),
            _ => path.clone(),
        };
        if let Some(bytes) = out.get(&source) {
            found.insert(path.clone(), Arc::clone(bytes));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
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
        tree.apply(&entry("var/run", EntryKind::Symlink { target: b"../run".to_vec() }), None, 0);
        tree.apply(&entry("abs", EntryKind::Symlink { target: b"/var/run".to_vec() }), None, 0);
        tree.apply(&entry("up", EntryKind::Symlink { target: b"../../../etc".to_vec() }), None, 0);
        tree.apply(&entry("loop", EntryKind::Symlink { target: b"loop".to_vec() }), None, 0);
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
        let inside: Vec<_> = tree.under(b"a").map(|(p, _)| String::from_utf8(p.clone()).unwrap()).collect();
        assert_eq!(inside, vec!["a/b", "a/b/c"]);
        assert_eq!(tree.under(b"").count(), 5);
    }
}
