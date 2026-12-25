//! A layer two pulls want at once is fetched once: this stands between a pull and its registry, and has the second
//! wait for the first and then read the layer from the store.
//!
//! Only between pulls from one registry: a pull from a registry that answers does not wait for one that may not.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use doze_fs::fs::Fs;
use doze_oci::{
    BlobStore, Descriptor, Digest, Error, HttpRequest, HttpResponse, ImageManifest, LayerTap,
    TapSink, Transport,
};

use super::once::{Claim, Once, Stopped};
use crate::engine::convert::{FromStart, Streams};
use crate::remote::origin;

#[derive(Default)]
struct Layers {
    /// The image's layers and their sizes, once its manifest is known.
    all: BTreeMap<String, u64>,
    /// Those this pull is fetching.
    claims: BTreeMap<String, Claim>,
    /// Those another pull fetched meanwhile: they are read from the store, and another converted them.
    stored: BTreeSet<String>,
}

/// One pull's way to its registry.
pub(super) struct Shared<'a, T, F: Fs> {
    via: &'a T,
    blobs: &'a BlobStore<F>,
    downloads: &'a Arc<Once>,
    owner: &'a Stopped,
    streams: &'a Streams<F>,
    layers: Mutex<Layers>,
}

impl<'a, T, F: Fs> Shared<'a, T, F> {
    pub(super) fn new(
        via: &'a T,
        blobs: &'a BlobStore<F>,
        (downloads, owner): (&'a Arc<Once>, &'a Stopped),
        streams: &'a Streams<F>,
    ) -> Self {
        Self {
            via,
            blobs,
            downloads,
            owner,
            streams,
            layers: Mutex::default(),
        }
    }

    fn layers(&self) -> MutexGuard<'_, Layers> {
        self.layers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The layer a URL asks for, and its size.
    fn layer_of(&self, url: &str) -> Option<(Digest, u64)> {
        let (_, digest) = url.rsplit_once("/blobs/")?;
        let size = *self.layers().all.get(digest)?;
        Some((digest.parse().ok()?, size))
    }
}

impl<T: Transport, F: Fs> Transport for Shared<'_, T, F> {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        let Some((digest, size)) = self.layer_of(&request.url) else {
            return self.via.send(request);
        };
        let name = digest.to_string();
        // Another try at a layer that is this pull's already.
        if !self.layers().claims.contains_key(&name) {
            let what = format!("{}/{name}", origin(&request.url));
            let Some(claim) = self.downloads.claim(&what, self.owner) else {
                return Err(Error::Transport("the pull was ended".to_owned()));
            };
            if self.blobs.size(&digest)? == Some(size) {
                let file = self.blobs.open_blob(&digest)?;
                self.layers().stored.insert(name);
                return Ok(HttpResponse {
                    status: 200,
                    headers: vec![("Content-Length".to_owned(), size.to_string())],
                    body: Box::new(FromStart { file, at: 0 }),
                });
            }
            self.layers().claims.insert(name, claim);
        }
        self.via.send(request)
    }
}

/// A layer's bytes on their way into the store: the claim goes once the layer is there, or the attempt failed.
struct Held {
    stream: Option<Box<dyn TapSink>>,
    _claim: Option<Claim>,
}

impl TapSink for Held {
    fn write(&mut self, bytes: &[u8]) {
        if let Some(stream) = &mut self.stream {
            stream.write(bytes);
        }
    }

    fn complete(self: Box<Self>) {
        if let Some(stream) = self.stream {
            stream.complete();
        }
    }
}

impl<T: Sync, F: Fs> LayerTap for Shared<'_, T, F> {
    fn resolved(&self, manifest: &ImageManifest) {
        let sizes = manifest
            .layers
            .iter()
            .map(|l| (l.digest.to_string(), l.size));
        self.layers().all = sizes.collect();
        self.streams.resolved(manifest);
    }

    fn open(&self, layer: &Descriptor) -> Option<Box<dyn TapSink>> {
        let name = layer.digest.to_string();
        let (claim, stored) = {
            let mut layers = self.layers();
            (layers.claims.remove(&name), layers.stored.contains(&name))
        };
        let stream = (!stored).then(|| self.streams.open(layer)).flatten();
        Some(Box::new(Held {
            stream,
            _claim: claim,
        }))
    }
}
