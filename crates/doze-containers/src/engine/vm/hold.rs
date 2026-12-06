//! A hold on the VM for one request that uses its agent while perhaps nothing else keeps the VM up: `docker cp`
//! of a container that is not running, `volume rm`, `rm` of a stopped container.
//!
//! The rule is a start's (`Engine::start_locked`): the hold is taken before the agent, so every decision to stop
//! the VM ([`Engine::settle_vm`]) either came first, and the request waits for that stop and boots a VM of its
//! own, or comes after and finds the VM held. The hold is a value: dropping it lets go, on every path, and
//! stops the VM if its window is over with that.

use std::io;
use std::sync::Arc;

use doze_containers_proto::Fault;
use doze_fs::fs::Fs;

use crate::agent::{Agent, Duplex};
use crate::engine::Engine;
use crate::util::now_ms;

/// See the module documentation.
pub(crate) struct VmHold<F: Fs> {
    engine: Arc<Engine<F>>,
    agent: Arc<dyn Agent>,
}

impl<F: Fs> VmHold<F> {
    /// The agent of the VM this holds.
    pub(crate) fn agent(&self) -> &Arc<dyn Agent> {
        &self.agent
    }

    /// A stream of the agent's that keeps this hold for as long as it (or a half split from it) lives: an
    /// archive is read after the request that asked for it has been answered.
    pub(crate) fn stream(self, stream: Box<dyn Duplex>) -> Box<dyn Duplex> {
        Box::new(Held {
            stream,
            hold: Arc::new(self),
        })
    }
}

impl<F: Fs> Drop for VmHold<F> {
    fn drop(&mut self) {
        self.engine.release_vm();
    }
}

impl<F: Fs> Engine<F> {
    /// Holds the VM, then takes its agent, waking the VM if it sleeps.
    ///
    /// # Errors
    /// `wake-failed`; the hold is let go.
    pub(crate) fn hold_vm(self: &Arc<Self>) -> Result<VmHold<F>, Fault> {
        let _ = self.lock().vm.hold(now_ms());
        match self.agent() {
            Ok(agent) => Ok(VmHold {
                engine: Arc::clone(self),
                agent,
            }),
            Err(why) => {
                self.release_vm();
                Err(why)
            }
        }
    }

    /// Holds the VM if it is awake, and never wakes it: for work that is only worth doing on a VM that is up
    /// (the rest is left for the next wake). Whether the engine has an agent and the hold are one look under
    /// the engine's lock, as the taking away of the agent and the decision to stop are.
    pub(crate) fn hold_awake_vm(self: &Arc<Self>) -> Option<VmHold<F>> {
        let mut inner = self.lock();
        let agent = inner.agent.clone()?;
        let _ = inner.vm.hold(now_ms());
        Some(VmHold {
            engine: Arc::clone(self),
            agent,
        })
    }
}

/// A stream and the hold it keeps.
struct Held<F: Fs> {
    stream: Box<dyn Duplex>,
    hold: Arc<VmHold<F>>,
}

impl<F: Fs> io::Read for Held<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }
}

impl<F: Fs> io::Write for Held<F> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

impl<F: Fs> Duplex for Held<F> {
    fn split(&self) -> io::Result<Box<dyn Duplex>> {
        Ok(Box::new(Self {
            stream: self.stream.split()?,
            hold: Arc::clone(&self.hold),
        }))
    }
    fn close_write(&self) {
        self.stream.close_write();
    }
    fn close(&self) {
        self.stream.close();
    }
}
