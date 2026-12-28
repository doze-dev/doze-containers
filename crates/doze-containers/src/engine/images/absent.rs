//! What a registry's "no" to a pull means for the image that was asked for: there is no such image, or no such version
//! of it, or it is somebody's. Registries answer in their own terms (a 401 for a name that is not there, so that
//! nobody learns which private names are), and a person who mistyped a name was told to log in.
//!
//! Only about the manifest, the first thing a pull asks for: a registry that has it and then refuses a layer has the
//! image, and its answer is told as it is.

use doze_containers_proto::{ErrorCode, Fault};
use doze_oci::Reference;

use super::likely;
use super::mirrors::of_hub;
use crate::engine::fault;
use crate::remote::Refusal;

/// What the registry said no with.
pub(super) enum No<'a> {
    /// It has no such manifest (404).
    Unknown,
    /// It wants a login, or this one may not see it.
    Refused(&'a Refusal),
}

/// The image's name as a person writes it, without its version: `postgres`, `team/app`, `ghcr.io/team/app`.
fn name_of(image: &Reference) -> String {
    let whole = image.familiar();
    let named = whole.split('@').next().unwrap_or_default();
    let version = image.tag().map(|tag| format!(":{tag}"));
    let name = version.and_then(|version| named.strip_suffix(version.as_str()));
    name.unwrap_or(named).to_owned()
}

fn told(message: String, hint: String) -> Fault {
    let mut fault = fault(ErrorCode::Registry, message);
    fault.hint = Some(hint);
    fault
}

/// `no`, said of `image`; `None` when the registry's own answer says it best (it limits requests, the login is wrong).
/// With it, whether the registry's refusal still stands as one: a login could be the answer.
pub(super) fn said(image: &Reference, no: &No<'_>) -> Option<(Fault, bool)> {
    let name = name_of(image);
    let whole = image.familiar();
    match (no, of_hub(image)) {
        (No::Unknown, true) => Some((no_version(image, &name), false)),
        (No::Unknown, false) => {
            let short = whole.split_once('/').map_or(whole.as_str(), |(_, n)| n);
            let message = format!("{} has no image \"{short}\"", image.registry());
            Some((
                told(message, "check the name and the version".into()),
                false,
            ))
        }
        (No::Refused(Refusal::WantsLogin | Refusal::NoAccess), true) if !name.contains('/') => {
            // An official image: they are for everybody, so a refusal is a name that is not there. Unless it is one
            // everybody knows: then something else is wrong, and the refusal is told as it is.
            if likely::is_known(&name) {
                return None;
            }
            let message = format!("there is no image \"{name}\" on Docker Hub");
            Some((told(message, spelling(&name)), false))
        }
        (No::Refused(Refusal::WantsLogin), true) => {
            let message = format!("there is no image \"{name}\" on Docker Hub, or it is private");
            let hint = format!(
                "{}. If it is private: `docker login`, then `docker pull {whole}`",
                spelling(&name)
            );
            Some((told(message, hint), true))
        }
        (No::Refused(Refusal::NoAccess), true) => {
            let message = format!(
                "there is no image \"{name}\" on Docker Hub, or this login may not read it"
            );
            Some((told(message, spelling(&name)), true))
        }
        // Another registry may want a login of everybody, for whatever it has. Whoever asked, `docker pull` is what
        // sends the login: a client of the control protocol has none to send.
        (No::Refused(refusal @ Refusal::WantsLogin), false) => {
            let host = image.endpoint_host();
            let hint = format!("run `docker login {host}`, then `docker pull {whole}`");
            Some((told(refusal.sentence(host), hint), true))
        }
        (No::Refused(_), _) => None,
    }
}

/// Docker Hub has the image and not this version of it.
fn no_version(image: &Reference, name: &str) -> Fault {
    let page = if name.contains('/') {
        format!("https://hub.docker.com/r/{name}/tags")
    } else {
        format!("https://hub.docker.com/_/{name}/tags")
    };
    let hint = format!("its versions are at {page}");
    match (image.digest(), image.tag()) {
        (Some(digest), _) => told(
            format!("{name} has no image with the digest {digest}"),
            hint,
        ),
        // What a name without a version stands for, which not every image has.
        (None, Some("latest") | None) => told(
            format!("{name} has no version \"latest\""),
            format!("write the one you want, as {name}:VERSION; {hint}"),
        ),
        (None, Some(tag)) => told(format!("{name} has no version {tag}"), hint),
    }
}

fn spelling(name: &str) -> String {
    match likely::meant(name) {
        Some(image) => format!("check the spelling; did you mean {image}?"),
        None => "check the spelling".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each answer, for an image of each kind: what is said, and whether a login could be the answer.
    #[test]
    fn a_no_is_said_of_the_image_that_was_asked_for() {
        let said = |image: &str, no: No<'_>| {
            super::said(&image.parse().unwrap(), &no)
                .map(|(fault, login)| (fault.message, fault.hint.unwrap_or_default(), login))
        };
        let row =
            |message: &str, hint: &str, login| Some((message.to_owned(), hint.to_owned(), login));
        let pin = format!("sha256:{}", "0".repeat(64));
        let table = [
            (
                said("postgrs:18", No::Refused(&Refusal::WantsLogin)),
                row(
                    "there is no image \"postgrs\" on Docker Hub",
                    "check the spelling; did you mean postgres?",
                    false,
                ),
            ),
            (
                said("billing", No::Refused(&Refusal::NoAccess)),
                row(
                    "there is no image \"billing\" on Docker Hub",
                    "check the spelling",
                    false,
                ),
            ),
            // Docker Hub has it: that it refuses is something else.
            (said("postgres:18", No::Refused(&Refusal::WantsLogin)), None),
            (
                said("team/app:2", No::Refused(&Refusal::WantsLogin)),
                row(
                    "there is no image \"team/app\" on Docker Hub, or it is private",
                    "check the spelling. If it is private: `docker login`, then `docker pull team/app:2`",
                    true,
                ),
            ),
            (
                said("team/app:2", No::Refused(&Refusal::NoAccess)),
                row(
                    "there is no image \"team/app\" on Docker Hub, or this login may not read it",
                    "check the spelling",
                    true,
                ),
            ),
            (
                said("ghcr.io/team/app:2", No::Refused(&Refusal::WantsLogin)),
                row(
                    "ghcr.io wants a login, or has no such repository",
                    "run `docker login ghcr.io`, then `docker pull ghcr.io/team/app:2`",
                    true,
                ),
            ),
            (
                said("ghcr.io/team/app:2", No::Refused(&Refusal::NoAccess)),
                None,
            ),
            (said("team/app:2", No::Refused(&Refusal::WrongLogin)), None),
            (
                said("postgres:18", No::Refused(&Refusal::Limited(Some(3)))),
                None,
            ),
            (
                said("postgres:188", No::Unknown),
                row(
                    "postgres has no version 188",
                    "its versions are at https://hub.docker.com/_/postgres/tags",
                    false,
                ),
            ),
            (
                said("team/app", No::Unknown),
                row(
                    "team/app has no version \"latest\"",
                    "write the one you want, as team/app:VERSION; its versions are at \
                     https://hub.docker.com/r/team/app/tags",
                    false,
                ),
            ),
            (
                said(&format!("postgres:18@{pin}"), No::Unknown),
                row(
                    &format!("postgres has no image with the digest {pin}"),
                    "its versions are at https://hub.docker.com/_/postgres/tags",
                    false,
                ),
            ),
            (
                said("localhost:5000/team/app:2", No::Unknown),
                row(
                    "localhost:5000 has no image \"team/app:2\"",
                    "check the name and the version",
                    false,
                ),
            ),
        ];
        for (got, want) in table {
            assert_eq!(got, want);
        }
    }
}
