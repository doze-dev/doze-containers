//! The VM's uplink: what its own interface got from the Mac (address, router, resolvers), waited for once and
//! kept for the next boot; on a Linux host, the host's resolvers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Op, UplinkInfo};
use doze_fs::fs::Fs;

use crate::agent::Agent;
use crate::engine::Engine;

impl<F: Fs> Engine<F> {
    /// What the VM's own interface got from the Mac: its address, the router (which is the Mac) and the
    /// resolvers. The lease arrives some 100 to 500 ms after the VM starts, on the Mac's schedule; a start that
    /// comes before it waits for it here, once, for at most two seconds, and goes on without if there is none.
    pub(crate) fn uplink(self: &Arc<Self>, agent: &Arc<dyn Agent>) -> UplinkInfo {
        if let Some(known) = self.lock().uplink.clone() {
            return known;
        }
        // A Linux host has no lease: its resolvers are read from it, as Docker reads them.
        if self.config.hosted {
            let info = UplinkInfo {
                resolvers: crate::host::resolvers(),
                ..UplinkInfo::default()
            };
            self.lock().uplink = Some(info.clone());
            return info;
        }
        // The lease of the last boot, if there was one: the Mac gives the same router and resolvers every time,
        // so a container is started with those at once and the real lease is looked at when it comes. Only the
        // very first boot of a data directory waits (`UX.md`, row D20, the cold wake: nothing waits on DHCP that need not).
        let path = self.config.state().join("uplink.json");
        let cached: Option<UplinkInfo> = doze_fs::fs::read_file(&self.fs, &path)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(cached) = cached.filter(|c| c.address.is_some() && self.config.net) {
            self.lock().uplink = Some(cached.clone());
            let (engine, agent) = (Arc::clone(self), Arc::clone(agent));
            let _ = std::thread::Builder::new()
                .name("lease".into())
                .stack_size(128 * 1024)
                .spawn(move || {
                    let real = engine.await_lease(&agent);
                    if real.address.is_some() {
                        engine.lock().uplink = Some(real);
                        // The VM's own address is in the rules: sent again only if it is not what was assumed.
                        let _ = engine.firewall(&agent);
                    }
                });
            return cached;
        }
        self.await_lease(agent)
    }

    /// Asks the agent for the lease until it has one (or has given up, or the VM has no network device), for at
    /// most two seconds, and keeps it for the next boot.
    fn await_lease(&self, agent: &Arc<dyn Agent>) -> UplinkInfo {
        let until = Instant::now() + Duration::from_secs(2);
        let mut last = UplinkInfo::default();
        while Instant::now() < until {
            match agent.call(Op::Uplink) {
                Ok(Answer::Uplink(info)) => last = info,
                _ => break,
            }
            if last.address.is_some()
                || last.failed.is_some()
                || last.interface.is_empty()
                || !self.config.net
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if last.address.is_some() {
            self.lock().uplink = Some(last.clone());
            if let Ok(bytes) = serde_json::to_vec(&last) {
                // A cache of the last lease: not flushed (a power cut only makes the next boot wait for DHCP).
                let _ = crate::state::write_soft(
                    &self.fs,
                    &self.config.state().join("uplink.json"),
                    &bytes,
                );
            }
        }
        last
    }
}
