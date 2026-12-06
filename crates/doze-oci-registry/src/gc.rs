//! Garbage collection: what is live, what is swept, and why a push that is under way is safe.
//!
//! **Mark.** In each repository the roots are the manifests its tags point at, and every manifest held only by digest
//! that was pushed (or asked after with a `HEAD` by digest) less than the grace period ago. From a live manifest, the
//! entries of an index are live if the repository holds them, and so is every manifest whose `subject` is a live
//! manifest (referrers are never tagged; they live as long as what they are about). The config and layers of every
//! live manifest are referenced.
//!
//! **Sweep.** A manifest link that is not live is removed, and so is a tag whose manifest the repository no longer
//! holds. A blob link that no live manifest of its repository references is removed once it is older than the grace
//! period. Then a blob in the store is removed if no repository links it as a blob or as a manifest.
//!
//! **Why a push in flight is safe.** A push is: ask whether each blob is there, upload or mount the ones that are not,
//! then push the manifest. Between those steps the blobs are linked but nothing refers to them yet. Pushing, mounting
//! and asking after a blob (`HEAD`) each make its link young, so the link, and with it the blob, is kept for at least
//! half the grace period after the client last heard that the blob is there; the manifest must arrive within that.
//! The grace period is therefore the longest a single push may take, and its default is a day. The bytes of an upload
//! session are not in the blob store at all until the session is finished, so nothing here can touch them. A finish
//! that failed half way can leave its blob in the store unlinked; the session records the digest it was finishing as,
//! and those digests are kept. And the
//! moment between the store taking a blob and a repository linking it is covered by a lock: a collection holds the
//! registry's metadata lock from start to end, linking takes the same lock, and a link is only written after checking
//! under that lock that the blob is still there.
//!
//! Nothing is removed until everything has been read: a disk error during the mark ends the collection with the store
//! as it was. The sweep removes tags, then manifest links, then blob links, then blobs, each removal flushed, so a
//! power cut during a sweep leaves at worst some unreferenced blobs for the next collection.

use std::collections::{BTreeMap, BTreeSet};

use doze_fs::fs::Fs;
use doze_oci::{BlobStore, Digest, MAX_MANIFEST_BYTES};

use crate::doc;
use crate::error::Error;
use crate::layout::{ManifestLink, Repos};

/// What a garbage collection removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Manifests taken out of a repository, as `(repository, digest)`.
    pub manifests: Vec<(String, Digest)>,
    /// Blobs a repository stopped serving, as `(repository, digest)`.
    pub blob_links: Vec<(String, Digest)>,
    /// Tags that pointed at a manifest their repository no longer held, as `(repository, tag)`.
    pub tags: Vec<(String, String)>,
    /// Blobs removed from the store, with their sizes. Manifests' own bytes are among them.
    pub blobs: Vec<(Digest, u64)>,
    /// The sum of those sizes.
    pub bytes_freed: u64,
    /// Upload sessions removed for their age.
    pub sessions: usize,
}

/// What one repository keeps and loses.
struct Plan {
    name: String,
    dead_tags: Vec<String>,
    dead_manifests: Vec<Digest>,
    dead_blobs: Vec<Digest>,
    keep: BTreeSet<Digest>,
}

/// Collects garbage across every repository as of `now_ms`. The caller holds the registry's metadata lock.
///
/// `finishing` are the digests upload sessions are being taken into the store as: blobs that may be in the store with
/// no link yet, and are kept.
pub(crate) fn collect<F: Fs>(
    (repos, blobs): (&Repos<F>, &BlobStore<F>),
    finishing: BTreeSet<Digest>,
    now_ms: i64,
    grace_ms: i64,
) -> Result<GcReport, Error> {
    let mut plans = Vec::new();
    for name in repos.names()? {
        plans.push(plan(repos, blobs, name, now_ms.saturating_sub(grace_ms))?);
    }
    let stored = blobs.list()?;
    let mut report = GcReport::default();
    let mut keep = finishing;
    for plan in plans {
        repos.sweep_temporaries(&plan.name)?;
        for tag in plan.dead_tags {
            repos.remove_tag(&plan.name, &tag)?;
            report.tags.push((plan.name.clone(), tag));
        }
        for digest in plan.dead_manifests {
            repos.unlink_manifest(&plan.name, &digest)?;
            report.manifests.push((plan.name.clone(), digest));
        }
        for digest in plan.dead_blobs {
            repos.unlink_blob(&plan.name, &digest)?;
            report.blob_links.push((plan.name.clone(), digest));
        }
        keep.extend(plan.keep);
    }
    for (digest, size) in stored {
        if !keep.contains(&digest) && blobs.remove(&digest)? {
            report.bytes_freed = report.bytes_freed.saturating_add(size);
            report.blobs.push((digest, size));
        }
    }
    Ok(report)
}

/// Marks one repository. Anything linked at or before `cutoff_ms` is past its grace.
fn plan<F: Fs>(
    repos: &Repos<F>,
    blobs: &BlobStore<F>,
    name: String,
    cutoff_ms: i64,
) -> Result<Plan, Error> {
    let links: BTreeMap<Digest, ManifestLink> = repos.manifest_links(&name)?.into_iter().collect();
    let mut roots = Vec::new();
    let mut dead_tags = Vec::new();
    for (tag, digest) in repos.tags(&name)? {
        if links.contains_key(&digest) {
            roots.push(digest);
        } else {
            dead_tags.push(tag);
        }
    }
    roots.extend(
        links
            .iter()
            .filter(|(_, l)| l.pushed_ms > cutoff_ms)
            .map(|(d, _)| d.clone()),
    );
    let (live, referenced) = mark(blobs, &links, roots)?;
    let mut keep = live.clone();
    let mut dead_blobs = Vec::new();
    for (digest, link) in repos.blob_links(&name)? {
        if referenced.contains(&digest) || link.linked_ms > cutoff_ms {
            keep.insert(digest);
        } else {
            dead_blobs.push(digest);
        }
    }
    let dead_manifests = links.into_keys().filter(|d| !live.contains(d)).collect();
    Ok(Plan {
        name,
        dead_tags,
        dead_manifests,
        dead_blobs,
        keep,
    })
}

/// Follows the roots to every live manifest of a repository, and gathers the blobs those refer to.
fn mark<F: Fs>(
    blobs: &BlobStore<F>,
    links: &BTreeMap<Digest, ManifestLink>,
    roots: Vec<Digest>,
) -> Result<(BTreeSet<Digest>, BTreeSet<Digest>), Error> {
    let mut referrers: BTreeMap<&Digest, Vec<&Digest>> = BTreeMap::new();
    for (digest, link) in links {
        if let Some(subject) = &link.subject {
            referrers.entry(subject).or_default().push(digest);
        }
    }
    let (mut live, mut referenced) = (BTreeSet::new(), BTreeSet::new());
    let mut queue = roots;
    while let Some(digest) = queue.pop() {
        let Some(link) = links.get(&digest) else {
            continue;
        };
        if !live.insert(digest.clone()) {
            continue;
        }
        queue.extend(
            referrers
                .get(&digest)
                .into_iter()
                .flatten()
                .map(|d| (*d).clone()),
        );
        let bytes = match blobs.read(&digest, MAX_MANIFEST_BYTES) {
            Ok(bytes) => bytes,
            Err(doze_oci::Error::NotFound(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        if let Some(refs) = doc::refs(&bytes, &link.media_type) {
            referenced.extend(refs.blobs);
            queue.extend(refs.children);
        }
    }
    Ok((live, referenced))
}
