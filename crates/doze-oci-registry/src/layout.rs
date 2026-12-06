//! What the registry keeps on disk beside the blobs, and how it changes it.
//!
//! ```text
//! <root>/blobs/<algorithm>/<hex>                    doze_oci::BlobStore: every layer, config and manifest of every
//!                                                   repository, once, under the digest of its exact bytes
//! <root>/repos/<id>/name                            the repository's name; <id> is the sha256 of the name in hex
//! <root>/repos/<id>/blobs/<algorithm>.<hex>         link: this repository may serve this blob. {"linkedMs"}
//! <root>/repos/<id>/manifests/<algorithm>.<hex>     link: this repository holds this manifest.
//!                                                   {"mediaType","pushedMs","subject"?,"artifactType"?}
//! <root>/repos/<id>/tags/<sha256 of the tag, hex>   a tag. {"tag","digest"}
//! <root>/uploads/<uuid>/meta, data                  an upload session (see `session`)
//! ```
//!
//! Repositories and tags are filed under the hash of their name and carry the name inside. A name can be 255 bytes of
//! slashes and dots and a tag differs from another by case alone; a hash is a file name that is the same length on
//! every system, never a reserved word on Windows (`con`, `aux`), and never the same as another on a disk that ignores
//! case. The price is that the tree cannot be read by eye.
//!
//! A blob is shared by every repository that links it and by none that does not: a blob pushed to one repository is
//! not served through another until it is pushed or mounted there. A manifest's bytes are in the blob store too, but
//! under a manifest link, so they are not served as a blob.
//!
//! Every file here is small and is written whole: to a temporary name in the same directory, flushed, renamed over
//! its name, and the directory flushed (`doze_fs::fs::write_durably`). So after a crash or a power cut a link or a tag
//! is its old self or its new self. The order of the writes keeps the rest: a manifest's bytes are stored before its
//! link, and its link before a tag that points at it, so a tag never points at a manifest that is not whole. A removal
//! is flushed too, so a tag that was deleted does not come back.
//!
//! The referrers of a manifest are found from the manifest links: each records the `subject` of its manifest, which
//! was read from the stored bytes when it was pushed.

use std::io;
use std::path::{Path, PathBuf};

use doze_fs::fs::{Fs, create_dirs_durably, read_file, write_durably};
use doze_oci::Digest;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const BLOBS: &str = "blobs";
const MANIFESTS: &str = "manifests";
const TAGS: &str = "tags";
const NAME: &str = "name";
/// What `write_durably` calls a file on its way in. One of these after a crash is not a link.
const TEMPORARY: &str = ".tmp";

/// A repository's right to serve a blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BlobLink {
    /// When it was last pushed, mounted or asked after, which garbage collection counts its grace from.
    pub(crate) linked_ms: i64,
}

/// A manifest a repository holds, with what is needed to serve and list it without reading it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ManifestLink {
    /// The media type it was pushed as, which is the `Content-Type` it is served with.
    pub(crate) media_type: String,
    /// When it was last pushed or asked after by digest.
    pub(crate) pushed_ms: i64,
    /// The manifest it refers to, if it has a `subject`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) subject: Option<Digest>,
    /// Its artifact type, for the referrers list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) artifact_type: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct TagFile {
    tag: String,
    digest: Digest,
}

/// The repositories: their links and tags.
#[derive(Debug)]
pub(crate) struct Repos<F: Fs> {
    fs: F,
    root: PathBuf,
}

impl<F: Fs> Repos<F> {
    /// Opens the repositories under `root` (the registry's `repos` directory), making it if need be.
    pub(crate) fn open(fs: F, root: &Path) -> io::Result<Self> {
        create_dirs_durably(&fs, root)?;
        Ok(Self {
            fs,
            root: root.to_owned(),
        })
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.join(Digest::of(name.as_bytes()).hex())
    }

    fn link(&self, name: &str, kind: &str, digest: &Digest) -> PathBuf {
        let file = format!("{}.{}", digest.algorithm().name(), digest.hex());
        self.dir(name).join(kind).join(file)
    }

    fn tag_path(&self, name: &str, tag: &str) -> PathBuf {
        self.dir(name)
            .join(TAGS)
            .join(Digest::of(tag.as_bytes()).hex())
    }

    /// Whether the repository has been made.
    pub(crate) fn exists(&self, name: &str) -> io::Result<bool> {
        match self.fs.stat(&self.dir(name).join(NAME)) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Makes the repository if it is not there. Its name is written last, and it exists once that is on disk.
    pub(crate) fn create(&self, name: &str) -> io::Result<()> {
        if self.exists(name)? {
            return Ok(());
        }
        let dir = self.dir(name);
        for kind in [BLOBS, MANIFESTS, TAGS] {
            create_dirs_durably(&self.fs, &dir.join(kind))?;
        }
        write_durably(&self.fs, &dir.join(NAME), name.as_bytes())
    }

    /// Every repository's name, sorted.
    pub(crate) fn names(&self) -> io::Result<Vec<String>> {
        let mut out = Vec::new();
        for entry in self.fs.list_dir(&self.root)? {
            let Some(bytes) = read_file(&self.fs, &self.root.join(&entry.name).join(NAME))? else {
                continue;
            };
            if let Ok(name) = String::from_utf8(bytes)
                && Digest::of(name.as_bytes()).hex() == entry.name
            {
                out.push(name);
            }
        }
        out.sort();
        Ok(out)
    }

    fn read_json<T: DeserializeOwned>(&self, path: &Path) -> io::Result<Option<T>> {
        Ok(read_file(&self.fs, path)?.and_then(|bytes| serde_json::from_slice(&bytes).ok()))
    }

    fn write_json<T: Serialize>(&self, path: &Path, value: &T) -> io::Result<()> {
        let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
        write_durably(&self.fs, path, &bytes)
    }

    fn remove(&self, path: &Path) -> io::Result<bool> {
        let removed = self.fs.remove_file(path)?;
        if let (true, Some(dir)) = (removed, path.parent()) {
            self.fs.sync_dir(dir)?;
        }
        Ok(removed)
    }

    /// The files of one of a repository's directories that are not on their way in; none if it is not there.
    fn files(&self, name: &str, kind: &str) -> io::Result<Vec<String>> {
        let entries = match self.fs.list_dir(&self.dir(name).join(kind)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let whole = |e: &doze_fs::fs::DirEntry| !e.is_dir && !e.name.ends_with(TEMPORARY);
        Ok(entries.into_iter().filter(whole).map(|e| e.name).collect())
    }

    fn links<T: DeserializeOwned>(&self, name: &str, kind: &str) -> io::Result<Vec<(Digest, T)>> {
        let mut out = Vec::new();
        for file in self.files(name, kind)? {
            let Ok(digest) = file.replacen('.', ":", 1).parse::<Digest>() else {
                continue;
            };
            if let Some(link) = self.read_json(&self.link(name, kind, &digest))? {
                out.push((digest, link));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    /// The repository's link to a blob, if it has one.
    pub(crate) fn blob_link(&self, name: &str, digest: &Digest) -> io::Result<Option<BlobLink>> {
        self.read_json(&self.link(name, BLOBS, digest))
    }

    /// Lets the repository serve a blob, or renews its link.
    pub(crate) fn link_blob(&self, name: &str, digest: &Digest, now_ms: i64) -> io::Result<()> {
        let link = BlobLink { linked_ms: now_ms };
        self.write_json(&self.link(name, BLOBS, digest), &link)
    }

    /// Takes a blob out of the repository; says whether it was there. The blob itself stays in the store.
    pub(crate) fn unlink_blob(&self, name: &str, digest: &Digest) -> io::Result<bool> {
        self.remove(&self.link(name, BLOBS, digest))
    }

    /// Every blob the repository may serve, in digest order.
    pub(crate) fn blob_links(&self, name: &str) -> io::Result<Vec<(Digest, BlobLink)>> {
        self.links(name, BLOBS)
    }

    /// The repository's link to a manifest, if it holds it.
    pub(crate) fn manifest_link(
        &self,
        name: &str,
        digest: &Digest,
    ) -> io::Result<Option<ManifestLink>> {
        self.read_json(&self.link(name, MANIFESTS, digest))
    }

    /// Records that the repository holds a manifest.
    pub(crate) fn link_manifest(
        &self,
        name: &str,
        digest: &Digest,
        link: &ManifestLink,
    ) -> io::Result<()> {
        self.write_json(&self.link(name, MANIFESTS, digest), link)
    }

    /// Takes a manifest out of the repository; says whether it was there.
    pub(crate) fn unlink_manifest(&self, name: &str, digest: &Digest) -> io::Result<bool> {
        self.remove(&self.link(name, MANIFESTS, digest))
    }

    /// Every manifest the repository holds, in digest order.
    pub(crate) fn manifest_links(&self, name: &str) -> io::Result<Vec<(Digest, ManifestLink)>> {
        self.links(name, MANIFESTS)
    }

    /// The manifest a tag points at.
    pub(crate) fn tag(&self, name: &str, tag: &str) -> io::Result<Option<Digest>> {
        let file: Option<TagFile> = self.read_json(&self.tag_path(name, tag))?;
        Ok(file.filter(|f| f.tag == tag).map(|f| f.digest))
    }

    /// Points a tag at a manifest, replacing where it pointed.
    pub(crate) fn set_tag(&self, name: &str, tag: &str, digest: &Digest) -> io::Result<()> {
        let file = TagFile {
            tag: tag.to_owned(),
            digest: digest.clone(),
        };
        self.write_json(&self.tag_path(name, tag), &file)
    }

    /// Removes a tag; says whether it was there.
    pub(crate) fn remove_tag(&self, name: &str, tag: &str) -> io::Result<bool> {
        self.remove(&self.tag_path(name, tag))
    }

    /// Every tag and where it points, in the tags' byte order.
    pub(crate) fn tags(&self, name: &str) -> io::Result<Vec<(String, Digest)>> {
        let mut out = Vec::new();
        for file in self.files(name, TAGS)? {
            let read: Option<TagFile> = self.read_json(&self.dir(name).join(TAGS).join(&file))?;
            if let Some(tag) = read.filter(|t| Digest::of(t.tag.as_bytes()).hex() == file) {
                out.push((tag.tag, tag.digest));
            }
        }
        out.sort();
        Ok(out)
    }

    /// Removes the temporary files a crash left in a repository; says how many.
    pub(crate) fn sweep_temporaries(&self, name: &str) -> io::Result<usize> {
        let mut swept = 0;
        for kind in [BLOBS, MANIFESTS, TAGS] {
            let dir = self.dir(name).join(kind);
            let entries = match self.fs.list_dir(&dir) {
                Ok(entries) => entries,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            for entry in entries.iter().filter(|e| e.name.ends_with(TEMPORARY)) {
                swept += usize::from(self.fs.remove_file(&dir.join(&entry.name))?);
            }
        }
        Ok(swept)
    }
}
