//! What a registry refused, in the engine's words. No refusal carries a secret: not a password, not a token, not
//! an `Authorization` value, not a registry's free text beyond a clipped error message.

use doze_containers_proto::{ErrorCode, Fault};

/// Why a request to a registry did not go through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The registry wants a login and the request carried none.
    WantsLogin,
    /// The registry (or its token service) refused the login itself: a wrong user name, password or token.
    WrongLogin,
    /// The login is good and may not do this: no access to the repository, or no such repository (registries
    /// answer the same for both).
    NoAccess,
    /// The registry is limiting requests (429); the seconds it said to wait, if it said.
    Limited(Option<u64>),
    /// The login is of a kind the registry's challenge cannot take, or its token service cannot be used.
    Unusable(String),
}

/// The registry as a person names it: Docker Hub's API lives at a host nobody types.
fn named(host: &str) -> &str {
    if host == "registry-1.docker.io" {
        "docker.io"
    } else {
        host
    }
}

/// The command that logs in to it: Docker Hub is the CLI's default and takes no name.
fn login_command(host: &str) -> String {
    if host == "registry-1.docker.io" {
        "docker login".to_owned()
    } else {
        format!("docker login {host}")
    }
}

impl Refusal {
    /// The HTTP status this refusal is told as.
    #[must_use]
    pub fn status(&self) -> u16 {
        match self {
            Self::WantsLogin | Self::WrongLogin | Self::Unusable(_) => 401,
            Self::NoAccess => 403,
            Self::Limited(_) => 429,
        }
    }

    /// The registry's error code for it.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::WantsLogin | Self::WrongLogin | Self::Unusable(_) => "UNAUTHORIZED",
            Self::NoAccess => "DENIED",
            Self::Limited(_) => "TOOMANYREQUESTS",
        }
    }

    /// The sentence, about the registry at `host`.
    #[must_use]
    pub fn sentence(&self, host: &str) -> String {
        let host = named(host);
        match self {
            Self::WantsLogin => format!("{host} wants a login, or has no such repository"),
            Self::WrongLogin => {
                format!("{host} refused the login: wrong user name, password or token")
            }
            Self::NoAccess => {
                format!("this login has no access to it at {host}, or there is no such repository")
            }
            Self::Limited(Some(secs)) => format!(
                "{host} is limiting requests and says to try again in {}",
                span(*secs)
            ),
            Self::Limited(None) => {
                format!("{host} is limiting requests and did not say when to try again")
            }
            Self::Unusable(why) => format!("{host} cannot be logged in to this way: {why}"),
        }
    }

    /// What the person can do.
    #[must_use]
    pub fn hint(&self, host: &str) -> String {
        let login = login_command(host);
        match self {
            Self::WantsLogin => format!("run `{login}`, then try again"),
            Self::WrongLogin => format!("run `{login}` again with the right ones"),
            Self::NoAccess => {
                "check the name, and that this account may read (or, for a push, write) it"
                    .to_owned()
            }
            Self::Limited(_) => {
                "nothing was tried again; a login usually has a higher limit than none".to_owned()
            }
            Self::Unusable(_) => {
                format!("run `{login}` with a user name and a password")
            }
        }
    }

    /// A stable word for it, for a client that branches on it (a notice's `refusal` detail).
    #[must_use]
    pub fn word(&self) -> &'static str {
        match self {
            Self::WantsLogin => "wants-login",
            Self::WrongLogin => "wrong-login",
            Self::NoAccess => "no-access",
            Self::Limited(_) => "rate-limited",
            Self::Unusable(_) => "login-unusable",
        }
    }

    /// The refusal as a fault of the engine.
    #[must_use]
    pub fn fault(&self, host: &str) -> Fault {
        let mut fault = Fault::new(ErrorCode::Registry, self.sentence(host));
        fault.hint = Some(self.hint(host));
        fault
    }

    /// The refusal as the error `doze-oci`'s puller carries up.
    pub(super) fn error(&self, host: &str) -> doze_oci::Error {
        doze_oci::Error::Registry {
            status: self.status(),
            code: self.code().to_owned(),
            message: self.sentence(host),
        }
    }
}

/// Seconds as a person reads them: `45 s`, `2 min`, `1 h 5 min`.
fn span(secs: u64) -> String {
    match secs {
        0..=119 => format!("{secs} s"),
        120..=7199 => format!("{} min", secs.div_ceil(60)),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

/// The seconds of a `Retry-After` value. Only the number of seconds is read; a date is "did not say" (the
/// engine's clock and the registry's need not agree, and a wrong time told is worse than none).
pub(super) fn retry_after(value: Option<&str>) -> Option<u64> {
    value?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_says_when_to_try_again_only_if_the_registry_did() {
        assert_eq!(retry_after(Some(" 30 ")), Some(30));
        assert_eq!(retry_after(Some("Wed, 21 Oct 2026 07:28:00 GMT")), None);
        assert_eq!(retry_after(None), None);
        assert_eq!(
            Refusal::Limited(Some(45)).sentence("ghcr.io"),
            "ghcr.io is limiting requests and says to try again in 45 s"
        );
        assert!(
            Refusal::Limited(Some(21_600))
                .sentence("r")
                .ends_with("in 6 h 0 min")
        );
        assert!(
            Refusal::Limited(Some(150))
                .sentence("r")
                .ends_with("in 3 min")
        );
        assert!(
            Refusal::Limited(None)
                .sentence("r")
                .ends_with("did not say when to try again")
        );
        assert_eq!(Refusal::Limited(None).status(), 429);
        // Docker Hub by the name people know, and the login command that reaches it
        assert_eq!(
            Refusal::WantsLogin.sentence("registry-1.docker.io"),
            "docker.io wants a login, or has no such repository"
        );
        assert_eq!(
            Refusal::WantsLogin.hint("registry-1.docker.io"),
            "run `docker login`, then try again"
        );
        assert_eq!(Refusal::NoAccess.fault("r").code, ErrorCode::Registry);
    }
}
