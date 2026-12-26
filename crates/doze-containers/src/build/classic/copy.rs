//! COPY and ADD as a layer made on the Mac: the sources (from the context, another stage, an image, or a tar ADD
//! unpacks) are placed by Moby's rules on the image's own tree, and written as the layer's tar. No container is
//! needed, so `FROM scratch` stages copy as any other.
//!
//! Moby's rules: a destination that ends in `/` or is a directory already takes the sources inside it; a source
//! directory gives its contents, not itself; more than one source needs a destination ending in `/`; whatever is
//! copied is owned by root (or `--chown`), keeps its mode (or takes `--chmod`) and its modification time; the
//! directories made on the way are 0755 and owned like the files; what a tar ADD unpacks keeps its owners.

use std::collections::BTreeMap;
use std::sync::Arc;

use doze_oci::Digest;

use super::ignore::{has_wildcard, path_match};
use super::tree::{Kind, Node, Tree, join, split_last};

/// Who owns what a COPY makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Identity {
    pub uid: u32,
    pub gid: u32,
}

/// One source: the name it is copied under, whether it is a directory, and its files (the source itself as the
/// empty path, then what is under it).
#[derive(Debug, Clone)]
pub(crate) struct Source {
    pub name: Vec<u8>,
    pub dir: bool,
    pub items: Vec<(Vec<u8>, Node)>,
    /// What a tar ADD unpacks: its owners and modes are kept, and the directory it goes in is made afresh.
    pub archive: bool,
    /// Its owners are part of what is copied (an archive's, or an image's files: `COPY --from` keeps them).
    pub owners: bool,
    /// Where the source is in the tree it was found in.
    pub origin: Vec<u8>,
}

fn not_found(what: &str, path: &str) -> String {
    format!("{what}: stat {path}: file does not exist")
}

/// The source at `real` (a path of `tree` with its symlinks followed), copied under `name`.
fn source_at(tree: &Tree, real: &[u8], name: &[u8]) -> Option<Source> {
    // A directory a tar never names but has files in is a directory all the same.
    let implied = || tree.get(real).is_none() && tree.under(real).next().is_some();
    let root = if real.is_empty() || implied() {
        Node {
            kind: Kind::Dir,
            mode: 0o755,
            uid: 0,
            gid: 0,
            mtime: 0,
            size: 0,
            layer: 0,
            xattrs: Vec::new(),
            data: None,
        }
    } else {
        tree.get(real)?.clone()
    };
    let mut items = vec![(Vec::new(), root.clone())];
    if root.is_dir() {
        let skip = if real.is_empty() { 0 } else { real.len() + 1 };
        for (path, node) in tree.under(real) {
            items.push((path.get(skip..).unwrap_or_default().to_vec(), node.clone()));
        }
    }
    Some(Source {
        name: name.to_vec(),
        dir: root.is_dir(),
        items,
        archive: false,
        owners: false,
        origin: real.to_vec(),
    })
}

/// The sources the patterns name, in a tree (the context, or an image's).
///
/// # Errors
/// Moby's words for a source that is not there or a wildcard that matches nothing. `what` begins them
/// (`file not found in build context or excluded by .dockerignore`).
pub(crate) fn collect(tree: &Tree, patterns: &[String], what: &str) -> Result<Vec<Source>, String> {
    let mut out = Vec::new();
    for pattern in patterns {
        let clean = super::ignore::clean(pattern.trim_start_matches('/'));
        let clean = if clean == "." { String::new() } else { clean };
        if has_wildcard(&clean) {
            let mut skip: Option<Vec<u8>> = None;
            for path in tree.nodes.keys() {
                if path.is_empty() || skip.as_ref().is_some_and(|s| super::tree::within(path, s)) {
                    continue;
                }
                if path_match(&clean, &String::from_utf8_lossy(path)) {
                    let (_, name) = split_last(path);
                    if let Some(source) = source_at(tree, path, name) {
                        if source.dir {
                            skip = Some(path.clone());
                        }
                        out.push(source);
                    }
                }
            }
            continue;
        }
        let real = tree.resolve(clean.as_bytes(), true);
        let (_, name) = split_last(clean.as_bytes());
        match source_at(tree, &real, name) {
            Some(source) => out.push(source),
            None => return Err(not_found(what, pattern)),
        }
    }
    let any = out.iter().any(|_| true);
    if !any && patterns.iter().any(|p| has_wildcard(p)) {
        return Err("no source files were specified".to_owned());
    }
    Ok(out)
}

/// Gives each hard link the contents of the file it names (the context keeps both in one tree).
pub(crate) fn resolve_links(sources: &mut [Source], tree: &Tree) {
    for source in sources {
        for (_, node) in &mut source.items {
            if let Kind::Hardlink(target) = &node.kind {
                let data = tree.get(target).and_then(|t| t.data.clone());
                node.kind = Kind::File;
                node.data = data;
            }
        }
    }
}

/// `--chmod`'s octal mode.
///
/// # Errors
/// BuildKit's words for anything else.
pub(crate) fn parse_chmod(text: &str) -> Result<u32, String> {
    u32::from_str_radix(text, 8)
        .ok()
        .filter(|m| *m <= 0o7777)
        .ok_or_else(|| {
            format!("invalid chmod parameter: '{text}'. it should be octal string and between 0 and 07777")
        })
}

/// The `file:`, `dir:` or `multi:` checksum that names the sources in the history, and keys the cache. Owners and
/// times are not in it, as they are not in Moby's (tarsum's) either.
pub(crate) fn checksum(sources: &[Source]) -> String {
    let one = |source: &Source| {
        let mut text = Vec::new();
        for (path, node) in &source.items {
            text.extend_from_slice(path);
            let kind = match &node.kind {
                Kind::Dir => "d".to_owned(),
                Kind::File => format!(
                    "f{}",
                    node.data
                        .as_ref()
                        .map(|d| Digest::of(d).to_string())
                        .unwrap_or_default()
                ),
                Kind::Symlink(t) | Kind::Hardlink(t) => format!("l{}", String::from_utf8_lossy(t)),
                Kind::Char(a, b) | Kind::Block(a, b) => format!("c{a}.{b}"),
                Kind::Fifo => "p".to_owned(),
            };
            text.extend_from_slice(
                format!("\0{kind}\0{:o}\0{}\n", node.mode, node.size).as_bytes(),
            );
            if source.owners {
                text.extend_from_slice(format!("{}:{}\n", node.uid, node.gid).as_bytes());
            }
        }
        Digest::of(&text).hex().to_owned()
    };
    match sources {
        [source] if source.dir && !source.archive => format!("dir:{}", one(source)),
        [source] => format!("file:{}", one(source)),
        all => {
            let joined: Vec<String> = all.iter().map(one).collect();
            format!("multi:{}", Digest::of(joined.join(",").as_bytes()).hex())
        }
    }
}

/// Where the sources go and how.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Placement<'a> {
    /// The image's tree.
    pub target: &'a Tree,
    /// The destination, absolute (the working directory joined), as Moby made it: a trailing `/` kept.
    pub dest: &'a str,
    /// Who owns what is copied; `None` keeps the owners the files have (`COPY --from` without `--chown`).
    pub identity: Option<Identity>,
    pub chmod: Option<u32>,
    /// Seconds since the epoch, for the directories made on the way.
    pub now: i64,
}

pub(crate) type Planned = BTreeMap<Vec<u8>, Node>;

fn place(
    placement: &Placement<'_>,
    source: &Source,
    base: &[u8],
    into_dir: bool,
    out: &mut Planned,
) {
    let owned = |node: &Node| {
        let mut node = node.clone();
        if !source.archive {
            if let Some(identity) = placement.identity {
                node.uid = identity.uid;
                node.gid = identity.gid;
            }
            if let Some(mode) = placement.chmod {
                node.mode = mode;
            }
        }
        node
    };
    if source.dir {
        for (rel, node) in &source.items {
            if rel.is_empty() {
                if !placement.target.is_dir(base) && !base.is_empty() {
                    let node = if source.archive {
                        made_dir(placement)
                    } else {
                        owned(node)
                    };
                    out.insert(base.to_vec(), node);
                }
                continue;
            }
            out.insert(join(base, rel), owned(node));
        }
        return;
    }
    let path = if into_dir {
        join(base, &source.name)
    } else {
        base.to_vec()
    };
    if let Some((_, node)) = source.items.first() {
        out.insert(path, owned(node));
    }
}

fn made_dir(placement: &Placement<'_>) -> Node {
    let identity = placement.identity.unwrap_or_default();
    Node {
        kind: Kind::Dir,
        mode: 0o755,
        uid: identity.uid,
        gid: identity.gid,
        mtime: placement.now,
        size: 0,
        layer: 0,
        xattrs: Vec::new(),
        data: None,
    }
}

/// The directories missing on the way to what is placed.
pub(crate) fn fill_parents(placement: &Placement<'_>, planned: &mut Planned) -> Result<(), String> {
    let mut missing = Vec::new();
    for path in planned.keys() {
        let mut at = path.as_slice();
        loop {
            let (parent, _) = split_last(at);
            if parent.is_empty() || planned.contains_key(parent) || placement.target.is_dir(parent)
            {
                break;
            }
            if placement.target.get(parent).is_some() {
                return Err(format!(
                    "mkdir /{}: not a directory",
                    String::from_utf8_lossy(parent)
                ));
            }
            missing.push(parent.to_vec());
            at = parent;
        }
    }
    for dir in missing {
        planned.entry(dir).or_insert_with(|| made_dir(placement));
    }
    Ok(())
}

/// The paths the sources take on the image (no leading slash), each with what it gets.
///
/// # Errors
/// Moby's words for more than one source and a destination that is not a directory, and for a path in the way.
pub(crate) fn plan(
    placement: &Placement<'_>,
    sources: &[Source],
    keyword: &str,
) -> Result<Planned, String> {
    let slash =
        placement.dest.ends_with('/') || placement.dest.ends_with("/.") || placement.dest == ".";
    if sources.len() > 1 && !slash {
        return Err(format!(
            "When using {keyword} with more than one source file, the destination must be a directory and end with a /"
        ));
    }
    let rel = super::ignore::clean(placement.dest);
    let rel = rel.trim_start_matches('/');
    let base = placement.target.resolve(rel.as_bytes(), true);
    let into_dir = slash || placement.target.is_dir(&base);
    let mut planned = Planned::new();
    for source in sources {
        place(placement, source, &base, into_dir, &mut planned);
    }
    fill_parents(placement, &mut planned)?;
    Ok(planned)
}

fn io(e: std::io::Error) -> String {
    format!("the layer could not be written: {e}")
}

/// The planned paths as a layer tar.
///
/// # Errors
/// Writing to memory does not fail; a path the tar format cannot hold does.
pub(crate) fn tar(planned: &Planned) -> Result<Vec<u8>, String> {
    let mut out = tar::Builder::new(Vec::new());
    out.mode(tar::HeaderMode::Complete);
    for (path, node) in planned {
        let name = String::from_utf8_lossy(path).into_owned();
        let mut header = tar::Header::new_gnu();
        header.set_mode(node.mode);
        header.set_uid(u64::from(node.uid));
        header.set_gid(u64::from(node.gid));
        header.set_mtime(u64::try_from(node.mtime).unwrap_or(0));
        header.set_size(0);
        crate::paxrecords::append_xattrs(&mut out, &node.xattrs).map_err(io)?;
        match &node.kind {
            Kind::Dir => {
                header.set_entry_type(tar::EntryType::Directory);
                out.append_data(&mut header, format!("{name}/"), std::io::empty())
                    .map_err(io)?;
            }
            Kind::Symlink(target) => {
                header.set_entry_type(tar::EntryType::Symlink);
                let target = String::from_utf8_lossy(target).into_owned();
                out.append_link(&mut header, &name, &target).map_err(io)?;
            }
            Kind::File | Kind::Hardlink(_) => {
                let empty = Arc::new(Vec::new());
                let data = node.data.as_ref().unwrap_or(&empty);
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(data.len() as u64);
                out.append_data(&mut header, &name, data.as_slice())
                    .map_err(io)?;
            }
            Kind::Char(major, minor) | Kind::Block(major, minor) => {
                header.set_entry_type(if matches!(node.kind, Kind::Char(..)) {
                    tar::EntryType::Char
                } else {
                    tar::EntryType::Block
                });
                header.set_device_major(*major).map_err(io)?;
                header.set_device_minor(*minor).map_err(io)?;
                out.append_data(&mut header, &name, std::io::empty())
                    .map_err(io)?;
            }
            Kind::Fifo => {
                header.set_entry_type(tar::EntryType::Fifo);
                out.append_data(&mut header, &name, std::io::empty())
                    .map_err(io)?;
            }
        }
    }
    out.into_inner().map_err(io)
}

#[cfg(test)]
mod tests;
