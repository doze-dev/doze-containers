//! What the registry needs to know of a manifest: whether to accept it, and what it refers to.
//!
//! `doze_oci::Manifest::parse_any` is the judge of shape: an image manifest or an index, of the OCI or the Docker
//! schema 2 types, with layers of any media type (a registry also holds signatures, SBOMs and charts). This module
//! adds what a registry asks on top: the `Content-Type` must agree with the document, and a layer may not be a
//! foreign one (fetched from a URL), since its blob would never be in the repository.

use std::collections::BTreeMap;

use doze_oci::{
    DOCKER_LIST, DOCKER_MANIFEST, Descriptor, Digest, Manifest, OCI_INDEX, OCI_MANIFEST,
};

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

/// The references of a parsed manifest. `declared` is the `Content-Type` it came with, which wins over its own
/// `mediaType`; with neither it is served as the OCI type of its shape.
fn refs_of(manifest: Manifest, declared: Option<&str>) -> Refs {
    let digests = |list: Vec<Descriptor>| list.into_iter().map(|d| d.digest).collect::<Vec<_>>();
    let named = |own: Option<String>, fallback: &str| {
        declared
            .map(str::to_owned)
            .or(own)
            .unwrap_or_else(|| fallback.to_owned())
    };
    match manifest {
        Manifest::Image(image) => Refs {
            media_type: named(image.media_type, OCI_MANIFEST),
            artifact_type: image.artifact_type.or(Some(image.config.media_type)),
            blobs: std::iter::once(image.config.digest)
                .chain(digests(image.layers))
                .collect(),
            children: Vec::new(),
            subject: image.subject.map(|s| s.digest),
            annotations: image.annotations,
        },
        Manifest::Index(index) => Refs {
            media_type: named(index.media_type, OCI_INDEX),
            artifact_type: index.artifact_type,
            blobs: Vec::new(),
            children: digests(index.manifests),
            subject: index.subject.map(|s| s.digest),
            annotations: index.annotations,
        },
    }
}

/// Decides whether a pushed manifest is acceptable and says what it refers to.
///
/// The `Content-Type`, when there is one, must be a manifest type and must agree with the document's own `mediaType`.
pub(crate) fn check(bytes: &[u8], content_type: Option<&str>) -> Result<Refs, String> {
    let content_type = essence(content_type);
    let manifest = Manifest::parse_any(bytes, content_type).map_err(|e| e.to_string())?;
    let (own, layers) = match &manifest {
        Manifest::Image(image) => (image.media_type.as_deref(), image.layers.as_slice()),
        Manifest::Index(index) => (index.media_type.as_deref(), &[][..]),
    };
    if let (Some(header), Some(own)) = (content_type, own)
        && header != own
    {
        return Err(format!(
            "the Content-Type is {header:?} and the manifest's mediaType is {own:?}"
        ));
    }
    if own.is_some_and(|own| {
        !matches!(
            own,
            OCI_MANIFEST | OCI_INDEX | DOCKER_MANIFEST | DOCKER_LIST
        )
    }) {
        return Err(format!(
            "the manifest's mediaType {:?} is not a manifest type",
            own.unwrap_or_default()
        ));
    }
    if layers.iter().any(|layer| !layer.urls.is_empty()) {
        return Err("a foreign layer (fetched from a URL outside the registry)".to_owned());
    }
    Ok(refs_of(manifest, content_type))
}

/// What a stored manifest of `media_type` refers to: it passed [`check`] when it was pushed. `None` if it no longer
/// parses (it has rotted on disk).
pub(crate) fn refs(bytes: &[u8], media_type: &str) -> Option<Refs> {
    let manifest = Manifest::parse_any(bytes, Some(media_type)).ok()?;
    Some(refs_of(manifest, Some(media_type)))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            check(docker_artifact.as_bytes(), None).is_ok(),
            "a layer may be of any type, under the Docker manifest type too"
        );
        let odd = image(
            "application/vnd.oci.image.layer.v1.tar",
            r#","mediaType":"text/plain""#,
        );
        assert!(
            check(odd.as_bytes(), None).is_err(),
            "a mediaType that is not a manifest's is refused, with no Content-Type too"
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
