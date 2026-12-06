//! Errors: the ones a client is told about, in the distribution spec's JSON, and the ones opening the registry can hit.

use std::io;

use doze_fs::fs::FsFile;
use serde_json::{Value, json};

use crate::http::Response;

/// What can go wrong outside of answering a request: opening the registry, collecting garbage, making a repository.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A repository name does not follow the distribution grammar.
    #[error("not a valid repository name: {0:?}")]
    BadName(String),
    /// The blob store refused.
    #[error(transparent)]
    Store(#[from] doze_oci::Error),
    /// The disk refused.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// The error codes of the distribution spec, and the three more that registries use beside them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// The blob is not in this repository.
    BlobUnknown,
    /// The upload was not valid (a bad chunk, a failed body).
    BlobUploadInvalid,
    /// There is no such upload session.
    BlobUploadUnknown,
    /// A digest is malformed or does not match the content.
    DigestInvalid,
    /// A manifest names a blob or a manifest this repository does not hold.
    ManifestBlobUnknown,
    /// A manifest did not pass validation.
    ManifestInvalid,
    /// There is no such manifest in this repository.
    ManifestUnknown,
    /// A repository name is not valid.
    NameInvalid,
    /// There is no such repository.
    NameUnknown,
    /// A length does not match the content, or the content is over a limit.
    SizeInvalid,
    /// The operation is not supported.
    Unsupported,
    /// A requested or sent range is out of order or out of bounds.
    RangeInvalid,
    /// Too many upload sessions are open.
    TooManyRequests,
    /// The `n` of a paged list is not a number.
    PaginationNumberInvalid,
    /// Anything else, the disk refusing among them.
    Unknown,
}

impl ErrorCode {
    /// The code as it is written in the error document.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BlobUnknown => "BLOB_UNKNOWN",
            Self::BlobUploadInvalid => "BLOB_UPLOAD_INVALID",
            Self::BlobUploadUnknown => "BLOB_UPLOAD_UNKNOWN",
            Self::DigestInvalid => "DIGEST_INVALID",
            Self::ManifestBlobUnknown => "MANIFEST_BLOB_UNKNOWN",
            Self::ManifestInvalid => "MANIFEST_INVALID",
            Self::ManifestUnknown => "MANIFEST_UNKNOWN",
            Self::NameInvalid => "NAME_INVALID",
            Self::NameUnknown => "NAME_UNKNOWN",
            Self::SizeInvalid => "SIZE_INVALID",
            Self::Unsupported => "UNSUPPORTED",
            Self::RangeInvalid => "RANGE_INVALID",
            Self::TooManyRequests => "TOOMANYREQUESTS",
            Self::PaginationNumberInvalid => "PAGINATION_NUMBER_INVALID",
            Self::Unknown => "UNKNOWN",
        }
    }
}

/// A refusal on its way to becoming a response.
#[derive(Debug)]
pub(crate) struct ApiError {
    status: u16,
    code: ErrorCode,
    message: String,
    /// Boxed so the error stays small whatever `serde_json` features the build unifies: with `preserve_order`
    /// (turned on by another crate in a workspace build) a `Value` alone makes every `Result` carrying this past
    /// clippy's `result_large_err` line.
    detail: Box<Value>,
    headers: Vec<(&'static str, String)>,
}

impl ApiError {
    pub(crate) fn new(status: u16, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            detail: Box::new(Value::Null),
            headers: Vec::new(),
        }
    }

    /// The same refusal with a `detail` for the client to read.
    pub(crate) fn detail(mut self, detail: Value) -> Self {
        self.detail = Box::new(detail);
        self
    }

    /// The same refusal with one more header on its response.
    pub(crate) fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// The response: `{"errors":[{"code","message","detail"}]}`.
    pub(crate) fn into_response<F: FsFile>(self) -> Response<F> {
        let body = json!({"errors": [{
            "code": self.code.as_str(),
            "message": self.message,
            "detail": *self.detail,
        }]});
        let mut response = Response::json(self.status, &body);
        for (name, value) in self.headers {
            response.headers.push(name, value);
        }
        response
    }

    pub(crate) fn blob_unknown(digest: &str) -> Self {
        Self::new(404, ErrorCode::BlobUnknown, "blob unknown to registry")
            .detail(json!({"digest": clip(digest)}))
    }

    pub(crate) fn digest_invalid(why: impl Into<String>) -> Self {
        Self::new(400, ErrorCode::DigestInvalid, why)
    }

    pub(crate) fn manifest_unknown(reference: &str) -> Self {
        Self::new(
            404,
            ErrorCode::ManifestUnknown,
            "manifest unknown to registry",
        )
        .detail(json!({"reference": clip(reference)}))
    }

    pub(crate) fn manifest_invalid(why: impl Into<String>) -> Self {
        Self::new(400, ErrorCode::ManifestInvalid, why)
    }

    pub(crate) fn name_unknown(name: &str) -> Self {
        Self::new(
            404,
            ErrorCode::NameUnknown,
            "repository name not known to registry",
        )
        .detail(json!({"name": clip(name)}))
    }

    pub(crate) fn upload_unknown() -> Self {
        Self::new(
            404,
            ErrorCode::BlobUploadUnknown,
            "blob upload unknown to registry",
        )
    }

    pub(crate) fn too_large(what: &str, max: u64) -> Self {
        Self::new(
            413,
            ErrorCode::SizeInvalid,
            format!("{what} is larger than the limit of {max} bytes"),
        )
    }

    pub(crate) fn not_found() -> Self {
        Self::new(404, ErrorCode::Unsupported, "no such endpoint")
    }
}

/// The start of a string a client sent, short enough to send back.
pub(crate) fn clip(text: &str) -> String {
    text.chars().take(200).collect()
}

impl From<io::Error> for ApiError {
    fn from(e: io::Error) -> Self {
        Self::new(
            500,
            ErrorCode::Unknown,
            format!("the registry's disk refused: {e}"),
        )
    }
}

impl From<doze_oci::Error> for ApiError {
    fn from(e: doze_oci::Error) -> Self {
        Self::new(
            500,
            ErrorCode::Unknown,
            format!("the registry's store refused: {e}"),
        )
    }
}
