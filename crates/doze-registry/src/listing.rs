//! Content discovery: the tags of a repository, the catalog of repositories, and the referrers of a manifest.

use doze_fs::fs::Fs;
use doze_oci::MAX_MANIFEST_BYTES;
use serde_json::{Value, json};

use crate::blobs::digest_of;
use crate::doc::{self, OCI_INDEX};
use crate::error::{ApiError, ErrorCode};
use crate::http::Response;
use crate::registry::{Ctx, Registry, Reply};
use crate::route::{Query, percent_encode};

/// The order of a list: the spec's "lexical order (i.e. case-insensitive alphanumeric order)", with the exact bytes
/// deciding between two tags that differ only by case, so that the order is total and paging never skips or repeats.
fn order(item: &str) -> (String, &str) {
    (item.to_ascii_lowercase(), item)
}

/// One page of a list, in [`order`], and the `Link` to the next page if there is more.
///
/// `last` starts the page after that entry, whether or not it is in the list; `n` is the most entries to return, and
/// with no `n` the page is everything that is left.
fn page(
    mut all: Vec<String>,
    query: &Query,
    path: &str,
) -> Result<(Vec<String>, Option<String>), ApiError> {
    let n = match query.get("n") {
        None => None,
        Some(text) => Some(text.parse::<usize>().map_err(|_| {
            ApiError::new(400, ErrorCode::PaginationNumberInvalid, "n is not a number")
                .detail(json!({"n": crate::error::clip(text)}))
        })?),
    };
    all.sort_by(|a, b| order(a).cmp(&order(b)));
    let last = query.get("last").map(order);
    let mut rest = all
        .into_iter()
        .filter(|item| last.as_ref().is_none_or(|last| order(item) > *last));
    let Some(n) = n else {
        return Ok((rest.collect(), None));
    };
    let items: Vec<String> = rest.by_ref().take(n).collect();
    let link = match (items.last(), rest.next()) {
        (Some(last), Some(_)) => Some(format!(
            "<{path}?n={n}&last={}>; rel=\"next\"",
            percent_encode(last)
        )),
        _ => None,
    };
    Ok((items, link))
}

fn listed<B: doze_fs::fs::FsFile>(body: &Value, link: Option<String>) -> Response<B> {
    let response = Response::json(200, body);
    match link {
        Some(link) => response.with("Link", link),
        None => response,
    }
}

impl<F: Fs> Registry<F> {
    /// `GET /v2/<name>/tags/list`.
    pub(crate) fn tags(&self, name: &str, ctx: &Ctx<'_>) -> Reply<F> {
        if !self.repos.exists(name)? {
            return Err(ApiError::name_unknown(name));
        }
        let tags = self
            .repos
            .tags(name)?
            .into_iter()
            .map(|(tag, _)| tag)
            .collect();
        let (tags, link) = page(tags, &ctx.query, &format!("/v2/{name}/tags/list"))?;
        Ok(listed(&json!({"name": name, "tags": tags}), link))
    }

    /// `GET /v2/_catalog`.
    pub(crate) fn catalog(&self, ctx: &Ctx<'_>) -> Reply<F> {
        let (names, link) = page(self.repos.names()?, &ctx.query, "/v2/_catalog")?;
        Ok(listed(&json!({"repositories": names}), link))
    }

    /// `GET /v2/<name>/referrers/<digest>`: an index of the manifests in this repository whose `subject` is the digest,
    /// whether or not the subject itself has been pushed. The spec forbids a 404 here, so a repository that does not
    /// exist has an empty list like any other.
    pub(crate) fn referrers(&self, name: &str, digest: &str, ctx: &Ctx<'_>) -> Reply<F> {
        let subject = digest_of(digest)?;
        let wanted = ctx.query.get("artifactType");
        let mut manifests = Vec::new();
        for (digest, link) in self.repos.manifest_links(name)? {
            let skip = wanted.is_some_and(|w| link.artifact_type.as_deref() != Some(w));
            if link.subject.as_ref() != Some(&subject) || skip {
                continue;
            }
            let bytes = match self.blobs.read(&digest, MAX_MANIFEST_BYTES) {
                Ok(bytes) => bytes,
                Err(doze_oci::Error::NotFound(_)) => continue,
                Err(e) => return Err(e.into()),
            };
            let mut entry = serde_json::Map::new();
            entry.insert("mediaType".into(), json!(link.media_type));
            entry.insert("digest".into(), json!(digest.to_string()));
            entry.insert("size".into(), json!(bytes.len()));
            if let Some(kind) = &link.artifact_type {
                entry.insert("artifactType".into(), json!(kind));
            }
            let annotations = doc::refs(&bytes, &link.media_type)
                .map(|r| r.annotations)
                .unwrap_or_default();
            if !annotations.is_empty() {
                entry.insert("annotations".into(), json!(annotations));
            }
            manifests.push(Value::Object(entry));
        }
        let body = json!({"schemaVersion": 2, "mediaType": OCI_INDEX, "manifests": manifests});
        let response = Response::bytes(200, OCI_INDEX, body.to_string().into_bytes());
        Ok(match wanted {
            Some(_) => response.with("OCI-Filters-Applied", "artifactType"),
            None => response,
        })
    }
}
