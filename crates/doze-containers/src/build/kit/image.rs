//! The builder's image: upstream `moby/buildkit` from Docker Hub, pinned by digest here and nowhere else. Moving
//! it is a reviewed change of these lines (the version beside the digest, both from the registry), and the test
//! below holds their shape. A company mirror is given with the daemon's `--builder-image`.

/// BuildKit's version, as its release names it.
pub const VERSION: &str = "v0.35.1";

/// The image's index (every platform), by digest.
pub const IMAGE: &str = "docker.io/moby/buildkit@sha256:baf6138eb8c37644800c7c913fba051e840ebb9ba13eaf92d92ef9a1712d0b4c";

/// The same release built to run without root (`<version>-rootless`), by digest: for a Linux host, where a
/// privileged container would be root on the machine itself.
pub const ROOTLESS_IMAGE: &str = "docker.io/moby/buildkit@sha256:7d02292556e66feea6d2d89b7ec143503b57e4f59a4efc6b7ece8547e4d3e5be";

/// The name the image is shown under in `docker images`, beside its digest.
pub const SHOWN_AS: &str = "moby/buildkit:v0.35.1";
/// The same, for [`ROOTLESS_IMAGE`].
pub const ROOTLESS_SHOWN_AS: &str = "moby/buildkit:v0.35.1-rootless";

/// The image the builder runs by default: the rootless one on a Linux host (no VM between it and the machine), the
/// one that runs as root in the VM.
#[must_use]
pub fn pinned(rootless: bool) -> &'static str {
    if rootless { ROOTLESS_IMAGE } else { IMAGE }
}

/// The tag a pinned image is shown under.
#[must_use]
pub fn shown_as(rootless: bool) -> &'static str {
    if rootless {
        ROOTLESS_SHOWN_AS
    } else {
        SHOWN_AS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn well_formed(reference: &str) -> bool {
        let Some((name, digest)) = reference.split_once("@sha256:") else {
            return false;
        };
        name == "docker.io/moby/buildkit"
            && digest.len() == 64
            && digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    #[test]
    fn the_pins_are_whole_digests_of_moby_buildkit_and_the_version_is_named_beside_them() {
        assert!(well_formed(IMAGE), "{IMAGE}");
        assert!(well_formed(ROOTLESS_IMAGE), "{ROOTLESS_IMAGE}");
        assert_ne!(IMAGE, ROOTLESS_IMAGE);
        let numbers = VERSION.strip_prefix('v').unwrap_or_default();
        assert_eq!(numbers.split('.').count(), 3, "{VERSION}");
        assert!(
            numbers.split('.').all(|n| n.parse::<u32>().is_ok()),
            "{VERSION}"
        );
        assert_eq!(SHOWN_AS, format!("moby/buildkit:{VERSION}"));
        assert_eq!(
            ROOTLESS_SHOWN_AS,
            format!("moby/buildkit:{VERSION}-rootless")
        );
        assert!(IMAGE.parse::<doze_oci::Reference>().is_ok());
    }
}
