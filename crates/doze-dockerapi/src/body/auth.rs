//! Registry credentials, as they ride in the `X-Registry-Auth` and `X-Registry-Config` headers.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{base64, null_default};
use crate::error::ApiError;

/// The longest credentials header read: 64 KiB.
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// The JSON inside `X-Registry-Auth`, and the body of `POST /auth`. Its field names are lower case.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthConfig {
    /// The user name.
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub username: String,
    /// The password or access token.
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub password: String,
    /// `user:password` in standard base64, the form of `~/.docker/config.json`.
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub auth: String,
    /// The registry, a host or a URL.
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub serveraddress: String,
    /// A refresh token from `docker login` against a token server; used in place of a password.
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub identitytoken: String,
    /// A bearer token to send to the registry as it is.
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub registrytoken: String,
}

impl std::fmt::Debug for AuthConfig {
    /// Never prints a secret.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthConfig")
            .field("username", &self.username)
            .field("serveraddress", &self.serveraddress)
            .field(
                "has_secret",
                &!(self.password.is_empty()
                    && self.auth.is_empty()
                    && self.identitytoken.is_empty()
                    && self.registrytoken.is_empty()),
            )
            .finish()
    }
}

/// What an [`AuthConfig`] amounts to.
#[derive(Clone, PartialEq, Eq)]
pub enum RegistryAuth {
    /// No credentials: pull as anybody.
    Anonymous,
    /// A user name and a password.
    Basic {
        /// The user name.
        username: String,
        /// The password.
        password: String,
    },
    /// A refresh token to exchange at the registry's token server.
    IdentityToken(String),
    /// A bearer token for the registry itself.
    RegistryToken(String),
}

impl std::fmt::Debug for RegistryAuth {
    /// Never prints a secret.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Anonymous => f.write_str("Anonymous"),
            Self::Basic { username, .. } => write!(f, "Basic({username:?})"),
            Self::IdentityToken(_) => f.write_str("IdentityToken"),
            Self::RegistryToken(_) => f.write_str("RegistryToken"),
        }
    }
}

impl RegistryAuth {
    /// The `Authorization` value of a user name and a password (`Basic`, RFC 7617); none for any other kind.
    #[must_use]
    pub fn basic_authorization(&self) -> Option<String> {
        match self {
            Self::Basic { username, password } => Some(format!(
                "Basic {}",
                base64::encode_standard(format!("{username}:{password}").as_bytes())
            )),
            _ => None,
        }
    }

    /// Whether these are no credentials.
    #[must_use]
    pub fn is_anonymous(&self) -> bool {
        matches!(self, Self::Anonymous)
    }
}

impl AuthConfig {
    /// Which kind of credentials these are: an identity token wins, then a registry token, then a user name
    /// with a password, then the packed `auth` field.
    #[must_use]
    pub fn credentials(&self) -> RegistryAuth {
        if !self.identitytoken.is_empty() {
            return RegistryAuth::IdentityToken(self.identitytoken.clone());
        }
        if !self.registrytoken.is_empty() {
            return RegistryAuth::RegistryToken(self.registrytoken.clone());
        }
        if !self.username.is_empty() {
            return RegistryAuth::Basic {
                username: self.username.clone(),
                password: self.password.clone(),
            };
        }
        let packed = base64::decode(&self.auth).and_then(|b| String::from_utf8(b).ok());
        match packed.as_deref().and_then(|p| p.split_once(':')) {
            Some((user, password)) if !user.is_empty() => RegistryAuth::Basic {
                username: user.to_owned(),
                password: password.to_owned(),
            },
            _ => RegistryAuth::Anonymous,
        }
    }
}

fn decode_json<T: serde::de::DeserializeOwned + Default>(
    header: &str,
    name: &str,
) -> Result<T, ApiError> {
    let bad = |why: &str| ApiError::bad_request(format!("invalid {name} header: {why}"));
    let header = header.trim();
    if header.is_empty() {
        return Ok(T::default());
    }
    if header.len() > MAX_HEADER_BYTES {
        return Err(bad("too long"));
    }
    let json = base64::decode(header).ok_or_else(|| bad("not base64"))?;
    // serde names the value it could not take, and here that value may be a password: the reason is ours
    serde_json::from_slice::<Option<T>>(&json)
        .map(Option::unwrap_or_default)
        .map_err(|_| bad("not the JSON of a login"))
}

/// Reads `X-Registry-Auth`: base64 (URL-safe, as clients send it; the standard alphabet is accepted too) of a JSON
/// [`AuthConfig`]. An absent or empty header, `{}` and `null` are no credentials.
///
/// # Errors
/// A 400 when the header is not base64 of such JSON.
pub fn decode_registry_auth(header: &str) -> Result<AuthConfig, ApiError> {
    decode_json(header, "X-Registry-Auth")
}

/// Writes an `X-Registry-Auth` value, as a client would.
#[must_use]
pub fn encode_registry_auth(auth: &AuthConfig) -> String {
    base64::encode_url(&serde_json::to_vec(auth).unwrap_or_else(|_| b"{}".to_vec()))
}

/// Reads `X-Registry-Config`, which the legacy build sends: base64 of a JSON object from registry to [`AuthConfig`].
///
/// # Errors
/// A 400 when the header is not base64 of such JSON.
pub fn decode_registry_config(header: &str) -> Result<BTreeMap<String, AuthConfig>, ApiError> {
    decode_json(header, "X-Registry-Config")
}

/// Writes an `X-Registry-Config` value, as a client would.
#[must_use]
pub fn encode_registry_config(logins: &BTreeMap<String, AuthConfig>) -> String {
    base64::encode_url(&serde_json::to_vec(logins).unwrap_or_else(|_| b"{}".to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_config_form() {
        // What `docker pull` sends after `docker login`: URL-safe base64 of the JSON.
        let header = "eyJ1c2VybmFtZSI6InUiLCJwYXNzd29yZCI6InAiLCJzZXJ2ZXJhZGRyZXNzIjoiZ2hjci5pbyJ9";
        let auth = decode_registry_auth(header).unwrap();
        assert_eq!(auth.serveraddress, "ghcr.io");
        assert_eq!(
            auth.credentials(),
            RegistryAuth::Basic {
                username: "u".into(),
                password: "p".into()
            }
        );
        assert_eq!(encode_registry_auth(&auth), header);
    }

    #[test]
    fn identity_token_form() {
        let auth = AuthConfig {
            identitytoken: "refresh-me".into(),
            serveraddress: "registry.example".into(),
            ..AuthConfig::default()
        };
        let header = encode_registry_auth(&auth);
        let back = decode_registry_auth(&header).unwrap();
        assert_eq!(back, auth);
        assert_eq!(
            back.credentials(),
            RegistryAuth::IdentityToken("refresh-me".into())
        );
        let both = AuthConfig {
            username: "<token>".into(),
            password: "x".into(),
            ..auth
        };
        assert!(matches!(both.credentials(), RegistryAuth::IdentityToken(_)));
        let bearer = AuthConfig {
            registrytoken: "t".into(),
            ..AuthConfig::default()
        };
        assert_eq!(
            bearer.credentials(),
            RegistryAuth::RegistryToken("t".into())
        );
    }

    #[test]
    fn nothing_and_packed() {
        // "", "{}" and "null".
        for header in ["", "e30=", "e30", "bnVsbA=="] {
            assert_eq!(
                decode_registry_auth(header).unwrap().credentials(),
                RegistryAuth::Anonymous,
                "{header}"
            );
        }
        // {"auth":"dTpwOnE="} is u / p:q.
        let packed = decode_registry_auth("eyJhdXRoIjoiZFRwd09uRT0ifQ==").unwrap();
        assert_eq!(
            packed.credentials(),
            RegistryAuth::Basic {
                username: "u".into(),
                password: "p:q".into()
            }
        );
        for bad in ["!!!", "bm90IGpzb24=", "WzFd"] {
            let e = decode_registry_auth(bad).unwrap_err();
            assert_eq!(e.status(), 400, "{bad}");
            assert!(e.to_string().starts_with("invalid X-Registry-Auth header"));
        }
    }

    #[test]
    fn basic_authorization_is_rfc_7617() {
        let basic = RegistryAuth::Basic {
            username: "Aladdin".into(),
            password: "open sesame".into(),
        };
        assert_eq!(
            basic.basic_authorization().as_deref(),
            Some("Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==")
        );
        assert_eq!(
            RegistryAuth::IdentityToken("t".into()).basic_authorization(),
            None
        );
        assert!(RegistryAuth::Anonymous.is_anonymous());
    }

    #[test]
    fn debug_hides_secrets() {
        let auth = AuthConfig {
            username: "u".into(),
            password: "hunter2".into(),
            ..AuthConfig::default()
        };
        assert!(!format!("{auth:?}").contains("hunter2"));
        assert!(!format!("{:?}", auth.credentials()).contains("hunter2"));
        assert!(
            !format!("{:?}", RegistryAuth::IdentityToken("hunter2".into())).contains("hunter2")
        );
    }

    #[test]
    fn registry_config() {
        // {"ghcr.io":{"username":"u","password":"p"}}
        let map =
            decode_registry_config("eyJnaGNyLmlvIjp7InVzZXJuYW1lIjoidSIsInBhc3N3b3JkIjoicCJ9fQ==")
                .unwrap();
        assert_eq!(map.get("ghcr.io").unwrap().username, "u");
        assert!(decode_registry_config("").unwrap().is_empty());
        assert!(decode_registry_config("e30=").unwrap().is_empty());
    }
}
