//! One blob of a push: asked after, mounted, or uploaded whole or in chunks.

use std::io::Read;

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_oci::{Digest, HttpResponse};

use super::super::convert::FromStart;
use super::super::{Engine, fault, host};
use super::{Push, PushEvent, refused};
use crate::remote::{Body, Reopen, origin};

/// The bytes `from..from + len` of a blob of the store.
struct Part<'a, F: Fs> {
    engine: &'a Engine<F>,
    blob: &'a Digest,
    from: u64,
    len: u64,
}

impl<F: Fs> Reopen for Part<'_, F> {
    fn open(&self) -> std::io::Result<Box<dyn Read + '_>> {
        let file = self
            .engine
            .blobs()
            .open_blob(self.blob)
            .map_err(std::io::Error::other)?;
        let whole = FromStart {
            file,
            at: self.from,
        };
        Ok(Box::new(whole.take(self.len)))
    }
}

/// Where an upload goes on, from a response's `Location`: absolute, or a path of the registry.
fn location(push: &Push<'_>, response: &HttpResponse, what: &str) -> Result<String, Fault> {
    let said = response.header("location").ok_or_else(|| {
        fault(
            ErrorCode::Registry,
            format!("the registry began {what} and did not say where it goes on"),
        )
    })?;
    Ok(
        if said.starts_with("http://") || said.starts_with("https://") {
            said.to_owned()
        } else {
            format!("{}{said}", push.session.origin())
        },
    )
}

/// `url` with one more query parameter.
fn with(url: &str, pair: &str) -> String {
    format!("{url}{}{pair}", if url.contains('?') { '&' } else { '?' })
}

impl<F: Fs> Engine<F> {
    /// One blob: asked after, then mounted from where the registry has it, then sent.
    pub(super) fn push_blob(&self, push: &Push<'_>, blob: &Digest) -> Result<PushEvent, Fault> {
        let asked = push.send("HEAD", &format!("{}/blobs/{blob}", push.base), &[], None)?;
        if asked.status == 200 {
            return Ok(PushEvent::Exists(blob.clone()));
        }
        let uploads = format!("{}/blobs/uploads/", push.base);
        let mut begun = None;
        for from in &push.elsewhere {
            let mount = with(
                &with(&uploads, &format!("mount={blob}")),
                &format!("from={from}"),
            );
            // a login that may not read the other repository cannot mount from it: the blob is sent instead
            let Ok(response) = push.session.send("POST", &mount, &[], None) else {
                let _ = push.session.refusal();
                continue;
            };
            match response.status {
                201 => return Ok(PushEvent::Mounted(blob.clone(), from.clone())),
                // not mounted, and an upload was begun in its place
                202 => {
                    begun = Some(response);
                    break;
                }
                _ => {}
            }
        }
        let mut begun = match begun {
            Some(response) => response,
            None => push.send("POST", &uploads, &[], None)?,
        };
        if begun.status != 202 {
            return Err(refused("an upload", &mut begun));
        }
        let at = location(push, &begun, "an upload")?;
        let least = begun
            .header("oci-chunk-min-length")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let len = self.blobs().size(blob).map_err(host)?.unwrap_or(0);
        match self.config.push_chunk_bytes {
            Some(chunk) if len > chunk.max(least) => {
                self.push_chunks(push, blob, at, len, chunk.max(least))?;
            }
            _ => self.push_whole(push, blob, &at, len)?,
        }
        Ok(PushEvent::Pushed(blob.clone()))
    }

    /// The whole blob in one `PUT`.
    fn push_whole(&self, push: &Push<'_>, blob: &Digest, at: &str, len: u64) -> Result<(), Fault> {
        let open = Part {
            engine: self,
            blob,
            from: 0,
            len,
        };
        let mut response = push.send(
            "PUT",
            &with(at, &format!("digest={blob}")),
            &[(
                "Content-Type".to_owned(),
                "application/octet-stream".to_owned(),
            )],
            Some(Body::Source(&open, len)),
        )?;
        if response.status != 201 {
            return Err(refused("a blob", &mut response));
        }
        Ok(())
    }

    /// The blob in `PATCH`es of `chunk` bytes, each to where the one before said, and a closing `PUT`.
    fn push_chunks(
        &self,
        push: &Push<'_>,
        blob: &Digest,
        mut at: String,
        len: u64,
        chunk: u64,
    ) -> Result<(), Fault> {
        let mut from = 0;
        while from < len {
            let size = chunk.min(len - from);
            let open = Part {
                engine: self,
                blob,
                from,
                len: size,
            };
            let headers = [
                (
                    "Content-Type".to_owned(),
                    "application/octet-stream".to_owned(),
                ),
                (
                    "Content-Range".to_owned(),
                    format!("{from}-{}", from + size - 1),
                ),
            ];
            let mut response =
                push.send("PATCH", &at, &headers, Some(Body::Source(&open, size)))?;
            if response.status != 202 {
                return Err(refused("a part of a blob", &mut response));
            }
            at = location(push, &response, "a part of a blob")?;
            from += size;
        }
        // only the registry's own origin is asked to close what it began
        if origin(&at) != push.session.origin() {
            return Err(fault(
                ErrorCode::Registry,
                "the registry sent an upload to another host; the engine does not follow it there",
            ));
        }
        let mut response = push.send("PUT", &with(&at, &format!("digest={blob}")), &[], None)?;
        if response.status != 201 {
            return Err(refused("a blob", &mut response));
        }
        Ok(())
    }
}
