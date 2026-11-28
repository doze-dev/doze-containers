//! What the registry needs to know of a manifest: whether to accept it, and what it refers to.
//!
//! `doze_oci::Manifest::parse` is the first judge. It is written for images the engine will run, so it refuses a layer
//! whose media type is not a layer archive, and it does not read `subject` or `artifactType`. A registry also holds
//! artifacts (signatures, SBOMs, charts), whose layers are of any type, so a manifest that `doze_oci` refuses for that
//! one reason is accepted here, and `subject` and `artifactType` are read from this module's own view of the document.

use std::collections::BTreeMap;

use doze_oci::{Descriptor, Digest, Error, MAX_LAYERS, Manifest};
use serde::Deserialize;

/// The media type of an OCI image manifest.
pub(crate) const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
/// The media type of an OCI image index.
pub(crate) const OCI_INDEX: &str = "application/vnd.oci.image.index.v1+json";

/// A manifest or an index, seen only as far as its references.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Doc {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    media_type: Option<String>,
    #[serde(default)]
    artifact_type: Option<String>,
    #[serde(default)]
    config: Option<Descriptor>,
    #[serde(default)]
    layers: Option<Vec<Descriptor>>,
    #[serde(default)]
    manifests: Option<Vec<Descriptor>>,
    #[serde(default)]
    subject: Option<Descriptor>,
    #[serde(default)]
    annotations: BTreeMap<String, String>,
}

/// What a manifest refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refs {
    /// The media type to serve it as.
    pub(crate) media_type: String,
    /// The blobs it needs: its config and layers.
    pub(crate) blobs: Vec<Digest>,
    /// The manifests it needs: the entries of an index.
    pub(crate) children: Vec<Digest>,
    /// The manifest it is about, which need not exist.
    pub(crate) subject: Option<Digest>,
    /// Its `artifactType`, or failing that its config's media type.
    pub(crate) artifact_type: Option<String>,
    /// Its annotations, which the referrers list repeats.
    pub(crate) annotations: BTreeMap<String, String>,
}

/// The media type a `Content-Type` header names, without its parameters.
fn essence(content_type: Option<&str>) -> Option<&str> {
    let essence = content_type?.split(';').next()?.trim();
    (!essence.is_empty()).then_some(essence)
}

impl Doc {
    fn refs(self, content_type: Option<&str>, is_index: bool) -> Refs {
        let fallback = if is_index { OCI_INDEX } else { OCI_MANIFEST };
        let media_type = content_type
            .or(self.media_type.as_deref())
            .unwrap_or(fallback)
            .to_owned();
        let digests = |list: Option<Vec<Descriptor>>| -> Vec<Digest> {
            list.unwrap_or_default()
                .into_iter()
                .map(|d| d.digest)
                .collect()
        };
        let config_type = self.config.as_ref().map(|c| c.media_type.clone());
        let mut blobs: Vec<Digest> = self.config.into_iter().map(|c| c.digest).collect();
        blobs.extend(digests(self.layers));
        Refs {
            media_type,
            blobs: if is_index { Vec::new() } else { blobs },
            children: if is_index {
                digests(self.manifests)
            } else {
                Vec::new()
            },
            subject: self.subject.map(|s| s.digest),
            artifact_type: self.artifact_type.or(config_type.filter(|_| !is_index)),
            annotations: self.annotations,
        }
    }

    /// Whether this is an OCI manifest that `doze_oci` can only have refused for the media type of a layer.
    fn is_artifact(&self, content_type: Option<&str>) -> bool {
        let declared = content_type.or(self.media_type.as_deref());
        let layers = self.layers.as_deref().unwrap_or_default();
        self.schema_version == 2
            && declared.is_none_or(|d| d == OCI_MANIFEST)
            && self.config.is_some()
            && self.layers.is_some()
            && self.manifests.is_none()
            && layers.len() <= MAX_LAYERS
            && layers.iter().all(|l| l.urls.is_empty())
    }
}

/// Decides whether a pushed manifest is acceptable and says what it refers to.
///
/// The `Content-Type`, when there is one, must be a manifest type and must agree with the document's own `mediaType`.
pub(crate) fn check(bytes: &[u8], content_type: Option<&str>) -> Result<Refs, String> {
    let content_type = essence(content_type);
    let parsed = Manifest::parse(bytes, content_type);
    if let Err(Error::TooLarge { .. } | Error::Json { .. }) = &parsed {
        return Err(parsed.err().map(|e| e.to_string()).unwrap_or_default());
    }
    let doc: Doc = serde_json::from_slice(bytes).map_err(|e| format!("manifest: {e}"))?;
    if let (Some(header), Some(own)) = (content_type, doc.media_type.as_deref())
        && header != own
    {
        return Err(format!(
            "the Content-Type is {header:?} and the manifest's mediaType is {own:?}"
        ));
    }
    match parsed {
        Ok(Manifest::Image(_)) => Ok(doc.refs(content_type, false)),
        Ok(Manifest::Index(_)) => Ok(doc.refs(content_type, true)),
        Err(Error::Unsupported(_)) if doc.is_artifact(content_type) => {
            Ok(doc.refs(content_type, false))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// What a stored manifest refers to, read leniently: it passed [`check`] when it was pushed. `None` if it does not
/// parse at all (it has rotted on disk).
pub(crate) fn refs(bytes: &[u8], media_type: &str) -> Option<Refs> {
    let doc: Doc = serde_json::from_slice(bytes).ok()?;
    let is_index = match media_type {
        OCI_INDEX | "application/vnd.docker.distribution.manifest.list.v2+json" => true,
        OCI_MANIFEST | "application/vnd.docker.distribution.manifest.v2+json" => false,
        _ => doc.manifests.is_some(),
    };
    Some(doc.refs(Some(media_type), is_index))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";

    fn digest(n: u8) -> String {
        Digest::of(&[n]).to_string()
    }

    fn image(layer_type: &str, extra: &str) -> String {
        format!(
            r#"{{"schemaVersion":2{extra},"config":{{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"{}","size":2}},
            "layers":[{{"mediaType":"{layer_type}","digest":"{}","size":3}}]}}"#,
            digest(1),
            digest(2)
        )
    }

    #[test]
    fn an_image_names_its_config_and_layers() {
        let body = image("application/vnd.oci.image.layer.v1.tar+gzip", "");
        let refs = check(
            body.as_bytes(),
            Some("application/vnd.oci.image.manifest.v1+json; charset=utf-8"),
        )
        .unwrap();
        assert_eq!(refs.media_type, OCI_MANIFEST);
        assert_eq!(refs.blobs.len(), 2);
        assert!(refs.children.is_empty() && refs.subject.is_none());
        assert_eq!(
            refs.artifact_type.as_deref(),
            Some("application/vnd.oci.image.config.v1+json")
        );
        assert_eq!(
            check(body.as_bytes(), None).unwrap().media_type,
            OCI_MANIFEST
        );
    }

    #[test]
    fn an_artifact_with_a_subject_is_accepted() {
        let extra = format!(
            r#","mediaType":"{OCI_MANIFEST}","artifactType":"application/vnd.example.sbom","subject":{{"mediaType":"{OCI_MANIFEST}","digest":"{}","size":9}},"annotations":{{"a":"b"}}"#,
            digest(9)
        );
        let body = image("application/vnd.example.sbom.layer", &extra);
        let refs = check(body.as_bytes(), Some(OCI_MANIFEST)).unwrap();
        assert_eq!(refs.subject.unwrap().to_string(), digest(9));
        assert_eq!(
            refs.artifact_type.as_deref(),
            Some("application/vnd.example.sbom")
        );
        assert_eq!(refs.annotations.get("a").map(String::as_str), Some("b"));
    }

    #[test]
    fn an_index_names_its_children() {
        let body = format!(
            r#"{{"schemaVersion":2,"mediaType":"{OCI_INDEX}","manifests":[{{"mediaType":"{OCI_MANIFEST}","digest":"{}","size":5}}]}}"#,
            digest(4)
        );
        let refs = check(body.as_bytes(), Some(OCI_INDEX)).unwrap();
        assert_eq!((refs.blobs.len(), refs.children.len()), (0, 1));
        assert_eq!(refs.artifact_type, None);
    }

    #[test]
    fn refusals() {
        let good = image("application/vnd.oci.image.layer.v1.tar", "");
        assert!(check(b"not json", None).is_err());
        assert!(check(b"{}", None).is_err(), "schema version 0");
        assert!(check(good.as_bytes(), Some("text/plain")).is_err());
        assert!(
            check(good.as_bytes(), Some(OCI_INDEX)).is_err(),
            "an image is not an index"
        );
        let typed = image(
            "application/vnd.oci.image.layer.v1.tar",
            &format!(r#","mediaType":"{OCI_MANIFEST}""#),
        );
        assert!(
            check(typed.as_bytes(), Some(DOCKER_MANIFEST)).is_err(),
            "header and body disagree"
        );
        let docker_artifact = image(
            "application/x-thing",
            &format!(r#","mediaType":"{DOCKER_MANIFEST}""#),
        );
        assert!(
            check(docker_artifact.as_bytes(), None).is_err(),
            "only OCI manifests carry artifacts"
        );
        let bad_subject = image("application/vnd.oci.image.layer.v1.tar", r#","subject":5"#);
        assert!(check(bad_subject.as_bytes(), None).is_err());
        let foreign = good.replace(
            r#""size":3"#,
            r#""size":3,"urls":["https://example.com/x"]"#,
        );
        assert!(check(foreign.as_bytes(), None).is_err());
    }
}
