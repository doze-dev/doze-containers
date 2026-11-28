//! The byte formats of streaming answers and uploads.
//!
//! - [`mux`]: the 8-byte frames that carry stdout and stderr on one connection when there is no TTY.
//! - [`progress`]: one JSON object per line, for pull, push, load and the legacy build.
//! - [`chunked`]: HTTP chunked transfer encoding, which clients use to upload a build context or `docker load`.
//!
//! Every decoder here takes its input in pieces cut anywhere, and none holds more than its stated bound.

pub mod chunked;
pub mod mux;
pub mod progress;

pub use chunked::{ChunkedDecoder, ChunkedError, encode_chunk, encode_last_chunk};
pub use mux::{
    DEFAULT_MAX_FRAME, Frame, FrameDecoder, HEADER_LEN, MuxError, StreamKind, encode_frame,
};
pub use progress::{
    ErrorDetail, LineDecoder, LineTooLong, MAX_LINE_BYTES, ProgressDetail, ProgressMessage,
};
