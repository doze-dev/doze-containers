//! JSON-lines progress: what `docker pull`, `push`, `load` and the legacy `build` read while the work goes on.
//!
//! Each line is one JSON object. The HTTP status is already 200 when the first line goes out, so a failure
//! later can only be said in the stream, as a line with `error` and `errorDetail`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The longest line [`LineDecoder::new`] reads: 1 MiB.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// How far one layer is: the numbers behind a progress bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProgressDetail {
    /// Bytes done.
    #[serde(skip_serializing_if = "is_zero")]
    pub current: i64,
    /// Bytes in all; zero when unknown.
    #[serde(skip_serializing_if = "is_zero")]
    pub total: i64,
}

/// The failure a stream ends with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ErrorDetail {
    /// A numeric code; rarely set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<i64>,
    /// The words.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
}

/// One line of a progress stream. Empty fields are left out, as Docker leaves them out.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProgressMessage {
    /// Build output: raw text to print.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stream: String,
    /// What is happening: `Pulling fs layer`, `Downloading`, `Pull complete`, `Status: Downloaded newer image for ...`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub status: String,
    /// The numbers of a layer's progress; `{}` on a status line about a layer.
    #[serde(rename = "progressDetail", skip_serializing_if = "Option::is_none")]
    pub progress_detail: Option<ProgressDetail>,
    /// A drawn progress bar, for clients that print it as it is. Deprecated in Docker; old clients show it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub progress: String,
    /// Which layer or item the line is about (a short digest, a tag).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// The failure, as a string, for older clients.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// The failure.
    #[serde(rename = "errorDetail", skip_serializing_if = "Option::is_none")]
    pub error_detail: Option<ErrorDetail>,
    /// A result object: the image id after a build (`{"ID":"sha256:..."}`), the digest after a push.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aux: Option<Value>,
}

impl ProgressMessage {
    /// A status line about the whole operation.
    #[must_use]
    pub fn status(status: &str) -> Self {
        Self {
            status: status.to_owned(),
            ..Self::default()
        }
    }

    /// A status line about one layer, with no numbers (`Pulling fs layer`, `Pull complete`).
    #[must_use]
    pub fn layer_status(id: &str, status: &str) -> Self {
        Self {
            status: status.to_owned(),
            id: id.to_owned(),
            progress_detail: Some(ProgressDetail::default()),
            ..Self::default()
        }
    }

    /// A progress line about one layer (`Downloading`, `Extracting`).
    #[must_use]
    pub fn layer_progress(id: &str, status: &str, current: i64, total: i64) -> Self {
        Self {
            status: status.to_owned(),
            id: id.to_owned(),
            progress_detail: Some(ProgressDetail { current, total }),
            ..Self::default()
        }
    }

    /// A line of build output.
    #[must_use]
    pub fn stream(text: &str) -> Self {
        Self {
            stream: text.to_owned(),
            ..Self::default()
        }
    }

    /// The line that ends a failed operation. It carries the message twice, as Docker does.
    #[must_use]
    pub fn error(message: &str) -> Self {
        Self {
            error: message.to_owned(),
            error_detail: Some(ErrorDetail {
                code: None,
                message: message.to_owned(),
            }),
            ..Self::default()
        }
    }

    /// A result object.
    #[must_use]
    pub fn aux(value: Value) -> Self {
        Self {
            aux: Some(value),
            ..Self::default()
        }
    }

    /// Whether this line reports a failure.
    #[must_use]
    pub fn is_error(&self) -> bool {
        !self.error.is_empty() || self.error_detail.is_some()
    }

    /// The line on the wire: one JSON object and CR LF, with no line break inside it.
    #[must_use]
    pub fn to_line(&self) -> Vec<u8> {
        // Strings, numbers and a JSON value always serialise; the fallback keeps this free of panics.
        let mut line = serde_json::to_vec(self).unwrap_or_else(|_| b"{}".to_vec());
        line.extend_from_slice(b"\r\n");
        line
    }

    /// Reads one line, with or without its line ending.
    ///
    /// # Errors
    /// When the line is not a JSON object of this shape.
    pub fn parse_line(line: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(line)
    }
}

/// A line is longer than the decoder's bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("line is over the limit of {max} bytes")]
pub struct LineTooLong {
    /// The bound.
    pub max: usize,
}

/// Cuts a byte stream into lines, from input cut at any byte. Blank lines are skipped; line endings are removed.
#[derive(Debug)]
pub struct LineDecoder {
    max: usize,
    line: Vec<u8>,
}

impl Default for LineDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl LineDecoder {
    /// A decoder that refuses lines over [`MAX_LINE_BYTES`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_line(MAX_LINE_BYTES)
    }

    /// A decoder that refuses lines over `max` bytes.
    #[must_use]
    pub fn with_max_line(max: usize) -> Self {
        Self {
            max,
            line: Vec::new(),
        }
    }

    /// Takes the next piece of input and appends every line it completes to `out`.
    ///
    /// # Errors
    /// [`LineTooLong`]; after it the decoder must not be used again.
    pub fn push(&mut self, input: &[u8], out: &mut Vec<Vec<u8>>) -> Result<(), LineTooLong> {
        for piece in input.split_inclusive(|b| *b == b'\n') {
            let (body, ended) = match piece.split_last() {
                Some((b'\n', body)) => (body, true),
                _ => (piece, false),
            };
            if self.line.len() + body.len() > self.max {
                return Err(LineTooLong { max: self.max });
            }
            self.line.extend_from_slice(body);
            if ended {
                self.flush(out);
            }
        }
        Ok(())
    }

    fn flush(&mut self, out: &mut Vec<Vec<u8>>) {
        let mut line = std::mem::take(&mut self.line);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if !line.is_empty() {
            out.push(line);
        }
    }

    /// Call when the stream ends: a last line without a line ending still counts.
    pub fn finish(&mut self, out: &mut Vec<Vec<u8>>) {
        self.flush(out);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn text(m: &ProgressMessage) -> String {
        String::from_utf8(m.to_line()).unwrap()
    }

    #[test]
    fn lines_as_docker_writes_them() {
        assert_eq!(
            text(&ProgressMessage::status("Pulling from library/alpine")),
            "{\"status\":\"Pulling from library/alpine\"}\r\n"
        );
        assert_eq!(
            text(&ProgressMessage::layer_status(
                "9824c27679d3",
                "Pulling fs layer"
            )),
            "{\"status\":\"Pulling fs layer\",\"progressDetail\":{},\"id\":\"9824c27679d3\"}\r\n"
        );
        assert_eq!(
            text(&ProgressMessage::layer_progress(
                "9824c27679d3",
                "Downloading",
                1024,
                4096
            )),
            "{\"status\":\"Downloading\",\"progressDetail\":{\"current\":1024,\"total\":4096},\"id\":\"9824c27679d3\"}\r\n"
        );
        assert_eq!(
            text(&ProgressMessage::error("pull access denied")),
            "{\"error\":\"pull access denied\",\"errorDetail\":{\"message\":\"pull access denied\"}}\r\n"
        );
        assert_eq!(
            text(&ProgressMessage::stream("Step 1/2 : FROM alpine\n")),
            "{\"stream\":\"Step 1/2 : FROM alpine\\n\"}\r\n"
        );
        assert_eq!(
            text(&ProgressMessage::aux(json!({"ID": "sha256:abc"}))),
            "{\"aux\":{\"ID\":\"sha256:abc\"}}\r\n"
        );
    }

    #[test]
    fn one_object_per_line_whatever_the_text() {
        let m = ProgressMessage::stream("a\r\nb\n\u{2028}c");
        let line = m.to_line();
        assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
        assert_eq!(ProgressMessage::parse_line(&line).unwrap(), m);
    }

    #[test]
    fn reads_what_real_daemons_send() {
        let m = ProgressMessage::parse_line(
            br#"{"status":"Downloading","progressDetail":{"current":527,"total":3419706},"progress":"[>  ]     527B/3.42MB","id":"9824c27679d3","extra":1}"#,
        )
        .unwrap();
        assert_eq!(
            m.progress_detail,
            Some(ProgressDetail {
                current: 527,
                total: 3_419_706
            })
        );
        assert_eq!(m.id, "9824c27679d3");
        assert!(!m.is_error());
        let e = ProgressMessage::parse_line(
            br#"{"errorDetail":{"code":1,"message":"boom"},"error":"boom"}"#,
        )
        .unwrap();
        assert!(e.is_error());
        assert_eq!(e.error_detail.unwrap().code, Some(1));
        assert!(ProgressMessage::parse_line(b"not json").is_err());
    }

    #[test]
    fn cuts_lines() {
        let mut d = LineDecoder::with_max_line(8);
        let mut out = Vec::new();
        d.push(b"ab\r\n\r\n\ncd", &mut out).unwrap();
        d.push(b"ef\nlast", &mut out).unwrap();
        d.finish(&mut out);
        assert_eq!(out, [&b"ab"[..], b"cdef", b"last"]);
        assert_eq!(d.push(b"123456789", &mut out), Err(LineTooLong { max: 8 }));
    }
}
