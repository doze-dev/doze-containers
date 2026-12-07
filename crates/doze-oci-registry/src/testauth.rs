//! Authentication for tests, in front of a [`Registry`]: the registry itself has none (its transport owns that),
//! and a client of registries is only checked against one that asks. Behind the feature `test-auth`; no program
//! that ships is built with it.
//!
//! [`TestAuth::handle`] takes the place of [`Registry::handle`]. It answers as registries do:
//!
//! - **Basic**: 401 with `WWW-Authenticate: Basic` for no or wrong credentials, 403 `DENIED` for an account
//!   without the right.
//! - **Bearer** (the distribution token specification): 401 with `WWW-Authenticate: Bearer realm=".../token",
//!   service=..., scope="repository:<name>:<actions>"`; the token endpoint at `/token` answers `GET` (Basic
//!   credentials or none; `offline_token=true` adds a refresh token) and `POST` (the OAuth form: `grant_type` of
//!   `refresh_token` or `password`). A token carries the access its account has of what was asked, expires, and
//!   is checked on every request; a token without the access gets 401 again with `error="insufficient_scope"`,
//!   as the reference registry answers.
//! - **429** on demand ([`TestAuth::limit_after`]), with or without `Retry-After`.
//!
//! Tokens are opaque and predictable (`doze-test-token-<n>`, `doze-test-refresh-<n>`): a test that greps a log
//! for a leaked token knows what to look for.

mod tokens;

use std::io::Read;
use std::sync::{Mutex, MutexGuard, PoisonError};

use doze_fs::fs::Fs;
use serde_json::json;

use crate::http::{Headers, Method, Request, Response};
use crate::registry::Registry;
use crate::route::{Query, Route, percent_decode, route};

use tokens::State;

/// The `service` the Bearer challenge names.
pub const SERVICE: &str = "doze-test-registry";
/// What every access token starts with.
pub const TOKEN_PREFIX: &str = "doze-test-token-";
/// What every refresh token starts with.
pub const REFRESH_PREFIX: &str = "doze-test-refresh-";

/// How the registry asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    /// A user name and a password with every request.
    Basic,
    /// A token from the token endpoint.
    Bearer,
}

/// Who may do what. A repository is named whole, or `*` for all of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// The user name.
    pub username: String,
    /// The password.
    pub password: String,
    /// Repositories it may pull.
    pub pull: Vec<String>,
    /// Repositories it may push to (and with that, pull).
    pub push: Vec<String>,
}

/// What the guard counted, for a test to assert on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Requests of the token endpoint.
    pub token_requests: u64,
    /// Tokens issued: the last one is `doze-test-token-<issued>`.
    pub issued: u64,
    /// Requests answered 401.
    pub challenges: u64,
    /// Requests answered 429.
    pub limited: u64,
    /// Requests that reached the registry.
    pub passed: u64,
}

/// What a request needs: a right on a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Need {
    pub(crate) repository: String,
    pub(crate) push: bool,
}

/// The guard. See the module's note.
#[derive(Debug)]
pub struct TestAuth {
    scheme: Scheme,
    accounts: Vec<Account>,
    public: Vec<String>,
    token_secs: u64,
    state: Mutex<State>,
}

fn allows(list: &[String], repository: &str) -> bool {
    list.iter().any(|r| r == "*" || r == repository)
}

fn error<F: doze_fs::fs::FsFile>(status: u16, code: &str, message: &str) -> Response<F> {
    Response::json(
        status,
        &json!({"errors": [{"code": code, "message": message, "detail": null}]}),
    )
}

impl TestAuth {
    /// A guard that asks with `scheme` and knows nobody.
    #[must_use]
    pub fn new(scheme: Scheme) -> Self {
        Self {
            scheme,
            accounts: Vec::new(),
            public: Vec::new(),
            token_secs: 300,
            state: Mutex::new(State::default()),
        }
    }

    /// The same guard with one more account.
    #[must_use]
    pub fn account(mut self, account: Account) -> Self {
        self.accounts.push(account);
        self
    }

    /// The same guard with `repository` pullable by anybody.
    #[must_use]
    pub fn public(mut self, repository: &str) -> Self {
        self.public.push(repository.to_owned());
        self
    }

    /// The same guard with tokens that last `secs` (`expires_in`).
    #[must_use]
    pub fn token_secs(mut self, secs: u64) -> Self {
        self.token_secs = secs;
        self
    }

    /// After `requests` more requests, every request is answered 429 (`Retry-After: <secs>` if given) until
    /// [`TestAuth::unlimit`].
    pub fn limit_after(&self, requests: u64, retry_after_secs: Option<u64>) {
        self.state().limit = Some((requests, retry_after_secs));
    }

    /// Ends [`TestAuth::limit_after`].
    pub fn unlimit(&self) {
        self.state().limit = None;
    }

    /// Makes every access token issued so far expired; refresh tokens stay good.
    pub fn expire_tokens(&self) {
        self.state().expire_all();
    }

    /// What was counted so far.
    #[must_use]
    pub fn stats(&self) -> Stats {
        self.state().stats
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn find(&self, username: &str, password: &str) -> Option<&Account> {
        self.accounts
            .iter()
            .find(|a| a.username == username && a.password == password)
    }

    pub(crate) fn named(&self, username: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.username == username)
    }

    /// Whether `account` (nobody, if `None`) has what `need` asks.
    pub(crate) fn may(&self, account: Option<&Account>, need: &Need) -> bool {
        let pushes = account.is_some_and(|a| allows(&a.push, &need.repository));
        if need.push {
            return pushes;
        }
        pushes
            || allows(&self.public, &need.repository)
            || account.is_some_and(|a| allows(&a.pull, &need.repository))
    }

    /// Answers one request: the token endpoint (`/token`), a refusal, or the registry's own answer. `origin` is
    /// how the client reaches this registry (`https://host:port`): the realm of the Bearer challenge is under it.
    pub fn handle<F: Fs, B: Read>(
        &self,
        registry: &Registry<F>,
        origin: &str,
        mut request: Request<B>,
    ) -> Response<F::File> {
        let own = match self.limited() {
            Some(limited) => Some(limited),
            None if request.path == "/token" => Some(self.token(&mut request)),
            None => self.refusal(origin, &request),
        };
        let Some(mut response) = own else {
            return registry.handle(request);
        };
        let len = response.body.len().to_string();
        response.headers.push("Content-Length", len);
        response
            .headers
            .push("Docker-Distribution-API-Version", "registry/2.0");
        if request.method == Method::Head {
            response.body = crate::http::Body::Empty;
        }
        response
    }

    /// The guard's refusal, or `None` for a request the registry is to answer.
    fn refusal<F: doze_fs::fs::FsFile, B: Read>(
        &self,
        origin: &str,
        request: &Request<B>,
    ) -> Option<Response<F>> {
        let needs = needs_of(request);
        let refused = match self.scheme {
            Scheme::Basic => self.check_basic(&request.headers, &needs),
            Scheme::Bearer => self.check_bearer(origin, &request.headers, &needs),
        };
        let mut state = self.state();
        match &refused {
            Some(r) if r.status == 401 => state.stats.challenges += 1,
            Some(_) => {}
            None => state.stats.passed += 1,
        }
        refused
    }

    fn limited<F: doze_fs::fs::FsFile>(&self) -> Option<Response<F>> {
        let mut state = self.state();
        let (left, retry_after) = state.limit?;
        if left > 0 {
            state.limit = Some((left - 1, retry_after));
            return None;
        }
        state.stats.limited += 1;
        let mut response = error(
            429,
            "TOOMANYREQUESTS",
            "you have reached your pull rate limit",
        );
        if let Some(secs) = retry_after {
            response.headers.push("Retry-After", secs.to_string());
        }
        Some(response)
    }

    fn check_basic<F: doze_fs::fs::FsFile>(
        &self,
        headers: &Headers,
        needs: &[Need],
    ) -> Option<Response<F>> {
        let sent = headers
            .get("Authorization")
            .and_then(|v| v.strip_prefix("Basic "))
            .and_then(tokens::unbase64)
            .and_then(|b| String::from_utf8(b).ok());
        let account = sent
            .as_deref()
            .and_then(|s| s.split_once(':'))
            .map(|(user, password)| self.find(user, password));
        let ask = || {
            Some(
                error(401, "UNAUTHORIZED", "authentication required")
                    .with("WWW-Authenticate", format!("Basic realm=\"{SERVICE}\"")),
            )
        };
        match account {
            // credentials that are wrong are asked for again, whatever the repository
            Some(None) => ask(),
            None if needs.iter().all(|n| self.may(None, n)) && !needs.is_empty() => None,
            None => ask(),
            Some(Some(account)) if needs.iter().all(|n| self.may(Some(account), n)) => None,
            Some(Some(_)) => Some(error(
                403,
                "DENIED",
                "requested access to the resource is denied",
            )),
        }
    }

    fn check_bearer<F: doze_fs::fs::FsFile>(
        &self,
        origin: &str,
        headers: &Headers,
        needs: &[Need],
    ) -> Option<Response<F>> {
        let sent = headers
            .get("Authorization")
            .and_then(|v| v.strip_prefix("Bearer "));
        let granted = sent.and_then(|token| self.state().granted(token));
        let covered = granted
            .as_ref()
            .is_some_and(|g| needs.iter().all(|n| g.covers(n)));
        if covered {
            return None;
        }
        let scope = needs
            .iter()
            .map(|n| {
                let actions = if n.push { "pull,push" } else { "pull" };
                format!("repository:{}:{actions}", n.repository)
            })
            .collect::<Vec<_>>()
            .join(" ");
        let mut challenge = format!("Bearer realm=\"{origin}/token\",service=\"{SERVICE}\"");
        if !scope.is_empty() {
            challenge.push_str(&format!(",scope=\"{scope}\""));
        }
        if granted.is_some() {
            challenge.push_str(",error=\"insufficient_scope\"");
        }
        Some(
            error(401, "UNAUTHORIZED", "authentication required")
                .with("WWW-Authenticate", challenge),
        )
    }
}

/// What a request needs. Nothing for `/v2/` (any valid login will do, which an empty list says) and for paths
/// that are no endpoint (the registry answers those itself, after a login).
fn needs_of<B>(request: &Request<B>) -> Vec<Need> {
    let Some(Ok(found)) = percent_decode(&request.path).map(|p| route(&p)) else {
        return Vec::new();
    };
    let push = !matches!(request.method, Method::Get | Method::Head);
    let name = match found {
        Route::Base | Route::Catalog => return Vec::new(),
        Route::Blob { name, .. }
        | Route::UploadStart { name }
        | Route::Upload { name, .. }
        | Route::Manifest { name, .. }
        | Route::Tags { name }
        | Route::Referrers { name, .. } => name,
    };
    let mut needs = vec![Need {
        repository: name,
        push,
    }];
    // a mount reads the repository it mounts from
    let query = Query::parse(&request.query);
    if let (Some(_), Some(from)) = (query.get("mount"), query.get("from")) {
        needs.push(Need {
            repository: from.to_owned(),
            push: false,
        });
    }
    needs
}
