//! Query parameters of the image and build routes.

use std::collections::BTreeMap;

use doze_oci::Reference;

use crate::error::ApiError;
use crate::filters::Filters;
use crate::query::Query;

fn json_map(q: &Query, name: &str) -> Result<BTreeMap<String, Option<String>>, ApiError> {
    match q.get(name) {
        None | Some("") => Ok(BTreeMap::new()),
        Some(text) => serde_json::from_str::<Option<BTreeMap<String, Option<String>>>>(text)
            .map(Option::unwrap_or_default)
            .map_err(|e| ApiError::bad_request(format!("invalid {name}: {e}"))),
    }
}

/// `POST /build/prune` (`docker builder prune`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildPruneParams {
    /// `all`: every unused entry, not only the dangling ones.
    pub all: bool,
    /// `filters`: `until`, `id`, `parent`, `type`, `description`, `inuse`, `shared`, `private`.
    pub filters: Filters,
    /// `keep-storage` (API 1.47 and before), or `reserved-space` (1.48 on): bytes of cache to keep.
    pub keep_storage: Option<i64>,
    /// `max-used-space`: the most the cache may hold after the prune (1.48 on).
    pub max_used_space: Option<i64>,
    /// `min-free-space`: free disk space to leave (1.48 on).
    pub min_free_space: Option<i64>,
}

impl BuildPruneParams {
    pub(crate) fn parse(q: &Query) -> Result<Self, ApiError> {
        let keep = match q.int("reserved-space")? {
            Some(bytes) => Some(bytes),
            None => q.int("keep-storage")?,
        };
        Ok(Self {
            all: q.flag("all"),
            filters: q.filters()?,
            keep_storage: keep,
            max_used_space: q.int("max-used-space")?,
            min_free_space: q.int("min-free-space")?,
        })
    }
}

/// `POST /build`, the legacy builder. BuildKit builds do not come this way (they use `/grpc` and `/session`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildParams {
    /// `dockerfile`: its path inside the uploaded context. `Dockerfile` when absent.
    pub dockerfile: Option<String>,
    /// `t`, repeated: names to tag the result with.
    pub tags: Vec<String>,
    /// `version`: `1` is the legacy builder, `2` is BuildKit.
    pub version: Option<String>,
    /// `labels`: a JSON object of labels to set.
    pub labels: BTreeMap<String, String>,
    /// `buildargs`: a JSON object; a `null` value means "take it from the builder's environment".
    pub build_args: BTreeMap<String, Option<String>>,
    /// `remote`: a git or HTTP context in place of an upload.
    pub remote: Option<String>,
    /// `q`: no build output, only the image id.
    pub quiet: bool,
    /// `nocache`.
    pub no_cache: bool,
    /// `pull`: always try to pull a newer base image. Docker sends `1` or a word.
    pub pull: bool,
    /// `rm`: remove intermediate containers after a good build. True when not sent.
    pub rm: bool,
    /// `forcerm`: remove them after a failed build too.
    pub force_rm: bool,
    /// `target`: the stage to build.
    pub target: Option<String>,
    /// `platform`.
    pub platform: Option<String>,
    /// `networkmode`: the network of `RUN` steps.
    pub network_mode: Option<String>,
    /// `buildid`: what `/build/cancel` names.
    pub build_id: Option<String>,
}

impl BuildParams {
    pub(crate) fn parse(q: &Query) -> Result<Self, ApiError> {
        let labels = json_map(q, "labels")?
            .into_iter()
            .map(|(k, v)| (k, v.unwrap_or_default()))
            .collect();
        Ok(Self {
            dockerfile: q.opt("dockerfile"),
            tags: q.all("t").into_iter().filter(|t| !t.is_empty()).collect(),
            version: q.opt("version"),
            labels,
            build_args: json_map(q, "buildargs")?,
            remote: q.opt("remote"),
            quiet: q.flag("q"),
            no_cache: q.flag("nocache"),
            pull: q.flag("pull"),
            rm: q.flag_or("rm", true),
            force_rm: q.flag("forcerm"),
            target: q.opt("target"),
            platform: q.opt("platform"),
            network_mode: q.opt("networkmode"),
            build_id: q.opt("buildid"),
        })
    }
}

/// `POST /commit`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitParams {
    /// `container`: the id or name to commit.
    pub container: String,
    /// `repo`: the repository of the new image.
    pub repo: Option<String>,
    /// `tag`.
    pub tag: Option<String>,
    /// `comment`.
    pub comment: Option<String>,
    /// `author`.
    pub author: Option<String>,
    /// `pause`: pause the container while its file system is read. True when not sent.
    pub pause: bool,
    /// `changes`, repeated: Dockerfile instructions to apply.
    pub changes: Vec<String>,
}

impl CommitParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            container: q.text("container"),
            repo: q.opt("repo"),
            tag: q.opt("tag"),
            comment: q.opt("comment"),
            author: q.opt("author"),
            pause: q.flag_or("pause", true),
            changes: q.all("changes"),
        }
    }
}

/// `POST /images/create`: a pull (`fromImage`) or an import (`fromSrc`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageCreateParams {
    /// `fromImage`: the name to pull, with or without a tag or digest.
    pub from_image: Option<String>,
    /// `fromSrc`: a URL, or `-` for the request body, to import as a root file system.
    pub from_src: Option<String>,
    /// `repo`: the name to give an import.
    pub repo: Option<String>,
    /// `tag`: a tag, or a digest, to pull; without it and without one in `fromImage`, every tag is pulled.
    pub tag: Option<String>,
    /// `message`: the commit message of an import.
    pub message: Option<String>,
    /// `changes`, repeated: Dockerfile instructions for an import.
    pub changes: Vec<String>,
    /// `platform`.
    pub platform: Option<String>,
}

impl ImageCreateParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            from_image: q.opt("fromImage"),
            from_src: q.opt("fromSrc"),
            repo: q.opt("repo"),
            tag: q.opt("tag"),
            message: q.opt("message"),
            changes: q.all("changes"),
            platform: q.opt("platform"),
        }
    }

    /// The image a pull names: `fromImage` joined with `tag`, where a `tag` that is a digest pins by digest.
    ///
    /// # Errors
    /// A 400 when `fromImage` is absent or the joined text is not an image reference.
    pub fn reference(&self) -> Result<Reference, ApiError> {
        let image = self
            .from_image
            .as_deref()
            .ok_or_else(|| ApiError::bad_request("missing parameter fromImage"))?;
        let joined = match self.tag.as_deref() {
            None => image.to_owned(),
            Some(digest) if digest.contains(':') => format!("{image}@{digest}"),
            Some(tag) => format!("{image}:{tag}"),
        };
        joined
            .parse::<Reference>()
            .map_err(|e| ApiError::bad_request(e.to_string()))
    }
}

/// `GET /images/get` and `GET /images/{name}/get`: `docker save`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageGetParams {
    /// `names`, repeated, and the name in the path if there was one.
    pub names: Vec<String>,
    /// `platform`: a JSON platform object.
    pub platform: Option<String>,
}

impl ImageGetParams {
    pub(crate) fn parse(q: &Query, in_path: Option<String>) -> Self {
        let mut names: Vec<String> = in_path.into_iter().collect();
        names.extend(q.all("names"));
        Self {
            names,
            platform: q.opt("platform"),
        }
    }
}

/// `GET /images/json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageListParams {
    /// `all`: include intermediate images.
    pub all: bool,
    /// `filters`.
    pub filters: Filters,
    /// `shared-size`: compute `SharedSize`.
    pub shared_size: bool,
    /// `digests`: include `RepoDigests`.
    pub digests: bool,
    /// `manifests`: include the per-platform manifest list.
    pub manifests: bool,
}

impl ImageListParams {
    pub(crate) fn parse(q: &Query) -> Result<Self, ApiError> {
        Ok(Self {
            all: q.flag("all"),
            filters: q.filters()?,
            shared_size: q.flag("shared-size"),
            digests: q.flag("digests"),
            manifests: q.flag("manifests"),
        })
    }
}

/// `POST /images/load`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageLoadParams {
    /// `quiet`: no progress, only the final line.
    pub quiet: bool,
    /// `platform`: a JSON platform object.
    pub platform: Option<String>,
}

impl ImageLoadParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            quiet: q.flag("quiet"),
            platform: q.opt("platform"),
        }
    }
}

/// `DELETE /images/{name}`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageRemoveParams {
    /// `force`: remove even if a stopped container uses it or it has several tags.
    pub force: bool,
    /// `noprune`: keep untagged parents.
    pub no_prune: bool,
    /// `platforms`, repeated: JSON platform objects; remove only these.
    pub platforms: Vec<String>,
}

impl ImageRemoveParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            force: q.flag("force"),
            no_prune: q.flag("noprune"),
            platforms: q.all("platforms"),
        }
    }
}

/// `GET /images/{name}/json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageInspectParams {
    /// `manifests`: include the per-platform manifest list.
    pub manifests: bool,
    /// `platform`: a JSON platform object; describe that platform's image.
    pub platform: Option<String>,
}

impl ImageInspectParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            manifests: q.flag("manifests"),
            platform: q.opt("platform"),
        }
    }
}

/// `POST /images/{name}/push` and `/tag`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageTagParams {
    /// `repo` (tag only): the new repository name.
    pub repo: Option<String>,
    /// `tag`: the tag to push or to give.
    pub tag: Option<String>,
    /// `platform` (push only): a JSON platform object.
    pub platform: Option<String>,
}

impl ImageTagParams {
    pub(crate) fn parse(q: &Query) -> Self {
        Self {
            repo: q.opt("repo"),
            tag: q.opt("tag"),
            platform: q.opt("platform"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(s: &str) -> Query {
        Query::parse(s).unwrap()
    }

    #[test]
    fn pull_reference() {
        let p = ImageCreateParams::parse(&q("fromImage=alpine&tag=3.20"));
        assert_eq!(
            p.reference().unwrap().to_string(),
            "docker.io/library/alpine:3.20"
        );
        let digest = format!("sha256:{}", "ab".repeat(32));
        let p =
            ImageCreateParams::parse(&q(&format!("fromImage=ghcr.io%2Forg%2Fapp&tag={digest}")));
        let r = p.reference().unwrap();
        assert_eq!(r.registry(), "ghcr.io");
        assert_eq!(r.digest().unwrap().to_string(), digest);
        assert!(ImageCreateParams::parse(&q("")).reference().is_err());
        assert!(
            ImageCreateParams::parse(&q("fromImage=UPPER%20case"))
                .reference()
                .is_err()
        );
    }

    #[test]
    fn build_parameters() {
        let b = BuildParams::parse(&q(
            "dockerfile=Dockerfile&labels=%7B%22a%22%3A%22b%22%7D&t=app%3A1&t=app%3A2&version=1&buildargs=%7B%22X%22%3Anull%7D",
        ))
        .unwrap();
        assert_eq!(b.tags, ["app:1", "app:2"]);
        assert_eq!(b.labels.get("a").map(String::as_str), Some("b"));
        assert_eq!(b.build_args.get("X"), Some(&None));
        assert!(b.rm && !b.force_rm);
        assert!(BuildParams::parse(&q("labels=nope")).is_err());
        assert!(
            BuildParams::parse(&q("labels=null"))
                .unwrap()
                .labels
                .is_empty()
        );
    }

    #[test]
    fn save_names() {
        let g = ImageGetParams::parse(&q("names=a&names=b"), Some("c".to_owned()));
        assert_eq!(g.names, ["c", "a", "b"]);
        assert!(CommitParams::parse(&q("container=x")).pause);
        assert!(!CommitParams::parse(&q("container=x&pause=0")).pause);
    }
}
