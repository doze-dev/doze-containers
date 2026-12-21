//! The settings the engine's way out to registries reads before each request: the proxy in force and the
//! registries whose certificates are not checked. The engine keeps one, tells it each change, and hands it to its
//! wire (`Wire::outward`); the wire asks it per request, so a change is in force for the next download.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::control::{Proxy, ProxyMode};

use super::Settings;
use super::registries::is_insecure;
use crate::proxy::{InForce, Outward, in_force};

/// How long what the system said is taken as still so: a pull asks for each of its requests, and the system is
/// asked by running a program.
const FRESH: Duration = Duration::from_secs(5);

struct Kept {
    proxy: Proxy,
    insecure: Vec<String>,
    /// What the system said last, and when (`system` mode only).
    found: Option<(Instant, InForce)>,
}

/// See the module's note.
pub struct Outbound {
    system: fn() -> InForce,
    kept: Mutex<Kept>,
}

impl std::fmt::Debug for Outbound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Outbound")
    }
}

impl Outbound {
    /// What `settings` say, with `system` asked when the proxy setting is `system`.
    #[must_use]
    pub fn new(system: fn() -> InForce, settings: &Settings) -> Arc<Self> {
        Arc::new(Self {
            system,
            kept: Mutex::new(Kept {
                proxy: settings.proxy.clone(),
                insecure: settings.insecure.clone(),
                found: None,
            }),
        })
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The settings changed.
    pub fn set(&self, settings: &Settings) {
        let mut kept = self.kept();
        kept.proxy = settings.proxy.clone();
        kept.insecure = settings.insecure.clone();
        kept.found = None;
    }

    /// The proxy in force now.
    #[must_use]
    pub fn in_force(&self) -> InForce {
        let mut kept = self.kept();
        if kept.proxy.mode != ProxyMode::System {
            return in_force(&kept.proxy, self.system);
        }
        if let Some((at, found)) = &kept.found
            && at.elapsed() < FRESH
        {
            return found.clone();
        }
        let found = in_force(&kept.proxy, self.system);
        kept.found = Some((Instant::now(), found.clone()));
        found
    }
}

impl Outward for Outbound {
    fn proxy_for(&self, url: &str) -> Option<String> {
        self.in_force()
            .proxy_for(url)
            .map(crate::proxy::Address::whole)
    }

    fn insecure(&self, host: &str) -> bool {
        is_insecure(&self.kept().insecure, host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::Address;

    fn corp() -> InForce {
        InForce {
            http: None,
            https: Address::parse("http://ana:pw@proxy.corp.test:3128").ok(),
            direct: vec![".corp.test".into()],
        }
    }

    #[test]
    fn each_request_is_routed_by_the_settings_of_that_moment() {
        let mut settings = Settings::default();
        let out = Outbound::new(corp, &settings);
        let hub = "https://registry-1.docker.io/v2/";
        assert_eq!(
            out.proxy_for(hub).as_deref(),
            Some("http://ana:pw@proxy.corp.test:3128")
        );
        assert_eq!(out.proxy_for("https://git.corp.test/v2/"), None);
        assert_eq!(
            out.proxy_for("http://mirror.test/v2/"),
            None,
            "the system names none for http"
        );
        assert!(!out.insecure("reg.test:5000"));
        settings.proxy.mode = ProxyMode::Off;
        settings.insecure = vec!["reg.test:5000".into()];
        out.set(&settings);
        assert_eq!(out.proxy_for(hub), None, "off, at the next request");
        assert!(out.insecure("reg.test:5000") && !out.insecure("reg.test"));
        settings.proxy.mode = ProxyMode::Manual;
        settings.proxy.http = Some("http://p.test:1".into());
        settings.proxy.no_proxy = vec!["registry-1.docker.io".into()];
        out.set(&settings);
        assert_eq!(out.proxy_for(hub), None);
        assert_eq!(
            out.proxy_for("https://ghcr.io/v2/").as_deref(),
            Some("http://p.test:1")
        );
    }
}
