//! From a path to the endpoint it names.
//!
//! A repository name has slashes in it, so the endpoint is found from the right: the last `/blobs/`, `/manifests/`,
//! `/tags/` or `/referrers/` in the path ends the name. `/v2/a/blobs/b/manifests/latest` is the manifest `latest` of
//! the repository `a/blobs/b`.

use crate::error::{ApiError, ErrorCode, clip};

/// An endpoint of the API, with the repository name already checked against the grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Route {
    /// `/v2/`.
    Base,
    /// `/v2/_catalog`.
    Catalog,
    /// `/v2/<name>/blobs/<digest>`.
    Blob { name: String, digest: String },
    /// `/v2/<name>/blobs/uploads/`.
    UploadStart { name: String },
    /// `/v2/<name>/blobs/uploads/<id>`.
    Upload { name: String, id: String },
    /// `/v2/<name>/manifests/<tag or digest>`.
    Manifest { name: String, reference: String },
    /// `/v2/<name>/tags/list`.
    Tags { name: String },
    /// `/v2/<name>/referrers/<digest>`.
    Referrers { name: String, digest: String },
}

const MARKERS: [&str; 4] = ["/blobs/", "/manifests/", "/tags/", "/referrers/"];

/// Finds the endpoint of a percent-decoded path.
pub(crate) fn route(path: &str) -> Result<Route, ApiError> {
    let rest = match path.strip_prefix("/v2") {
        Some("" | "/") => return Ok(Route::Base),
        Some(rest) => rest.strip_prefix('/').ok_or_else(ApiError::not_found)?,
        None => return Err(ApiError::not_found()),
    };
    if rest == "_catalog" {
        return Ok(Route::Catalog);
    }
    let (at, marker) = MARKERS
        .iter()
        .filter_map(|m| rest.rfind(m).map(|at| (at, *m)))
        .max_by_key(|(at, _)| *at)
        .ok_or_else(ApiError::not_found)?;
    let name = rest.get(..at).unwrap_or_default();
    let tail = rest.get(at + marker.len()..).unwrap_or_default();
    if !doze_oci::Reference::is_valid_repository(name) {
        return Err(
            ApiError::new(400, ErrorCode::NameInvalid, "invalid repository name")
                .detail(serde_json::json!({"name": clip(name)})),
        );
    }
    let name = name.to_owned();
    endpoint(name, marker, tail).ok_or_else(ApiError::not_found)
}

fn endpoint(name: String, marker: &str, tail: &str) -> Option<Route> {
    let one = |tail: &str| (!tail.is_empty() && !tail.contains('/')).then(|| tail.to_owned());
    match marker {
        "/blobs/" => match tail.strip_prefix("uploads") {
            Some("" | "/") => Some(Route::UploadStart { name }),
            Some(id) if id.starts_with('/') => {
                one(id.get(1..)?).map(|id| Route::Upload { name, id })
            }
            _ => one(tail).map(|digest| Route::Blob { name, digest }),
        },
        "/manifests/" => one(tail).map(|reference| Route::Manifest { name, reference }),
        "/tags/" => (tail == "list").then_some(Route::Tags { name }),
        "/referrers/" => one(tail).map(|digest| Route::Referrers { name, digest }),
        _ => None,
    }
}

/// Undoes percent-encoding. `None` if a `%` is not followed by two hex digits or the result is not UTF-8.
pub(crate) fn percent_decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            out.push(u8::try_from(hi * 16 + lo).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

/// Percent-encodes what would end or split a query value.
pub(crate) fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b':') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The parameters of a query string. A pair that does not decode is left out.
#[derive(Debug, Default)]
pub(crate) struct Query {
    pairs: Vec<(String, String)>,
}

impl Query {
    pub(crate) fn parse(raw: &str) -> Self {
        let pairs = raw
            .split('&')
            .filter(|pair| !pair.is_empty())
            .filter_map(|pair| {
                let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                Some((percent_decode(key)?, percent_decode(value)?))
            })
            .collect();
        Self { pairs }
    }

    /// The first value of `key`.
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(path: &str) -> Route {
        route(path).unwrap()
    }

    #[test]
    fn finds_every_endpoint() {
        let name = || "org/app".to_owned();
        assert_eq!(ok("/v2"), Route::Base);
        assert_eq!(ok("/v2/"), Route::Base);
        assert_eq!(ok("/v2/_catalog"), Route::Catalog);
        assert_eq!(
            ok("/v2/org/app/blobs/sha256:ab"),
            Route::Blob {
                name: name(),
                digest: "sha256:ab".into()
            }
        );
        assert_eq!(
            ok("/v2/org/app/blobs/uploads/"),
            Route::UploadStart { name: name() }
        );
        assert_eq!(
            ok("/v2/org/app/blobs/uploads"),
            Route::UploadStart { name: name() }
        );
        assert_eq!(
            ok("/v2/org/app/blobs/uploads/abc"),
            Route::Upload {
                name: name(),
                id: "abc".into()
            }
        );
        assert_eq!(
            ok("/v2/org/app/manifests/v1"),
            Route::Manifest {
                name: name(),
                reference: "v1".into()
            }
        );
        assert_eq!(ok("/v2/org/app/tags/list"), Route::Tags { name: name() });
        assert_eq!(
            ok("/v2/org/app/referrers/sha256:ab"),
            Route::Referrers {
                name: name(),
                digest: "sha256:ab".into()
            }
        );
    }

    #[test]
    fn the_last_marker_ends_the_name() {
        assert_eq!(
            ok("/v2/a/blobs/b/manifests/latest"),
            Route::Manifest {
                name: "a/blobs/b".into(),
                reference: "latest".into()
            }
        );
        assert_eq!(
            ok("/v2/x/tags/list/tags/list"),
            Route::Tags {
                name: "x/tags/list".into()
            }
        );
        assert_eq!(
            ok("/v2/a/manifests/b/blobs/uploads/"),
            Route::UploadStart {
                name: "a/manifests/b".into()
            }
        );
    }

    #[test]
    fn refuses_what_is_not_an_endpoint() {
        for path in [
            "",
            "/",
            "/v1/",
            "/v2x",
            "/v2/a",
            "/v2/a/tags/all",
            "/v2/a/manifests/",
            "/v2/a/blobs/x/y",
            "/v2/a/blobs/uploads/x/y",
        ] {
            assert!(route(path).is_err(), "{path}");
        }
        for path in [
            "/v2/A/tags/list",
            "/v2//tags/list",
            "/v2/a..b/manifests/x",
            "/v2/../blobs/x",
        ] {
            let response = route(path)
                .unwrap_err()
                .into_response::<doze_fs::sim::SimFile>();
            assert_eq!(response.status, 400, "{path}");
        }
    }

    #[test]
    fn percent_coding_round_trips() {
        assert_eq!(percent_decode("sha256%3Aab").unwrap(), "sha256:ab");
        assert_eq!(percent_decode("a+b").unwrap(), "a+b");
        assert!(percent_decode("%").is_none());
        assert!(percent_decode("%zz").is_none());
        assert!(percent_decode("%ff").is_none());
        let odd = "application/vnd.x+json; a=b&c";
        assert_eq!(percent_decode(&percent_encode(odd)).unwrap(), odd);
        let query = Query::parse("n=5&last=a%2Fb&&bad=%zz&flag");
        assert_eq!(
            (query.get("n"), query.get("last")),
            (Some("5"), Some("a/b"))
        );
        assert_eq!((query.get("bad"), query.get("flag")), (None, Some("")));
    }
}
