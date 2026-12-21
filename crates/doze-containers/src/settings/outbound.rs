//! The settings the engine's way out to registries reads before each request: the proxy in force and the
//! registries whose certificates are not checked. The engine keeps one, tells it each change, and hands it to its
//! wire (`Wire::outward`); the wire asks it per request, so a change is in force for the next download.
//!
//! The system's proxy is asked by running a program (`proxy::system`), which is never done with this one's lock
//! held: a request to a registry listed as insecure, or a change of settings, does not wait on it. While one
//! request asks, the others take what the system said last; and when the system does not answer, what it said
//! last stands.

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
    /// What is in force by what the system said last, and when (`system` mode only).
    found: Option<(Instant, InForce)>,
    /// A request is asking the system now.
    asking: bool,
}

/// See the module's note.
pub struct Outbound {
    system: fn() -> Option<InForce>,
    fresh: Duration,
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
    pub fn new(system: fn() -> Option<InForce>, settings: &Settings) -> Arc<Self> {
        Self::fresh_for(system, settings, FRESH)
    }

    /// [`Outbound::new`] with how long what the system said is taken as still so.
    fn fresh_for(
        system: fn() -> Option<InForce>,
        settings: &Settings,
        fresh: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            system,
            fresh,
            kept: Mutex::new(Kept {
                proxy: settings.proxy.clone(),
                insecure: settings.insecure.clone(),
                found: None,
                asking: false,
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
        let (proxy, last) = {
            let mut kept = self.kept();
            if kept.proxy.mode != ProxyMode::System {
                return in_force(&kept.proxy, InForce::default);
            }
            if let Some((at, found)) = &kept.found
                && (kept.asking || at.elapsed() < self.fresh)
            {
                return found.clone();
            }
            kept.asking = true;
            let last = kept.found.as_ref().map(|(_, found)| found.clone());
            (kept.proxy.clone(), last)
        };
        // The lock is not held here: the system is asked by running a program.
        let said = (self.system)();
        let mut kept = self.kept();
        kept.asking = false;
        let found = match (said, last) {
            (Some(system), _) => in_force(&proxy, || system),
            (None, Some(last)) => last,
            (None, None) => in_force(&proxy, InForce::default),
        };
        // A setting changed meanwhile is not answered for by what was asked under the one before.
        if kept.proxy == proxy {
            kept.found = Some((Instant::now(), found.clone()));
        }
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

    fn corp() -> Option<InForce> {
        Some(InForce {
            http: None,
            https: Address::parse("http://ana:pw@proxy.corp.test:3128").ok(),
            direct: vec![".corp.test".into()],
        })
    }

    #[test]
    fn a_system_that_stops_answering_leaves_what_it_said_last() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        fn once() -> Option<InForce> {
            if ASKED.fetch_add(1, Ordering::SeqCst) == 0 {
                corp()
            } else {
                None
            }
        }
        // Nothing said is fresh: every request asks.
        let out = Outbound::fresh_for(once, &Settings::default(), Duration::ZERO);
        let hub = "https://registry-1.docker.io/v2/";
        let first = out.proxy_for(hub);
        assert_eq!(first.as_deref(), Some("http://ana:pw@proxy.corp.test:3128"));
        assert_eq!(out.proxy_for(hub), first, "no answer: the last one stands");
        assert_eq!(out.proxy_for(hub), first);
        assert_eq!(
            ASKED.load(Ordering::SeqCst),
            3,
            "and it is asked again each time"
        );
        // A system that never answered: no proxy.
        fn never() -> Option<InForce> {
            None
        }
        let silent = Outbound::new(never, &Settings::default());
        assert_eq!(silent.proxy_for(hub), None);
    }

    #[test]
    fn nothing_waits_on_the_system_but_the_request_that_asks_it() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static ASKING: AtomicBool = AtomicBool::new(false);
        static LET_GO: AtomicBool = AtomicBool::new(false);
        fn slow() -> Option<InForce> {
            ASKING.store(true, Ordering::SeqCst);
            while !LET_GO.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
            corp()
        }
        let mut settings = Settings {
            insecure: vec!["reg.test:5000".into()],
            ..Settings::default()
        };
        let out = Outbound::new(slow, &settings);
        let asker = {
            let out = Arc::clone(&out);
            std::thread::spawn(move || out.in_force())
        };
        while !ASKING.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        // The system is being asked and has not answered: these would wait for ever under its lock.
        assert!(out.insecure("reg.test:5000"));
        settings.insecure.clear();
        out.set(&settings);
        assert!(!out.insecure("reg.test:5000"));
        LET_GO.store(true, Ordering::SeqCst);
        assert!(asker.join().unwrap().https.is_some());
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
