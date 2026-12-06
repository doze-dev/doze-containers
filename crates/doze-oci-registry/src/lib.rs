//! The server side of the OCI Distribution API (what `docker push`, `docker pull`, containerd, skopeo and crane talk
//! to), as pure request handling over a content store.
//!
//! There is no socket and no async runtime here. A transport turns bytes into a [`Request`], calls
//! [`Registry::handle`], and writes the [`Response`] back; a blob's body is streamed both ways and is never held in
//! memory. Everything on disk goes through `doze_fs`'s file seam, so the whole registry runs on the simulated disk,
//! power cuts included.
//!
//! - [`Registry`]: opens a directory and answers requests. [`Config`] holds its limits and [`Clock`] its time.
//! - [`Request`], [`Response`], [`Headers`], [`Method`], [`Body`], [`BlobReader`]: the transport-free shapes.
//! - [`ErrorCode`]: the codes of the spec's error document.
//! - [`GcReport`]: what [`Registry::collect_garbage`] freed.
//!
//! The endpoints: `/v2/`, blobs (`HEAD`, `GET` with `Range`, `DELETE`), blob uploads (whole, chunked and resumable,
//! mounted from another repository), manifests (`PUT`, `GET`, `HEAD`, `DELETE` by tag or digest), `tags/list`,
//! `_catalog` and `referrers`. What is on disk and why it survives a power cut is in the `layout` and `session`
//! modules' notes; what garbage collection keeps is in `gc`'s. `NOTES.md` lists what was decided without a spec to
//! lean on and what has not been checked against a real client.

mod blobs;
mod doc;
mod error;
mod finish;
mod gc;
mod http;
mod layout;
mod listing;
mod manifests;
mod range;
mod registry;
mod route;
mod session;
#[cfg(feature = "test-auth")]
pub mod testauth;
mod uploads;

pub use error::{Error, ErrorCode};
pub use gc::GcReport;
pub use http::{BlobReader, Body, Headers, Method, Request, Response};
pub use registry::{Clock, Config, Registry, SystemClock};
