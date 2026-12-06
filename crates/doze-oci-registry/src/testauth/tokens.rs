//! The token endpoint of the test guard, and the tokens it has issued.

use std::collections::BTreeMap;
use std::io::Read;
use std::time::{Duration, Instant};

use doze_fs::fs::FsFile;
use serde_json::json;

use super::{Account, Need, REFRESH_PREFIX, TOKEN_PREFIX, TestAuth, error};
use crate::http::{Method, Request, Response};

/// The most bytes of a token request's form that are read.
const MAX_FORM: u64 = 64 * 1024;

/// What a token allows.
#[derive(Debug, Clone)]
pub(super) struct Granted {
    access: Vec<Need>,
    expires: Instant,
}

impl Granted {
    pub(super) fn covers(&self, need: &Need) -> bool {
        self.access
            .iter()
            .any(|a| a.repository == need.repository && (a.push || !need.push))
    }
}

/// Everything the guard remembers.
#[derive(Debug, Default)]
pub(super) struct State {
    tokens: BTreeMap<String, Granted>,
    /// Refresh token to user name.
    refresh: BTreeMap<String, String>,
    pub(super) limit: Option<(u64, Option<u64>)>,
    pub(super) stats: super::Stats,
}

impl State {
    /// What `token` allows, if it was issued here and has not expired.
    pub(super) fn granted(&self, token: &str) -> Option<Granted> {
        self.tokens
            .get(token)
            .filter(|g| g.expires > Instant::now())
            .cloned()
    }

    pub(super) fn expire_all(&mut self) {
        let now = Instant::now();
        for granted in self.tokens.values_mut() {
            granted.expires = now;
        }
    }
}

/// Standard base64 (padding optional) to bytes; `None` for anything else.
pub(super) fn unbase64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from(acc >> bits & 0xff).ok()?);
        }
    }
    Some(out)
}

/// `repository:<name>:<actions>` taken apart; `None` for any other kind of scope.
fn scope_need(scope: &str) -> Option<Need> {
    let rest = scope.strip_prefix("repository:")?;
    let (name, actions) = rest.rsplit_once(':')?;
    Some(Need {
        repository: name.to_owned(),
        push: actions.split(',').any(|a| a == "push"),
    })
}

/// Who a token request says it is.
enum Asker<'a> {
    Nobody,
    Known(&'a Account),
    Wrong,
}

impl TestAuth {
    /// `GET /token` and `POST /token`.
    pub(super) fn token<F: FsFile, B: Read>(&self, request: &mut Request<B>) -> Response<F> {
        self.state().stats.token_requests += 1;
        let (params, asker, offline) = match request.method {
            Method::Get => {
                let params = pairs(&request.query);
                let asker = self.basic_asker(request.headers.get("Authorization"));
                let offline = value(&params, "offline_token") == Some("true");
                (params, asker, offline)
            }
            Method::Post => {
                let mut form = String::new();
                if (&mut request.body)
                    .take(MAX_FORM)
                    .read_to_string(&mut form)
                    .is_err()
                {
                    return error(400, "UNKNOWN", "the form is not text");
                }
                let params = pairs(&form);
                let asker = self.form_asker(&params);
                let offline = value(&params, "access_type") == Some("offline");
                (params, asker, offline)
            }
            _ => return error(405, "UNSUPPORTED", "the method is not allowed here"),
        };
        let account = match asker {
            Asker::Wrong => {
                return error(401, "UNAUTHORIZED", "incorrect username or password");
            }
            Asker::Known(account) => Some(account),
            Asker::Nobody => None,
        };
        // the scopes asked for: several `scope` parameters, each of which may name several, separated by spaces
        let access: Vec<Need> = params
            .iter()
            .filter(|(k, _)| k == "scope")
            .flat_map(|(_, v)| v.split(' '))
            .filter_map(scope_need)
            .filter_map(|asked| {
                let pull = Need {
                    push: false,
                    ..asked.clone()
                };
                if self.may(account, &asked) {
                    Some(asked)
                } else {
                    self.may(account, &pull).then_some(pull)
                }
            })
            .collect();
        let mut state = self.state();
        state.stats.issued += 1;
        let token = format!("{TOKEN_PREFIX}{}", state.stats.issued);
        let granted = Granted {
            access,
            expires: Instant::now() + Duration::from_secs(self.token_secs),
        };
        state.tokens.insert(token.clone(), granted);
        let mut body = serde_json::Map::new();
        body.insert("access_token".into(), json!(token));
        body.insert("expires_in".into(), json!(self.token_secs));
        if request.method == Method::Get {
            body.insert("token".into(), json!(token));
        }
        if let (true, Some(account)) = (offline, account) {
            let refresh = format!("{REFRESH_PREFIX}{}", state.stats.issued);
            state
                .refresh
                .insert(refresh.clone(), account.username.clone());
            body.insert("refresh_token".into(), json!(refresh));
        }
        Response::json(200, &serde_json::Value::Object(body))
    }

    fn basic_asker(&self, authorization: Option<&str>) -> Asker<'_> {
        let Some(value) = authorization else {
            return Asker::Nobody;
        };
        let sent = value
            .strip_prefix("Basic ")
            .and_then(unbase64)
            .and_then(|b| String::from_utf8(b).ok());
        match sent.as_deref().and_then(|s| s.split_once(':')) {
            Some((user, password)) => self.find(user, password).map_or(Asker::Wrong, Asker::Known),
            None => Asker::Wrong,
        }
    }

    fn form_asker(&self, params: &[(String, String)]) -> Asker<'_> {
        match value(params, "grant_type") {
            Some("refresh_token") => {
                let user = value(params, "refresh_token")
                    .and_then(|token| self.state().refresh.get(token).cloned());
                user.and_then(|user| self.named(&user))
                    .map_or(Asker::Wrong, Asker::Known)
            }
            Some("password") => {
                let user = value(params, "username").unwrap_or_default();
                let password = value(params, "password").unwrap_or_default();
                self.find(user, password).map_or(Asker::Wrong, Asker::Known)
            }
            _ => Asker::Wrong,
        }
    }
}

/// The pairs of a query or a form, percent-decoding done (`+` is a space in a form).
fn pairs(raw: &str) -> Vec<(String, String)> {
    let decode = |text: &str| crate::route::percent_decode(&text.replace('+', "%20"));
    raw.split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            Some((decode(key)?, decode(value)?))
        })
        .collect()
}

fn value<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}
