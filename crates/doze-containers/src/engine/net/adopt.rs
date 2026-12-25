//! The networks of a VM that is gone or new, and of one a daemon came back to.

use std::sync::Arc;

use doze_containers_proto::guest::{Answer, Op};
use doze_fs::fs::Fs;

use crate::agent::Agent;
use crate::engine::{Engine, Inner};

impl<F: Fs> Engine<F> {
    /// The VM is gone (or new): nothing has an address, the agent holds no bridge and no rules.
    pub(crate) fn net_reset(&self, inner: &mut Inner<F>) {
        inner.store.net.state.endpoints.clear();
        inner.store.net.state.published.clear();
        inner.guest_nets.clear();
        inner.policy_sent = None;
        inner.uplink = None;
        crate::engine::written(inner.store.save_net(false), "the networks");
    }

    /// Which bridges the agent has, asked of it.
    pub(crate) fn net_adopt_networks(&self, agent: &Arc<dyn Agent>) {
        if let Ok(Answer::Networks(held)) = agent.call(Op::NetworkList) {
            self.lock().guest_nets = held.iter().map(|n| n.spec.name.clone()).collect();
        }
    }

    /// A daemon came back to a VM that kept running: which bridges the agent has is asked, not assumed, and the
    /// firewall is sent again once (what the last daemon sent is not known).
    pub(crate) fn net_adopt(self: &Arc<Self>, agent: &Arc<dyn Agent>) {
        let running = {
            let mut inner = self.lock();
            let running: Vec<String> = inner
                .runtime
                .iter()
                .filter(|(_, r)| r.ticket.is_some())
                .map(|(id, _)| id.clone())
                .collect();
            let known: Vec<String> = inner
                .store
                .net
                .state
                .endpoints
                .iter()
                .map(|e| e.container.clone())
                .collect();
            for id in known.into_iter().filter(|c| !running.contains(c)) {
                inner.store.net.state.remove_container(&id);
            }
            running
        };
        self.uplink(agent);
        let _ = self.firewall(agent);
        // The listeners of published ports lived in the daemon that is gone: they are opened again. For every
        // container that runs, not only those that publish a port: its name is claimed in the same step, and one
        // started without a published port lost its name and the listeners at it until its next start.
        let published: Vec<(String, String, Vec<doze_runspec::net::Published>)> = {
            let inner = self.lock();
            let of = |id: &String| {
                inner
                    .store
                    .net
                    .state
                    .published
                    .iter()
                    .filter(|p| p.container == *id)
                    .cloned()
                    .collect::<Vec<_>>()
            };
            inner
                .store
                .containers
                .values()
                .filter(|c| running.contains(&c.id))
                .map(|c| (c.id.clone(), c.name.clone(), of(&c.id)))
                .collect()
        };
        for (id, name, ports) in published {
            let _ = self.open_ports(&id, &name, &ports);
        }
    }
}
