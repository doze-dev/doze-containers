use serde::{Deserialize, Serialize};

/// What the API answers when it does not answer with success. Each variant is one of Docker's status codes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApiError {
    /// 400: the request is malformed or asks for something that cannot be (a bad name, a bad filter, a bad port).
    #[error("{0}")]
    BadRequest(String),
    /// 401: the registry refused the credentials.
    #[error("{0}")]
    Unauthorized(String),
    /// 403: the engine refuses to do this.
    #[error("{0}")]
    Forbidden(String),
    /// 404: no such container, image, volume, network, exec or page.
    #[error("{0}")]
    NotFound(String),
    /// 409: the name is taken, the container is running, the volume is in use.
    #[error("{0}")]
    Conflict(String),
    /// 304: the container is already started or already stopped. It has no body.
    #[error("not modified")]
    NotModified,
    /// 500: the engine failed.
    #[error("{0}")]
    Internal(String),
    /// 501: the call exists in Docker and this engine does not do it.
    #[error("{0}")]
    NotImplemented(String),
    /// 503: the engine cannot answer now.
    #[error("{0}")]
    Unavailable(String),
}

impl ApiError {
    /// A 400 with this message.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::BadRequest(message.into())
    }

    /// Docker's answer to a path it does not serve.
    #[must_use]
    pub fn page_not_found() -> Self {
        Self::NotFound("page not found".to_owned())
    }

    /// Docker's answer to a container id or name nobody has.
    #[must_use]
    pub fn no_such_container(name: &str) -> Self {
        Self::NotFound(format!("No such container: {name}"))
    }

    /// Docker's answer to an image nobody has.
    #[must_use]
    pub fn no_such_image(name: &str) -> Self {
        Self::NotFound(format!("No such image: {name}"))
    }

    /// Docker's answer to a create under a name another container holds.
    #[must_use]
    pub fn name_in_use(name: &str, holder_id: &str) -> Self {
        let name = name.trim_start_matches('/');
        Self::Conflict(format!(
            "Conflict. The container name \"/{name}\" is already in use by container \"{holder_id}\". You have to remove (or rename) that container to be able to reuse that name."
        ))
    }

    /// The HTTP status code.
    #[must_use]
    pub fn status(&self) -> u16 {
        match self {
            Self::BadRequest(_) => 400,
            Self::Unauthorized(_) => 401,
            Self::Forbidden(_) => 403,
            Self::NotFound(_) => 404,
            Self::Conflict(_) => 409,
            Self::NotModified => 304,
            Self::Internal(_) => 500,
            Self::NotImplemented(_) => 501,
            Self::Unavailable(_) => 503,
        }
    }

    /// The JSON body, `{"message":"..."}`. A 304 has none.
    #[must_use]
    pub fn body(&self) -> Option<Vec<u8>> {
        if matches!(self, Self::NotModified) {
            return None;
        }
        let body = ErrorBody {
            message: self.to_string(),
        };
        // A struct of one string always serialises; the fallback keeps this free of panics.
        Some(serde_json::to_vec(&body).unwrap_or_else(|_| br#"{"message":"error"}"#.to_vec()))
    }
}

/// The body of every error answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// What went wrong, in words the CLI prints after `Error response from daemon:`.
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_codes() {
        let cases = [
            (ApiError::bad_request("x"), 400),
            (ApiError::Unauthorized("x".into()), 401),
            (ApiError::Forbidden("x".into()), 403),
            (ApiError::no_such_container("web"), 404),
            (ApiError::name_in_use("web", "abc"), 409),
            (ApiError::NotModified, 304),
            (ApiError::Internal("x".into()), 500),
            (ApiError::NotImplemented("x".into()), 501),
            (ApiError::Unavailable("x".into()), 503),
        ];
        for (e, code) in cases {
            assert_eq!(e.status(), code, "{e:?}");
        }
    }

    #[test]
    fn body_shape() {
        let e = ApiError::no_such_container("web");
        assert_eq!(
            e.body().unwrap(),
            br#"{"message":"No such container: web"}"#
        );
        assert_eq!(ApiError::NotModified.body(), None);
        let quoted = ApiError::bad_request("a \"b\"\n").body().unwrap();
        let back: ErrorBody = serde_json::from_slice(&quoted).unwrap();
        assert_eq!(back.message, "a \"b\"\n");
    }

    #[test]
    fn name_conflict_text() {
        let e = ApiError::name_in_use("/web", "abc");
        assert!(e.to_string().starts_with(
            "Conflict. The container name \"/web\" is already in use by container \"abc\"."
        ));
    }
}
