//! The Docker Engine API, as far as it can be written down without a socket or an engine.
//!
//! Doze Containers will serve real `docker`, `docker compose`, buildx and Testcontainers clients over a unix socket.
//! This crate is the wire contract of that server and nothing else: every function is a pure function of bytes, so
//! a later crate plugs these pieces into a server and an engine. What real clients send is in
//! `tests/fixtures/s2-requests.jsonl`; `NOTES.md` in this crate lists what was written from memory of
//! Docker's behaviour and not checked against a real daemon.
//!
//! - [`route`]: `(method, request target)` to a typed [`Route`], with the `/v1.NN` prefix, path parameters and
//!   query parameters decoded, and [`ENDPOINTS`], the table of what can be answered while the engine sleeps, what
//!   hijacks the connection and what streams.
//! - [`ApiVersion`] and [`Supported`]: version negotiation and Docker's answer to a client too new or too old.
//! - [`stream`]: the 8-byte multiplexed frames of attach, exec and logs; JSON-lines progress; chunked transfer encoding.
//! - [`events`]: the events message and the filter that decides who sees it.
//! - [`body`]: request and response bodies, tolerant on input and exact on output field names.
//! - [`parse`]: ports, binds, mounts, restart policies, signals, durations, names, id prefixes, detach keys, timestamps.
//! - [`ApiError`]: Docker's status codes and its `{"message": "..."}` body.

pub mod body;
mod error;
pub mod events;
mod filters;
pub mod parse;
mod query;
pub mod route;
pub mod stream;
mod version;

pub use error::{ApiError, ErrorBody};
pub use filters::Filters;
pub use query::{MAX_TARGET_BYTES, Query, percent_decode};
pub use route::{
    Answer, ENDPOINTS, Endpoint, EndpointInfo, Method, Request, Route, RouteError, Upgrade,
};
pub use version::{ApiVersion, Supported};

/// Every option of a container and what the engine makes of it, a row each (`spec/host-options.tsv`): what the engine's
/// tests hold it to, and the coverage page is made from.
pub const HOST_OPTIONS: &str = include_str!("../spec/host-options.tsv");
