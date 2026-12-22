//! A token from a registry's token service: the `GET` of the distribution token specification for a user name
//! and a password or for nobody, the OAuth form for an identity (refresh) token.

use std::io::Read;
use std::time::{Duration, Instant};

use doze_dockerapi::body::RegistryAuth;
use doze_oci::{Error, token_url};
use serde::Deserialize;

use super::refusal::{Refusal, retry_after};
use super::session::{Session, Token};
use super::{Body, WireRequest, origin};

/// What this engine calls itself to a token service (`client_id`).
const CLIENT_ID: &str = "doze-containers";
/// The most bytes of a token service's answer that are read.
const MAX_TOKEN_BYTES: u64 = 1024 * 1024;
/// How long a token lasts when its service does not say, and the least any lasts (the token specification).
const DEFAULT_SECS: u64 = 60;
/// A token is no longer sent this long before it expires: a request must not be on its way with it then.
const MARGIN: Duration = Duration::from_secs(10);

#[derive(Deserialize)]
struct TokenBody {
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    refresh_token: Option<String>,
}

/// Percent-encodes a query or form value, with `doze-oci`'s encoder (the one its token URLs are made with).
fn encoded(text: &str) -> String {
    let url = token_url("", None, Some(text));
    url.strip_prefix("?scope=").unwrap_or_default().to_owned()
}

impl Session<'_> {
    /// Gets a token for `scope` from `realm`, keeps it under `key` and returns its `Authorization` value.
    pub(super) fn token(
        &self,
        key: &str,
        realm: &str,
        service: Option<&str>,
        scope: Option<&str>,
    ) -> Result<String, Error> {
        // a login goes to the token service only over an encrypted connection, or to the registry's own host
        if !(realm.starts_with("https://") || origin(realm) == self.origin) {
            return Err(self.refuse(Refusal::Unusable(
                "its token service is not reached over HTTPS".to_owned(),
            )));
        }
        let scopes: Vec<&str> = scope
            .map(|s| s.split(' ').filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        let mut response = match &self.login {
            RegistryAuth::IdentityToken(refresh) => {
                self.with_form(realm, service, &scopes, refresh)?
            }
            login => self.with_get(realm, service, &scopes, login.basic_authorization())?,
        };
        let anonymous = self.login.is_anonymous();
        match response.status {
            200 => {}
            401 | 403 if anonymous => return Err(self.refuse(Refusal::WantsLogin)),
            400 | 401 | 403 => return Err(self.refuse(Refusal::WrongLogin)),
            429 => {
                let after = retry_after(response.header("retry-after"));
                return Err(self.refuse(Refusal::Limited(after)));
            }
            404 | 405 if matches!(self.login, RegistryAuth::IdentityToken(_)) => {
                return Err(self.refuse(Refusal::Unusable(
                    "its token service does not take an identity token".to_owned(),
                )));
            }
            status => {
                return Err(Error::Transport(format!(
                    "the token service of {} answered {status}",
                    self.host
                )));
            }
        }
        let mut bytes = Vec::new();
        (&mut response.body)
            .take(MAX_TOKEN_BYTES)
            .read_to_end(&mut bytes)?;
        // the answer holds a token: a parse error must not quote it
        let parsed: TokenBody = serde_json::from_slice(&bytes).map_err(|_| self.no_token())?;
        let token = parsed
            .token
            .or(parsed.access_token)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| self.no_token())?;
        let value = format!("Bearer {token}");
        let mut held = self.held();
        held.serial += 1;
        let serial = held.serial;
        held.tokens.retain(|t| t.key != key);
        held.tokens.push(Token {
            key: key.to_owned(),
            value: value.clone(),
            expires: expiry(Instant::now(), parsed.expires_in),
            serial,
        });
        if self.offline {
            held.identity = parsed.refresh_token.filter(|t| !t.is_empty());
        }
        Ok(value)
    }

    fn no_token(&self) -> Error {
        Error::Transport(format!(
            "the token service of {} answered without a token",
            self.host
        ))
    }

    /// `GET realm?service=..&scope=..&scope=..`, with Basic credentials if there are any.
    fn with_get(
        &self,
        realm: &str,
        service: Option<&str>,
        scopes: &[&str],
        basic: Option<String>,
    ) -> Result<doze_oci::HttpResponse, Error> {
        let mut url = token_url(realm, service, scopes.first().copied());
        let mut add = |pair: String| {
            url.push(if url.contains('?') { '&' } else { '?' });
            url.push_str(&pair);
        };
        for scope in scopes.iter().skip(1) {
            add(format!("scope={}", encoded(scope)));
        }
        if self.offline {
            add("offline_token=true".to_owned());
            add(format!("client_id={CLIENT_ID}"));
        }
        let headers = basic
            .map(|value| ("Authorization".to_owned(), value))
            .into_iter()
            .collect();
        self.wire.send(WireRequest {
            method: "GET",
            url: &url,
            headers,
            body: None,
        })
    }

    /// `POST realm` with the OAuth form: a refresh token exchanged for an access token.
    fn with_form(
        &self,
        realm: &str,
        service: Option<&str>,
        scopes: &[&str],
        refresh: &str,
    ) -> Result<doze_oci::HttpResponse, Error> {
        let mut form = format!(
            "grant_type=refresh_token&refresh_token={}&client_id={CLIENT_ID}",
            encoded(refresh)
        );
        if let Some(service) = service {
            form.push_str(&format!("&service={}", encoded(service)));
        }
        if !scopes.is_empty() {
            form.push_str(&format!("&scope={}", encoded(&scopes.join(" "))));
        }
        if self.offline {
            form.push_str("&access_type=offline");
        }
        let headers = vec![(
            "Content-Type".to_owned(),
            "application/x-www-form-urlencoded".to_owned(),
        )];
        self.wire.send(WireRequest {
            method: "POST",
            url: realm,
            headers,
            body: Some(Body::Bytes(form.as_bytes())),
        })
    }
}

/// The longest a token is kept, whatever its service says: a day. A service's `expires_in` is a number from
/// outside with no ceiling of its own.
const LONGEST_SECS: u64 = 24 * 60 * 60;

/// When a token got at `now` stops being used: what its service said (a minute if it said nothing or less, a
/// day if it said more), less the margin. Never a panic: a time that cannot be represented is `now`, so the
/// token is asked for again at its next use.
fn expiry(now: Instant, expires_in: Option<u64>) -> Instant {
    let secs = expires_in
        .unwrap_or(DEFAULT_SECS)
        .clamp(DEFAULT_SECS, LONGEST_SECS);
    now.checked_add(Duration::from_secs(secs).saturating_sub(MARGIN))
        .unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{DEFAULT_SECS, LONGEST_SECS, MARGIN, expiry};

    /// A token service is whatever a registry's challenge names. One that answers an `expires_in` near the top
    /// of 64 bits used to overflow `Instant + Duration`, which panics, and a release daemon aborts on a panic.
    #[test]
    fn a_token_that_claims_to_last_for_ever_is_kept_a_day_and_nothing_overflows() {
        let now = Instant::now();
        let day = Duration::from_secs(LONGEST_SECS).saturating_sub(MARGIN);
        for claimed in [
            u64::MAX,
            u64::MAX - 1,
            u64::from(u32::MAX),
            LONGEST_SECS + 1,
        ] {
            assert_eq!(expiry(now, Some(claimed)) - now, day, "{claimed}");
        }
        let least = Duration::from_secs(DEFAULT_SECS).saturating_sub(MARGIN);
        assert_eq!(expiry(now, None) - now, least);
        assert_eq!(expiry(now, Some(0)) - now, least);
        assert_eq!(
            expiry(now, Some(300)) - now,
            Duration::from_secs(300).saturating_sub(MARGIN)
        );
    }
}
