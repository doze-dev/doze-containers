//! Images, their layers' converted forms, and what may be thrown away.

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use doze_fs::fs::{Fs, read_file, write_durably};
use doze_oci::{BlobStore, Digest, DirIndex, Meta};

use super::{ImageRecord, Store};

/// The chain id of each layer: the first is its diff id; each next is the digest of the one below, a space, and
/// its own diff id (as Docker's `ChainID`). Two images share a converted layer exactly when they share the layer
/// and everything under it.
#[must_use]
pub fn chain_ids(diff_ids: &[Digest]) -> Vec<String> {
    let mut chains: Vec<String> = Vec::with_capacity(diff_ids.len());
    for diff_id in diff_ids {
        let chain = match chains.last() {
            None => diff_id.hex().to_owned(),
            Some(below) => Digest::of(format!("sha256:{below} {diff_id}").as_bytes())
                .hex()
                .to_owned(),
        };
        chains.push(chain);
    }
    chains
}

/// The name of a chain's converted image in the layers directory.
#[must_use]
pub fn layer_file(chain: &str) -> String {
    format!("{chain}.erofs")
}

/// The name of the directory index as it is after a chain's layer: what the layer above is converted with.
#[must_use]
pub fn dirs_file(chain: &str) -> String {
    format!("{chain}.dirs")
}

/// Writes a directory index beside its layer: one line per directory, `mode uid gid mtime hex-path`.
///
/// # Errors
/// The disk refuses.
pub fn write_dirs<F: Fs>(fs: &F, path: &Path, dirs: &DirIndex) -> io::Result<()> {
    let mut text = String::new();
    for (name, meta) in dirs {
        text.push_str(&format!(
            "{:o} {} {} {} {}\n",
            meta.mode,
            meta.uid,
            meta.gid,
            meta.mtime,
            crate::util::hex(name)
        ));
    }
    write_durably(fs, path, text.as_bytes())
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    (0..text.len())
        .step_by(2)
        .map(|i| {
            text.get(i..i + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
        })
        .collect()
}

/// Reads a directory index; `None` if it is not there or is not whole.
///
/// # Errors
/// The disk refuses.
pub fn read_dirs<F: Fs>(fs: &F, path: &Path) -> io::Result<Option<DirIndex>> {
    let Some(bytes) = read_file(fs, path)? else {
        return Ok(None);
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    let mut dirs = DirIndex::new();
    for line in text.lines() {
        let mut fields = line.split(' ');
        let parsed = (|| {
            let mode = u32::from_str_radix(fields.next()?, 8).ok()?;
            let uid = fields.next()?.parse().ok()?;
            let gid = fields.next()?.parse().ok()?;
            let mtime = fields.next()?.parse().ok()?;
            Some((
                unhex(fields.next().unwrap_or(""))?,
                Meta {
                    mode,
                    uid,
                    gid,
                    mtime,
                },
            ))
        })();
        let Some((name, meta)) = parsed else {
            return Ok(None);
        };
        dirs.insert(name, meta);
    }
    Ok(Some(dirs))
}

/// What a conversion in progress is called in the layers directory.
pub const STAGING: &str = ".convert-";

/// Removes conversions a crash left half-written.
///
/// # Errors
/// The disk refuses.
pub fn clear_staging<F: Fs>(fs: &F, layers: &Path) -> io::Result<()> {
    for entry in fs.list_dir(layers)? {
        if entry.name.starts_with(STAGING) || entry.name.ends_with(".tmp") {
            fs.remove_file(&layers.join(&entry.name))?;
        }
    }
    Ok(())
}

/// Every blob an image needs.
fn blobs_of(image: &ImageRecord) -> impl Iterator<Item = &Digest> {
    [&image.digest, &image.top, &image.config]
        .into_iter()
        .chain(image.layers.iter().map(|l| &l.blob))
}

/// What a clean-up found and did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Settled {
    /// Images forgotten because a blob or a converted layer of theirs is missing.
    pub dropped: Vec<Digest>,
    /// Converted layers and directory indexes removed because no image uses them.
    pub layers_removed: Vec<String>,
    /// Blobs removed because no image uses them.
    pub blobs_removed: Vec<Digest>,
    /// Bytes given back.
    pub bytes: u64,
}

/// What [`settle`] throws away of what no image uses.
#[derive(Clone, Copy, Debug)]
pub enum Collect<'a> {
    /// Nothing: the open of the store.
    Nothing,
    /// Converted layers and directory indexes, and no blob: somebody is writing blobs that no image names yet.
    Layers,
    /// Those, and every blob that neither an image nor one of these links of the registry names.
    All(&'a BTreeSet<String>),
}

/// Makes the images, the blob store and the layers directory agree, and throws away what nothing uses.
///
/// An image is kept only if every blob and every converted layer of it is there (a power cut cannot leave one
/// that is not, given the order of writes; a person with `rm` can). One the disk refuses a look at is not missing. A converted layer, a directory index or a
/// blob that no kept image names is removed, as far as `collect` says: an interrupted pull's blobs are what the
/// next pull resumes from, so the open of the store keeps them and `image.remove` does not.
///
/// # Errors
/// The disk refuses.
pub fn settle<F: Fs>(
    state: &mut Store<F>,
    blobs: &BlobStore<F>,
    layers: &Path,
    collect: Collect<'_>,
) -> io::Result<Settled> {
    let fs = state.fs().clone();
    let mut done = Settled::default();
    let on_disk: BTreeSet<String> = fs.list_dir(layers)?.into_iter().map(|e| e.name).collect();
    let before = state.images.len();
    let mut kept = Vec::new();
    for image in std::mem::take(&mut state.images) {
        let whole = image
            .layers
            .iter()
            .all(|l| on_disk.contains(&l.file_name()))
            && !blobs_of(&image).any(|d| matches!(blobs.size(d), Ok(None)));
        if whole {
            kept.push(image);
        } else {
            done.dropped.push(image.digest);
        }
    }
    state.images = kept;
    if state.images.len() != before {
        state.save_images()?;
    }
    if matches!(collect, Collect::Nothing) {
        return Ok(done);
    }
    // Not while a container's record is set aside: which layers it is made of is not known.
    let known = state.look_aside()?.is_empty();
    // A layer file stays while an image names it, or a container record does (the guest may have it mounted).
    let used: BTreeSet<String> = state
        .images
        .iter()
        .flat_map(|i| i.layers.iter())
        .flat_map(|l| [l.file_name(), dirs_file(&l.chain)])
        .chain(
            state
                .containers
                .values()
                .flat_map(|c| c.layer_files.iter().cloned()),
        )
        .collect();
    for name in on_disk.difference(&used).filter(|_| known) {
        let path = layers.join(name);
        done.bytes += fs.stat(&path).map_or(0, |s| s.bytes);
        fs.remove_file(&path)?;
        done.layers_removed.push(name.clone());
    }
    if !done.layers_removed.is_empty() {
        fs.sync_dir(layers)?;
    }
    let Collect::All(linked) = collect else {
        return Ok(done);
    };
    let used: BTreeSet<&Digest> = state.images.iter().flat_map(blobs_of).collect();
    for (digest, bytes) in blobs.list().map_err(io::Error::other)? {
        if !used.contains(&digest) && !linked.contains(&digest.to_string()) {
            blobs.remove(&digest).map_err(io::Error::other)?;
            done.bytes += bytes;
            done.blobs_removed.push(digest);
        }
    }
    Ok(done)
}

/// The image a name means: a full reference, a familiar one (`alpine`, `alpine:3.20`), a manifest digest, or a
/// unique prefix of one (with or without `sha256:`), as Docker resolves them.
#[must_use]
pub fn find<'a>(images: &'a [ImageRecord], name: &str) -> Option<&'a ImageRecord> {
    let full = name
        .parse::<doze_oci::Reference>()
        .map(|r| r.to_string())
        .unwrap_or_default();
    if let Some(image) = images
        .iter()
        .find(|i| i.references.iter().any(|r| *r == full || r == name))
    {
        return Some(image);
    }
    if let Some(image) = images
        .iter()
        .find(|i| i.digest.to_string() == name || i.config.to_string() == name)
    {
        return Some(image);
    }
    let hex = name.strip_prefix("sha256:").unwrap_or(name);
    if hex.len() < 4 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut matches = images
        .iter()
        .filter(|i| i.config.hex().starts_with(hex) || i.digest.hex().starts_with(hex));
    let first = matches.next()?;
    // Records of one image id (the same config pulled from two repositories, each with its own manifest) are one
    // image to Docker: its id resolves to it.
    matches.all(|i| i.config == first.config).then_some(first)
}

/// The other records an id-prefix `name` also means: those sharing `image`'s config (one image id), not `image`.
#[must_use]
pub fn same_id<'a>(images: &'a [ImageRecord], image: &ImageRecord) -> Vec<&'a ImageRecord> {
    images
        .iter()
        .filter(|i| i.config == image.config && i.digest != image.digest)
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use doze_oci::{Digest, Platform};

    use super::{ImageRecord, find, same_id};

    fn record(manifest: &[u8], config: &[u8], reference: &str) -> ImageRecord {
        ImageRecord {
            digest: Digest::of(manifest),
            top: Digest::of(manifest),
            config: Digest::of(config),
            platform: Platform::new("linux", "arm64", ""),
            references: vec![reference.to_owned()],
            layers: Vec::new(),
            pulled_ms: 0,
            parent: None,
            origin: None,
        }
    }

    /// A disk that refuses a look at a blob is not a blob that is gone: the image's record was forgotten, for good, for
    /// one error at one start. One whose blob is gone still goes.
    #[cfg(unix)]
    #[test]
    fn an_image_whose_blobs_cannot_be_looked_at_is_kept() {
        use std::os::unix::fs::PermissionsExt;

        use doze_fs::fs::RealFs;
        use doze_oci::BlobStore;

        use super::{Collect, Store, settle};
        let top = std::env::temp_dir().join(format!("doze-settle-{}", std::process::id()));
        let (blobs_at, layers) = (top.join("store"), top.join("layers"));
        std::fs::create_dir_all(&layers).unwrap();
        let blobs = BlobStore::open(RealFs, &blobs_at).unwrap();
        blobs.put(b"m1").unwrap();
        blobs.put(b"config").unwrap();
        let mut store = Store::open(RealFs, &top.join("state")).unwrap();
        store.images = vec![
            record(b"m1", b"config", "a.test/kept:1"),
            record(b"gone", b"config", "a.test/gone:1"),
        ];
        let mode = |bits| {
            std::fs::set_permissions(&blobs_at, std::fs::Permissions::from_mode(bits)).unwrap();
        };
        mode(0);
        let dropped = settle(&mut store, &blobs, &layers, Collect::Nothing)
            .unwrap()
            .dropped;
        mode(0o755);
        assert_eq!(dropped, [], "none can be looked at");
        let dropped = settle(&mut store, &blobs, &layers, Collect::Nothing)
            .unwrap()
            .dropped;
        assert_eq!(dropped, [Digest::of(b"gone")]);
        std::fs::remove_dir_all(&top).unwrap();
    }

    /// The same image pulled from two repositories (each with its own manifest): its id, or a prefix of it, names
    /// the image, as Docker's `docker image inspect <id>` does; seen as "No such image" for nginx:alpine pulled from
    /// both `public.ecr.aws/nginx` and `public.ecr.aws/docker/library`.
    #[test]
    fn an_image_id_shared_by_records_of_two_repositories_resolves() {
        let images = vec![
            record(b"m1", b"config", "a.test/one/nginx:alpine"),
            record(b"m2", b"config", "a.test/two/nginx:alpine"),
            record(b"m3", b"other", "a.test/three/x:1"),
        ];
        let id = images[0].config.hex()[..12].to_owned();
        let found = find(&images, &id).expect("the id resolves");
        assert_eq!(found.config, images[0].config);
        assert_eq!(
            same_id(&images, found).len(),
            1,
            "and the other record of that id is known"
        );
        assert!(find(&images, &images[1].config.to_string()).is_some());
    }
}
