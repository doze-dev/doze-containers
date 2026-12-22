//! `docker save` and `docker load`: images as an archive, in the OCI image layout that Docker 25 and later write
//! (`oci-layout`, `index.json`, `blobs/sha256/...`, and Docker's `manifest.json` beside them), read back in that
//! layout or in the older `docker save` layout (`manifest.json`, `<id>/layer.tar`).

use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_oci::{Digest, LayerKind, LayerLimits, Reference};
use serde_json::{Value, json};

use super::images::Writing;
use super::{Engine, fault, host};

/// The largest small file of an archive (a manifest, an index) that is read into memory.
const SMALL: u64 = 4 << 20;

/// A tar header for a regular file (ustar; names up to 100 bytes, which every name here is).
fn header(name: &str, size: u64) -> [u8; 512] {
    fn put(head: &mut [u8; 512], at: usize, bytes: &[u8]) {
        if let Some(slot) = head.get_mut(at..at + bytes.len()) {
            slot.copy_from_slice(bytes);
        }
    }
    let mut head = [0u8; 512];
    put(&mut head, 0, name.as_bytes());
    put(&mut head, 100, b"0000644\0");
    put(&mut head, 108, b"0000000\0");
    put(&mut head, 116, b"0000000\0");
    put(&mut head, 124, format!("{size:011o}\0").as_bytes());
    put(&mut head, 136, b"00000000000\0");
    put(&mut head, 148, b"        ");
    put(&mut head, 156, b"0");
    put(&mut head, 257, b"ustar\x0000");
    let sum: u32 = head.iter().map(|b| u32::from(*b)).sum();
    put(&mut head, 148, format!("{sum:06o}\0 ").as_bytes());
    head
}

fn entry(out: &mut dyn Write, name: &str, size: u64, body: &mut dyn Read) -> io::Result<()> {
    out.write_all(&header(name, size))?;
    let copied = io::copy(body, out)?;
    let pad = (512 - copied % 512) % 512;
    out.write_all(&vec![0u8; usize::try_from(pad).unwrap_or(0)])
}

/// A load that is reading its archive. When the last one ends, a collection of blobs that a removal passed
/// over for it is made (the blobs of a load that failed with it).
struct Reading<'a, F: Fs>(&'a Engine<F>);

impl<'a, F: Fs> Reading<'a, F> {
    fn begin(engine: &'a Engine<F>) -> Self {
        engine.lock().loads_reading += 1;
        Self(engine)
    }
}

impl<F: Fs> Drop for Reading<'_, F> {
    #[allow(clippy::print_stderr)] // WHY: a collection that failed is said in the daemon's log; the next one makes it
    fn drop(&mut self) {
        // The image lock first, as every collector takes it: a pull's blobs are not collected either.
        let _one = self.0.writing();
        let mut inner = self.0.lock();
        inner.loads_reading = inner.loads_reading.saturating_sub(1);
        if inner.loads_reading == 0 && std::mem::take(&mut inner.blobs_owed) {
            if let Err(why) = self.0.collect(&mut inner) {
                eprintln!(
                    "images: the blobs nothing names were not collected: {}",
                    why.message
                );
            }
        }
    }
}

impl<F: Fs> Engine<F> {
    /// Writes the named images as one archive to `out`.
    ///
    /// # Errors
    /// `not-found` for an image that is not here; the client's connection failing.
    pub fn save(&self, names: &[String], out: &mut dyn Write) -> Result<(), Fault> {
        let images = names
            .iter()
            .map(|n| self.image(n).map(|i| (n.clone(), i)))
            .collect::<Result<Vec<_>, _>>()?;
        let io = |e: io::Error| fault(ErrorCode::Internal, e.to_string());
        let mut written = std::collections::BTreeSet::new();
        let (mut index, mut docker) = (Vec::new(), Vec::new());
        for (name, image) in &images {
            let manifest = self.blob(&image.digest)?;
            let kind = serde_json::from_slice::<Value>(&manifest)
                .ok()
                .and_then(|m| {
                    m.get("mediaType")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| doze_oci::OCI_MANIFEST.to_owned());
            let full = name
                .parse::<Reference>()
                .map(|r| r.to_string())
                .unwrap_or_else(|_| name.clone());
            let tag = name
                .parse::<Reference>()
                .ok()
                .and_then(|r| r.tag().map(str::to_owned))
                .unwrap_or_else(|| "latest".to_owned());
            index.push(json!({ "mediaType": kind, "digest": image.digest.to_string(), "size": manifest.len(), "annotations": { "io.containerd.image.name": full, "org.opencontainers.image.ref.name": tag } }));
            let path = |d: &Digest| format!("blobs/sha256/{}", d.hex());
            docker.push(json!({ "Config": path(&image.config), "RepoTags": [name.parse::<Reference>().map(|r| r.familiar()).unwrap_or_else(|_| name.clone())], "Layers": image.layers.iter().map(|l| path(&l.blob)).collect::<Vec<_>>() }));
            for digest in [&image.digest, &image.config]
                .into_iter()
                .chain(image.layers.iter().map(|l| &l.blob))
            {
                if written.insert(digest.clone()) {
                    let size = self.blob_size(digest).unwrap_or(0);
                    let file = self.blobs().open_blob(digest).map_err(host)?;
                    entry(
                        out,
                        &path(digest),
                        size,
                        &mut super::convert::FromStart { file, at: 0 },
                    )
                    .map_err(io)?;
                }
            }
        }
        let index =
            json!({ "schemaVersion": 2, "mediaType": doze_oci::OCI_INDEX, "manifests": index })
                .to_string();
        let docker = Value::Array(docker).to_string();
        for (name, body) in [
            ("oci-layout", r#"{"imageLayoutVersion":"1.0.0"}"#.to_owned()),
            ("index.json", index),
            ("manifest.json", docker),
        ] {
            entry(out, name, body.len() as u64, &mut body.as_bytes()).map_err(io)?;
        }
        out.write_all(&[0u8; 1024]).map_err(io)
    }

    /// Reads an archive from `archive` and makes each image in it runnable; answers the names loaded.
    ///
    /// # Errors
    /// An archive that is not one of the two layouts, or a blob that is not its digest.
    pub fn load(&self, archive: &mut dyn Read) -> Result<Vec<String>, Fault> {
        // The archive comes from a client at the client's pace, with no bound: nothing may wait on that. So
        // while it is read no lock is held, and a removal that runs meanwhile leaves every blob where it is
        // (`Inner::loads_reading`). The image lock is taken only once the archive is in the store.
        let _reading = Reading::begin(self);
        let mut small: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let mut stored: BTreeMap<String, Digest> = BTreeMap::new();
        let limits = LayerLimits {
            max_bytes: 64 << 30,
            ..LayerLimits::default()
        };
        // `docker load` takes the archive plain or compressed, as Docker does.
        let mut archive = io::BufReader::new(archive);
        let kind = match io::BufRead::fill_buf(&mut archive)
            .map_err(|e| fault(ErrorCode::Invalid, e.to_string()))?
        {
            [0x1f, 0x8b, ..] => LayerKind::TarGzip,
            [0x28, 0xb5, 0x2f, 0xfd, ..] => LayerKind::TarZstd,
            _ => LayerKind::Tar,
        };
        doze_oci::read_layer(archive, kind, &limits, |e, body| {
            let doze_oci::EntryKind::File { size } = e.kind else {
                return Ok(());
            };
            let name = String::from_utf8_lossy(&e.path).into_owned();
            let named = name
                .strip_prefix("blobs/sha256/")
                .and_then(|hex| format!("sha256:{hex}").parse::<Digest>().ok());
            if named.is_none()
                && size <= SMALL
                && (name.ends_with(".json") || name == "repositories" || name == "oci-layout")
            {
                let mut bytes = Vec::new();
                body.read_to_end(&mut bytes)?;
                small.insert(name, bytes);
                return Ok(());
            }
            let (digest, _) = self.blobs().put_from(body, named.as_ref(), Some(size))?;
            stored.insert(name, digest);
            Ok(())
        })
        .map_err(|e| {
            fault(
                ErrorCode::Invalid,
                format!("the archive could not be read: {e}"),
            )
        })?;
        // From here to the last image's record nothing collects: the blobs are named as images.
        let held = self.writing();
        match small.get("index.json") {
            Some(index) => self.load_oci(&held, index),
            None => self.load_legacy(&held, &small, &stored),
        }
    }

    fn load_oci(&self, held: &Writing<'_>, index: &[u8]) -> Result<Vec<String>, Fault> {
        let index: Value = serde_json::from_slice(index)
            .map_err(|e| fault(ErrorCode::Invalid, format!("index.json: {e}")))?;
        let mut loaded = Vec::new();
        for manifest in index
            .get("manifests")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let digest: Digest = manifest
                .get("digest")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .parse()
                .map_err(|_| {
                    fault(
                        ErrorCode::Invalid,
                        "index.json names a manifest without a digest",
                    )
                })?;
            let annotations = manifest.get("annotations");
            let name = annotations
                .and_then(|a| a.get("io.containerd.image.name"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let name = name.unwrap_or_else(|| format!("{}@{digest}", crate::state::LOADED));
            self.adopt_written(held, &name, &digest, (None, "loaded"))?;
            loaded.push(name);
        }
        Ok(loaded)
    }

    /// The older layout: `manifest.json` names a config file and layer tars, which become a manifest made here.
    fn load_legacy(
        &self,
        held: &Writing<'_>,
        small: &BTreeMap<String, Vec<u8>>,
        stored: &BTreeMap<String, Digest>,
    ) -> Result<Vec<String>, Fault> {
        let listed: Value = small
            .get("manifest.json")
            .and_then(|b| serde_json::from_slice(b).ok())
            .ok_or_else(|| {
                fault(
                    ErrorCode::Invalid,
                    "the archive has neither index.json nor manifest.json",
                )
            })?;
        let mut loaded = Vec::new();
        for image in listed.as_array().into_iter().flatten() {
            let config_name = image
                .get("Config")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let config = match (small.get(config_name), stored.get(config_name)) {
                (Some(bytes), _) => self.blobs().put(bytes).map_err(host)?,
                (None, Some(digest)) => digest.clone(),
                _ => {
                    return Err(fault(
                        ErrorCode::Invalid,
                        format!("the archive lacks {config_name}"),
                    ));
                }
            };
            let digest = self.legacy_manifest(image, &config, stored)?;
            let tags: Vec<String> = image
                .get("RepoTags")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let first = tags
                .first()
                .cloned()
                .unwrap_or_else(|| format!("{}@{digest}", crate::state::LOADED));
            self.adopt_written(held, &first, &digest, (None, "loaded"))?;
            for other in tags.iter().skip(1) {
                self.tag(&first, other)?;
            }
            loaded.extend(if tags.is_empty() { vec![first] } else { tags });
        }
        Ok(loaded)
    }

    /// A manifest for an image of the older layout, made here from its config and its layer files, and stored.
    fn legacy_manifest(
        &self,
        image: &Value,
        config: &Digest,
        stored: &BTreeMap<String, Digest>,
    ) -> Result<Digest, Fault> {
        let mut layers = Vec::new();
        for layer in image
            .get("Layers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let digest = stored
                .get(layer)
                .ok_or_else(|| fault(ErrorCode::Invalid, format!("the archive lacks {layer}")))?;
            let mut magic = [0u8; 2];
            let read = self
                .blobs()
                .open_blob(digest)
                .ok()
                .and_then(|f| doze_fs::fs::FsFile::read_at(&f, &mut magic, 0).ok());
            let gz = read == Some(2) && magic == [0x1f, 0x8b];
            let kind = if gz {
                "application/vnd.oci.image.layer.v1.tar+gzip"
            } else {
                "application/vnd.oci.image.layer.v1.tar"
            };
            layers.push(json!({ "mediaType": kind, "digest": digest.to_string(), "size": self.blob_size(digest).unwrap_or(0) }));
        }
        let config = json!({ "mediaType": "application/vnd.oci.image.config.v1+json", "digest": config.to_string(), "size": self.blob_size(config).unwrap_or(0) });
        let manifest = json!({ "schemaVersion": 2, "mediaType": doze_oci::OCI_MANIFEST, "config": config, "layers": layers }).to_string();
        self.blobs().put(manifest.as_bytes()).map_err(host)
    }
}
