//! COPY and ADD as steps: the sources found (the context, a stage, an image), `--chown` looked up in the image's
//! own `/etc/passwd` and `/etc/group`, a local tar ADD unpacks, the layer made by `copy` and committed.

use std::collections::BTreeSet;
use std::sync::Arc;

use doze_fs::fs::Fs;

use super::builder::{Builder, Failure, Stage, Step, fail};
use super::copy::{self, Identity, Placement, Source};
use super::dockerfile::CopySpec;
use super::tree::{Kind, Tree, kind_of};
use super::words::process_word;

fn failed(message: impl Into<String>) -> Failure {
    Failure {
        message: message.into(),
        code: None,
    }
}

/// A name or number of `/etc/passwd` (field 2 is the uid) or `/etc/group` (field 2 is the gid).
fn lookup_id(file: Option<&[u8]>, name: &str) -> Option<u32> {
    if let Ok(n) = name.parse::<u32>() {
        return Some(n);
    }
    let text = String::from_utf8_lossy(file?);
    text.lines().find_map(|line| {
        let mut fields = line.split(':');
        let entry = fields.next()?;
        (entry == name)
            .then(|| fields.nth(1)?.parse().ok())
            .flatten()
    })
}

/// `--chown`'s `user[:group]` as numbers; a user alone is its group too, as Moby has it.
///
/// # Errors
/// Moby's words for a name the image does not have.
pub(crate) fn identity(tree: &Tree, chown: &str) -> Result<Identity, String> {
    let parts: Vec<&str> = chown.split(':').collect();
    let (user, group) = match parts.as_slice() {
        [user] => (*user, *user),
        [user, group] => (*user, *group),
        _ => return Err(format!("invalid chown string format: {chown}")),
    };
    let file = |path: &[u8]| {
        let real = tree.resolve(path, true);
        tree.get(&real)
            .and_then(|n| n.data.as_ref())
            .map(|d| d.as_slice().to_vec())
    };
    let passwd = file(b"etc/passwd");
    let groups = file(b"etc/group");
    let uid = lookup_id(passwd.as_deref(), user)
        .ok_or_else(|| format!("unable to convert uid/gid chown string to host mapping: can't find uid for user {user}: no such user: {user}"))?;
    let gid = lookup_id(groups.as_deref(), group)
        .ok_or_else(|| format!("unable to convert uid/gid chown string to host mapping: can't find gid for group {group}: no such group: {group}"))?;
    Ok(Identity { uid, gid })
}

/// What is in a local file ADD would unpack: a tar, gzip or zstd (by its first bytes and a header that reads).
/// bzip2 and xz are named, so that the step can say it cannot unpack them.
enum Archive {
    No,
    Tar,
    Unsupported(&'static str),
}

fn archive_kind(data: &[u8]) -> Archive {
    match data {
        [0x42, 0x5a, 0x68, ..] => Archive::Unsupported("bzip2"),
        [0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00, ..] => Archive::Unsupported("xz"),
        [0x1f, 0x8b, ..] | [0x28, 0xb5, 0x2f, 0xfd, ..] => Archive::Tar,
        _ if data.get(257..262) == Some(b"ustar".as_slice()) => Archive::Tar,
        _ => Archive::No,
    }
}

/// ADD's local tars, unpacked: each becomes a directory source whose files keep their owners.
fn unpack(sources: Vec<Source>) -> Step<Vec<Source>> {
    let mut out = Vec::new();
    for source in sources {
        let data = match (source.dir, source.items.first()) {
            (false, Some((_, node))) if node.kind == Kind::File => node.data.clone(),
            _ => None,
        };
        let Some(data) = data else {
            out.push(source);
            continue;
        };
        match archive_kind(&data) {
            Archive::No => out.push(source),
            Archive::Unsupported(what) => {
                return fail(format!(
                    "ADD of a {what} archive is not unpacked by Doze Containers' legacy builder: use a tar, tar.gz or tar.zst, or build with buildx"
                ));
            }
            Archive::Tar => {
                let mut tree = Tree::default();
                if tree
                    .read(data.as_slice(), kind_of(&data), 0, &|_| true)
                    .is_err()
                {
                    out.push(source);
                    continue;
                }
                let mut items = vec![(
                    Vec::new(),
                    super::tree::Node {
                        kind: Kind::Dir,
                        mode: 0o755,
                        uid: 0,
                        gid: 0,
                        mtime: 0,
                        size: 0,
                        layer: 0,
                        xattrs: Vec::new(),
                        data: None,
                    },
                )];
                items.extend(
                    tree.nodes
                        .iter()
                        .filter(|(p, _)| !p.is_empty())
                        .map(|(p, n)| (p.clone(), n.clone())),
                );
                let mut unpacked = vec![Source {
                    name: source.name,
                    dir: true,
                    items,
                    archive: true,
                    owners: true,
                    origin: Vec::new(),
                }];
                copy::resolve_links(&mut unpacked, &tree);
                out.extend(unpacked);
            }
        }
    }
    Ok(out)
}

impl<F: Fs> Builder<'_, F> {
    /// The tree of the stage's image (empty for scratch).
    pub(crate) fn tree_of(&self, stage: &Stage) -> Step<Arc<Tree>> {
        match &stage.image {
            None => Ok(Arc::new(Tree::default())),
            Some(image) => super::tree::of_image(self.engine, image).map_err(failed),
        }
    }

    /// The sources of a `--from`: a stage by name or number, or an image.
    fn sources_from(
        &mut self,
        stage: &Stage,
        from: &str,
        patterns: &[String],
    ) -> Step<Vec<Source>> {
        let named = from.to_ascii_lowercase();
        let done = match named.parse::<usize>() {
            Ok(n) => self.done.get(n).cloned(),
            Err(_) => self
                .done
                .iter()
                .rev()
                .find(|d| d.name.as_deref() == Some(named.as_str()))
                .cloned(),
        };
        let image =
            match done {
                Some(done) => done.image,
                None => Some(self.base_image(from, &stage.platform).map_err(|f| {
                    failed(format!("invalid from flag value {from}: {}", f.message))
                })?),
            };
        let Some(image) = image else {
            return copy::collect(&Tree::default(), patterns, "file not found").map_err(failed);
        };
        let tree = super::tree::of_image(self.engine, &image).map_err(failed)?;
        let mut sources = copy::collect(&tree, patterns, "file not found").map_err(failed)?;
        for source in &mut sources {
            source.owners = true;
        }
        let paths: BTreeSet<Vec<u8>> = sources
            .iter()
            .flat_map(|s| {
                s.items
                    .iter()
                    .map(|(rel, _)| super::tree::join(&s.origin, rel))
            })
            .collect();
        let contents = super::tree::contents(self.engine, &image, &tree, &paths).map_err(failed)?;
        fill(&mut sources, &contents);
        Ok(sources)
    }

    /// The sources of a COPY or ADD: another stage's or image's, or the context's (a local tar ADD unpacks).
    fn gather(
        &mut self,
        stage: &Stage,
        patterns: &[String],
        from: Option<&str>,
        add: bool,
        keyword: &str,
    ) -> Step<Vec<Source>> {
        if let Some(from) = from {
            return self.sources_from(stage, from, patterns);
        }
        let mut sources = copy::collect(
            &self.context,
            patterns,
            "file not found in build context or excluded by .dockerignore",
        )
        .map_err(|m| failed(format!("{keyword} failed: {m}")))?;
        copy::resolve_links(&mut sources, &self.context);
        if add {
            sources = unpack(sources)?;
        }
        Ok(sources)
    }

    /// COPY or ADD.
    #[allow(clippy::too_many_lines)] // WHY: one step, read top to bottom; 70 lines before rustfmt laid it out
    pub(crate) fn copy(&mut self, stage: &mut Stage, spec: &CopySpec, add: bool) -> Step<()> {
        let keyword = if add { "ADD" } else { "COPY" };
        let lookup = stage.lookup();
        let word = |text: &str| process_word(text, &lookup, self.escape).map_err(failed);
        let mut patterns = Vec::new();
        for source in &spec.sources {
            let source = word(source)?;
            if add
                && (source.starts_with("http://")
                    || source.starts_with("https://")
                    || source.starts_with("git@"))
            {
                return fail(format!(
                    "ADD {source}: Doze Containers' legacy builder does not fetch URLs: use RUN with curl or wget, or build with buildx"
                ));
            }
            patterns.push(source);
        }
        let dest = word(&spec.dest)?;
        let chown = spec.chown.as_deref().map(word).transpose()?;
        let chmod = spec.chmod.as_deref().map(word).transpose()?;
        let from = spec.from.as_deref().map(word).transpose()?;
        let chmod_bits = chmod
            .as_deref()
            .map(copy::parse_chmod)
            .transpose()
            .map_err(failed)?;
        let sources = self.gather(stage, &patterns, from.as_deref(), add, keyword)?;
        let mut flags = String::new();
        if let Some(chown) = &chown {
            flags.push_str(&format!("--chown={chown} "));
        }
        if let Some(chmod) = &chmod {
            flags.push_str(&format!("--chmod={chmod} "));
        }
        let created_by = format!(
            "{} #(nop) {keyword} {flags}{} in {dest} ",
            stage.shell().join(" "),
            copy::checksum(&sources)
        );
        let key = super::cache::key(stage.id(), &created_by, "");
        if let Some((image, config)) = self.cached(&key) {
            self.use_cache(stage, image, config);
            return Ok(());
        }
        let tree = self.tree_of(stage)?;
        // Copied from the context: root's. From a stage or an image: the owners the files have, as Moby keeps them.
        let identity = match (&chown, &from) {
            (Some(chown), _) => Some(identity(&tree, chown).map_err(failed)?),
            (None, Some(_)) => None,
            (None, None) => Some(Identity::default()),
        };
        let absolute = if dest.starts_with('/') {
            dest.clone()
        } else {
            let joined = super::ignore::clean(&format!(
                "/{}/{dest}",
                stage.working_dir().trim_start_matches('/')
            ));
            if dest.ends_with('/') && joined != "/" {
                format!("{joined}/")
            } else {
                joined
            }
        };
        let placement = Placement {
            target: &tree,
            dest: &absolute,
            identity,
            chmod: chmod_bits,
            now: super::now_secs(),
        };
        let planned = copy::plan(&placement, &sources, keyword)
            .map_err(|m| failed(format!("{keyword} failed: {m}")))?;
        let layer = if planned.is_empty() {
            None
        } else {
            Some(copy::tar(&planned).map_err(failed)?)
        };
        let config = stage.config.clone();
        self.commit(stage, config, layer.as_deref(), &created_by, &key)
    }
}

/// Gives the files of sources read from an image their contents.
fn fill(sources: &mut [Source], contents: &std::collections::HashMap<Vec<u8>, Arc<Vec<u8>>>) {
    for source in sources {
        for (rel, node) in &mut source.items {
            if matches!(node.kind, Kind::File | Kind::Hardlink(_)) {
                node.data = contents
                    .get(&super::tree::join(&source.origin, rel))
                    .cloned();
                node.kind = Kind::File;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn chown_names_are_looked_up_in_the_image() {
        let mut tree = Tree::default();
        let file = |text: &str| super::super::tree::Node {
            kind: Kind::File,
            mode: 0o644,
            uid: 0,
            gid: 0,
            mtime: 0,
            size: text.len() as u64,
            layer: 0,
            xattrs: Vec::new(),
            data: Some(Arc::new(text.as_bytes().to_vec())),
        };
        tree.nodes.insert(
            b"etc/passwd".to_vec(),
            file("root:x:0:0:root:/root:/bin/sh\nnode:x:1000:1000::/home/node:/bin/sh\n"),
        );
        tree.nodes.insert(
            b"etc/group".to_vec(),
            file("root:x:0:\nnode:x:1000:\nstaff:x:50:\n"),
        );
        assert_eq!(
            identity(&tree, "node").unwrap(),
            Identity {
                uid: 1000,
                gid: 1000
            }
        );
        assert_eq!(
            identity(&tree, "node:staff").unwrap(),
            Identity { uid: 1000, gid: 50 }
        );
        assert_eq!(
            identity(&tree, "55").unwrap(),
            Identity { uid: 55, gid: 55 }
        );
        assert_eq!(
            identity(&tree, "55:66").unwrap(),
            Identity { uid: 55, gid: 66 }
        );
        assert!(
            identity(&tree, "nobody")
                .unwrap_err()
                .contains("can't find uid for user nobody")
        );
        assert!(
            identity(&Tree::default(), "1:2").is_ok(),
            "numbers need no passwd file"
        );
    }

    #[test]
    fn archives_by_their_first_bytes() {
        assert!(matches!(archive_kind(&[0x1f, 0x8b, 8]), Archive::Tar));
        assert!(matches!(
            archive_kind(b"BZh91AY"),
            Archive::Unsupported("bzip2")
        ));
        assert!(matches!(archive_kind(b"plain text"), Archive::No));
    }
}
