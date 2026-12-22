//! Mirrors of Docker Hub (Docker's `registry-mirrors`): a pull of an image of Docker Hub asks each mirror the
//! person set, in order, before Docker Hub itself.
//!
//! A mirror is asked for the manifest first. One that does not have it, answers with an error or does not answer
//! is passed over, and the next is asked; so is one that had the manifest and then failed part-way, unless what
//! failed was this machine's (the disk, a layer's conversion), which is the pull's failure (what a mirror gave
//! whole stays in the store, so the next does not fetch it again). A mirror that did not answer at all is not
//! asked again for [`SILENT_FOR`]: a company's mirror on a laptop that has left its network cost every pull
//! the whole wait for a connection, under the lock all image work waits on. Docker Hub is the last, and its error is the
//! pull's. Only pulls: a push, a login and `docker manifest inspect` go to Docker Hub. The login a client sent
//! for Docker Hub is not sent to a mirror: a mirror is asked without one.

use doze_dockerapi::body::RegistryAuth;
use doze_oci::{Error, HttpRequest, HttpResponse, Reference, Transport};

use crate::remote::{Session, Wire};
use crate::settings::registries::{HUB_HOST, HUB_ORIGIN, split_port};

/// What a manifest request says it takes, as the puller's own does.
const ACCEPT: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, \
                      application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";

/// How long a mirror that did not answer is left unasked. One that answered, with whatever status, is asked
/// again by the next pull.
pub(super) const SILENT_FOR: std::time::Duration = std::time::Duration::from_secs(120);

/// Why a mirror is passed over.
pub(super) struct Passed {
    /// In a few words, for the log.
    pub(super) why: String,
    /// It did not answer at all (no connection, no response), as against answering that it has no such image.
    pub(super) silent: bool,
}

/// Whether `reference` is an image of Docker Hub: the only ones a mirror stands in for.
pub(super) fn of_hub(reference: &Reference) -> bool {
    reference.endpoint_host() == HUB_HOST
}

/// A session with a mirror, which takes what the puller asks of Docker Hub and asks the mirror instead.
pub(super) struct Mirrored<'a> {
    /// The session with the mirror: no login.
    pub(super) session: Session<'a>,
    /// `scheme://host[:port]` of the mirror.
    origin: String,
}

impl<'a> Mirrored<'a> {
    /// A session with `mirror` (as kept: `scheme://host[:port]`).
    pub(super) fn new(wire: &'a dyn Wire, mirror: &str) -> Self {
        let host = mirror.split_once("://").map_or(mirror, |(_, host)| host);
        Self {
            session: Session::at(wire, host, mirror, RegistryAuth::Anonymous),
            origin: mirror.to_owned(),
        }
    }

    /// The mirror's host, for a line of the log.
    pub(super) fn host(&self) -> &str {
        split_port(self.session.host()).0
    }

    /// A URL of Docker Hub's API as the mirror's; any other URL (where a registry redirected to) as it is.
    fn url(&self, url: &str) -> String {
        match url.strip_prefix(HUB_ORIGIN) {
            Some(path) if path.starts_with('/') => format!("{}{path}", self.origin),
            _ => url.to_owned(),
        }
    }

    /// Whether the mirror has the manifest `reference` names.
    ///
    /// # Errors
    /// Why not: it did not answer, or what it answered.
    pub(super) fn has(&self, reference: &Reference) -> Result<(), Passed> {
        let url = format!(
            "{HUB_ORIGIN}/v2/{}/manifests/{}",
            reference.repository(),
            reference.manifest_id()
        );
        let request = HttpRequest {
            url,
            headers: vec![("Accept".to_owned(), ACCEPT.to_owned())],
        };
        match self.send(&request) {
            Ok(response) if response.status == 200 => Ok(()),
            Ok(response) => Err(Passed {
                why: format!("it answered {}", response.status),
                silent: false,
            }),
            Err(e) => Err(Passed {
                why: e.to_string(),
                silent: true,
            }),
        }
    }
}

impl Transport for Mirrored<'_> {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        self.session
            .send("GET", &self.url(&request.url), &request.headers, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::NoNetwork;

    #[test]
    fn only_docker_hubs_images_have_mirrors() {
        let hub = |text: &str| of_hub(&text.parse().unwrap());
        assert!(
            hub("alpine")
                && hub("docker.io/library/alpine:3")
                && hub(
                    "team/app@sha256:0000000000000000000000000000000000000000000000000000000000000000"
                )
        );
        assert!(!hub("ghcr.io/team/app") && !hub("localhost:5000/app"));
    }

    #[test]
    fn what_is_asked_of_docker_hub_is_asked_of_the_mirror_and_nothing_else_is() {
        let wire = crate::remote::GetOnly(Box::new(NoNetwork));
        let mirror = Mirrored::new(&wire, "http://mirror.test:5000");
        assert_eq!(mirror.host(), "mirror.test");
        assert_eq!(
            mirror.url("https://registry-1.docker.io/v2/library/alpine/manifests/3"),
            "http://mirror.test:5000/v2/library/alpine/manifests/3"
        );
        for other in [
            "https://cdn.docker.example/blob?sig=1",
            "https://registry-1.docker.io.evil.test/v2/",
            "https://ghcr.io/v2/team/app/manifests/1",
        ] {
            assert_eq!(mirror.url(other), other);
        }
    }
}
