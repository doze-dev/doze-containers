//! One client request's conversation with one registry: what was sent as a login, what the registry asked, and
//! the tokens held while the request lasts.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use doze_containers_proto::{ErrorCode, Fault};
use doze_dockerapi::body::RegistryAuth;
use doze_oci::{Challenge, Error, HttpRequest, HttpResponse, Transport, parse_challenge};

use super::refusal::{Refusal, retry_after};
use super::{Body, Wire, WireRequest, origin, registry_origin};
use crate::settings::registries::HUB_HOST;

/// A token and what it is for.
pub(super) struct Token {
    /// The realm, the service and the scope it was asked for.
    pub(super) key: String,
    /// The `Authorization` value.
    pub(super) value: String,
    /// When it is no longer sent.
    pub(super) expires: Instant,
    /// Its place in the order tokens were obtained.
    pub(super) serial: u64,
}

/// What the session holds. None of it has a `Debug`.
#[derive(Default)]
pub(super) struct Held {
    /// An `Authorization` value the registry takes with every request: Basic, or a registry token.
    pub(super) fixed: Option<String>,
    pub(super) tokens: Vec<Token>,
    /// Which token a request to a repository takes: (repository, whether it writes) to a token's key.
    routes: Vec<((String, bool), String)>,
    /// A refresh token the token service gave when asked for one (`POST /auth`).
    pub(super) identity: Option<String>,
    pub(super) serial: u64,
    /// The last refusal, for the engine to tell in its own words.
    refused: Option<Refusal>,
}

/// See the module's note in `remote`.
pub struct Session<'a> {
    pub(super) wire: &'a dyn Wire,
    pub(super) login: RegistryAuth,
    /// The registry: a host, with its port if it has one.
    pub(super) host: String,
    /// `scheme://host`: the only place anything that authorises is sent, beside the token service.
    pub(super) origin: String,
    /// Whether to ask the token service for a refresh token (a login does; a pull or a push never).
    pub(super) offline: bool,
    held: Mutex<Held>,
    /// One answer to a challenge at a time: the workers of a parallel pull are all asked at once, and one token
    /// request serves them all.
    asking: Mutex<()>,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.wire.end();
    }
}

impl std::fmt::Debug for Session<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("host", &self.host)
            .field("login", &self.login)
            .finish_non_exhaustive()
    }
}

/// The repository a registry URL is about and whether the request writes: `/v2/<name>/blobs/...` and the like.
fn route_of(url: &str, method: &str) -> (String, bool) {
    let path = url.get(origin(url).len()..).unwrap_or_default();
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let rest = path.strip_prefix("/v2/").unwrap_or_default();
    let end = ["/blobs/", "/manifests/", "/tags/", "/referrers/"]
        .iter()
        .filter_map(|marker| rest.rfind(marker))
        .max();
    let name = end.and_then(|at| rest.get(..at)).unwrap_or_default();
    (name.to_owned(), !matches!(method, "GET" | "HEAD"))
}

impl<'a> Session<'a> {
    /// A session with the registry at `host` (as a reference names it: `ghcr.io`, `localhost:5000`), carrying
    /// `login`.
    #[must_use]
    pub fn new(wire: &'a dyn Wire, host: &str, login: RegistryAuth) -> Self {
        wire.begin();
        Self {
            wire,
            login,
            host: host.to_owned(),
            origin: registry_origin(host),
            offline: false,
            held: Mutex::new(Held::default()),
            asking: Mutex::new(()),
        }
    }

    /// A session with the registry `host` at another place than its name says: `origin` (`scheme://host[:port]`),
    /// a mirror's. What authorises goes to `origin` and nowhere else.
    #[must_use]
    pub fn at(wire: &'a dyn Wire, host: &str, origin: &str, login: RegistryAuth) -> Self {
        let mut session = Self::new(wire, host, login);
        origin.clone_into(&mut session.origin);
        session
    }

    /// The registry's host.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// `scheme://host` of the registry.
    #[must_use]
    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub(super) fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a refusal and returns it as the error that travels up.
    pub(super) fn refuse(&self, refusal: Refusal) -> Error {
        let error = refusal.error(&self.host);
        self.held().refused = Some(refusal);
        error
    }

    /// The last refusal, taken.
    #[must_use]
    pub fn refusal(&self) -> Option<Refusal> {
        self.held().refused.take()
    }

    /// An error of this session as a fault: a refusal in its own words, anything else as it reads.
    #[must_use]
    pub fn fault(&self, error: &Error) -> Fault {
        self.failure(error).0
    }

    /// [`Session::fault`], and the refusal it was made from if it was one.
    #[must_use]
    pub fn failure(&self, error: &Error) -> (Fault, Option<Refusal>) {
        if let Some(refusal) = self.refusal() {
            return (refusal.fault(&self.host), Some(refusal));
        }
        (self.plain_fault(error), None)
    }

    fn plain_fault(&self, error: &Error) -> Fault {
        if let Some(nobody) = crate::transport::Unreached::of(error) {
            let mut fault = Fault::new(ErrorCode::Registry, nobody.to_string());
            fault.hint = Some(nobody.hint().to_owned());
            return fault;
        }
        let mut fault = Fault::new(ErrorCode::Registry, error.to_string());
        // The silent one may be where the registry sent the engine for a layer: the registry is named as well.
        if let Some(silent) = crate::transport::Silent::of(error)
            && silent.host() != self.host
        {
            fault.message = format!("{}: {silent}", self.host);
        }
        // Docker Hub speaks it: there that is not what is wrong.
        if matches!(error, Error::Transport(_))
            && self.origin.starts_with("https://")
            && self.host != HUB_HOST
        {
            fault.hint = Some(
                "the engine speaks HTTPS to every registry but this machine's own (localhost, 127.0.0.1, ::1) and \
                 those listed as insecure in its settings"
                    .to_owned(),
            );
        }
        fault
    }

    /// What is held that authorises a request on `route`, and how many tokens had been obtained by then.
    fn known(&self, route: &(String, bool)) -> (Option<String>, u64) {
        let held = self.held();
        if let Some(fixed) = &held.fixed {
            return (Some(fixed.clone()), held.serial);
        }
        let now = Instant::now();
        // a token that may write a repository may read it
        let key = held
            .routes
            .iter()
            .rev()
            .find(|((name, writes), _)| *name == route.0 && (*writes || !route.1))
            .map(|(_, key)| key);
        let token = key.and_then(|key| {
            held.tokens
                .iter()
                .rev()
                .find(|t| t.key == *key && t.expires > now)
        });
        (token.map(|t| t.value.clone()), held.serial)
    }

    fn dispatch(
        &self,
        method: &'static str,
        url: &str,
        headers: &[(String, String)],
        body: Option<Body<'_>>,
        authorization: Option<&str>,
    ) -> Result<HttpResponse, Error> {
        let mut headers = headers.to_vec();
        headers.retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
        if let Some(value) = authorization {
            headers.push(("Authorization".to_owned(), value.to_owned()));
        }
        self.wire.send(WireRequest {
            method,
            url,
            headers,
            body,
        })
    }

    /// Sends one request. To the registry itself it goes with what the session holds, a challenge is answered
    /// once, and a refusal is an error in words; to anywhere else (where a registry redirected a download) it
    /// goes bare and its answer comes back as it is.
    ///
    /// # Errors
    /// The connection failing, or the registry refusing: [`Session::fault`] says which, in words.
    pub fn send(
        &self,
        method: &'static str,
        url: &str,
        headers: &[(String, String)],
        body: Option<Body<'_>>,
    ) -> Result<HttpResponse, Error> {
        if origin(url) != self.origin {
            return self.dispatch(method, url, headers, body, None);
        }
        let route = route_of(url, method);
        let (known, seen) = self.known(&route);
        let mut response = self.dispatch(method, url, headers, body, known.as_deref())?;
        if response.status == 401 {
            let challenge = response
                .header("www-authenticate")
                .and_then(parse_challenge);
            let basic = matches!(challenge, Some(Challenge::Basic));
            let value = self.answer(challenge, &route, seen)?;
            response = self.dispatch(method, url, headers, body, Some(&value))?;
            if response.status == 401 {
                // a password sent as it is and refused is wrong; a token that was granted and does not open
                // this is a login without the right
                let fixed = basic || matches!(self.login, RegistryAuth::RegistryToken(_));
                return Err(self.refuse(match (&self.login, fixed) {
                    (RegistryAuth::Anonymous, _) => Refusal::WantsLogin,
                    (_, true) => Refusal::WrongLogin,
                    (_, false) => Refusal::NoAccess,
                }));
            }
        }
        match response.status {
            403 if self.login.is_anonymous() => Err(self.refuse(Refusal::WantsLogin)),
            403 => Err(self.refuse(Refusal::NoAccess)),
            429 => Err(self.refuse(Refusal::Limited(retry_after(
                response.header("retry-after"),
            )))),
            _ => Ok(response),
        }
    }

    /// The `Authorization` value that answers `challenge` for a request on `route`.
    fn answer(
        &self,
        challenge: Option<Challenge>,
        route: &(String, bool),
        seen: u64,
    ) -> Result<String, Error> {
        let _one = self.asking.lock().unwrap_or_else(PoisonError::into_inner);
        let anonymous = self.login.is_anonymous();
        match challenge {
            None if anonymous => Err(self.refuse(Refusal::WantsLogin)),
            None => Err(self.refuse(Refusal::Unusable(
                "it refused and did not say how to log in".to_owned(),
            ))),
            Some(Challenge::Basic) => match self.login.basic_authorization() {
                Some(value) => {
                    self.held().fixed = Some(value.clone());
                    Ok(value)
                }
                None if anonymous => Err(self.refuse(Refusal::WantsLogin)),
                None => Err(self.refuse(Refusal::Unusable(
                    "it wants a user name and a password, and this login is a token".to_owned(),
                ))),
            },
            Some(Challenge::Bearer {
                realm,
                service,
                scope,
            }) => {
                if let RegistryAuth::RegistryToken(token) = &self.login {
                    let value = format!("Bearer {token}");
                    self.held().fixed = Some(value.clone());
                    return Ok(value);
                }
                let key = format!(
                    "{realm} {} {}",
                    service.as_deref().unwrap_or_default(),
                    scope.as_deref().unwrap_or_default()
                );
                // another thread of the same pull was asked the same and has the answer by now
                let ready = {
                    let held = self.held();
                    let fresh = held
                        .tokens
                        .iter()
                        .find(|t| t.key == key && t.serial > seen && t.expires > Instant::now());
                    fresh.map(|t| t.value.clone())
                };
                let value = match ready {
                    Some(value) => value,
                    None => self.token(&key, &realm, service.as_deref(), scope.as_deref())?,
                };
                let mut held = self.held();
                held.routes.retain(|(known, _)| known != route);
                held.routes.push((route.clone(), key));
                Ok(value)
            }
        }
    }

    /// Checks the login against the registry, as `POST /auth` asks: a `GET` of `/v2/`, with the challenge
    /// answered. Gives the refresh token the token service handed out, if it did.
    ///
    /// # Errors
    /// The registry refusing the login, or not answering as a registry does.
    pub fn check(mut self) -> Result<Option<String>, Fault> {
        self.offline = true;
        let url = format!("{}/v2/", self.origin);
        let response = self
            .send("GET", &url, &[], None)
            .map_err(|e| self.fault(&e))?;
        if response.status != 200 {
            return Err(Fault::new(
                ErrorCode::Registry,
                format!(
                    "{} answered {} where a registry answers 200: is it a registry?",
                    self.host, response.status
                ),
            ));
        }
        Ok(self.held().identity.take())
    }
}

impl Transport for Session<'_> {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        Session::send(self, "GET", &request.url, &request.headers, None)
    }
}

#[cfg(test)]
mod tests {
    use super::route_of;

    #[test]
    fn a_registry_url_names_its_repository_and_whether_it_writes() {
        let of = |url, method| route_of(url, method);
        assert_eq!(
            of("https://r.test/v2/team/app/manifests/1", "GET"),
            ("team/app".to_owned(), false)
        );
        assert_eq!(
            of(
                "http://localhost:5000/v2/a/blobs/b/blobs/uploads/?mount=x",
                "POST"
            ),
            ("a/blobs/b".to_owned(), true)
        );
        assert_eq!(of("https://r.test/v2/", "GET"), (String::new(), false));
        assert_eq!(of("https://r.test/token?x=/v2/a/tags/list", "HEAD").0, "");
    }
}
