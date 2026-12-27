//! `engine.settings` and `engine.configure`: the settings a person changes, as kept (`crate::settings`, one
//! file) and as in force.
//!
//! Neither wakes or stops anything. A change is checked whole before any of it is kept; then:
//!
//! - the VM's size waits for the VM's next start (the helper is told the size to start with; a VM that is up keeps
//!   its own, and the view says `restart`);
//! - the proxy and the insecure registries are in force for the next request to a registry
//!   (`settings::outbound`), the mirrors for the next pull;
//! - the address range is where the next network without a subnet of its own is cut from. Networks that exist
//!   keep theirs.
//!
//! No event follows a change: no view a client is sent shows a setting (the warm window, which `EngineView`
//! shows, has its own op and event).

use std::sync::PoisonError;

use doze_containers_proto::control::{Configure, SettingsView};
use doze_containers_proto::labels;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::ContainerRequest;
use doze_runspec::net::{Cidr, Pool};

use super::{Engine, fault};
use crate::settings::{Settings, keep, pool, registries};
use crate::state::{ContainerRecord, ImageRecord};
use crate::vmm::VmSize;
use crate::vmsize::BOOT_MB;

/// The size memory is given to the VM in (the agent's `memgrow`): a ceiling is whole blocks.
const BLOCK_MB: u32 = 128;

const NO_VM: &str = "there is no VM on a Linux host: containers use the machine's own memory and CPUs, so there \
                     is no size to set";

fn invalid(message: impl Into<String>) -> Fault {
    fault(ErrorCode::Invalid, message)
}

/// A memory ceiling a person gave, as kept: whole 128 MiB blocks, from what the VM starts with to the machine's
/// memory (`machine_mb`; 0 when that is not known, and then there is no most).
fn memory(mb: u32, machine_mb: u32) -> Result<u32, Fault> {
    let most = if machine_mb == 0 {
        u32::MAX
    } else {
        machine_mb
    };
    if mb < BOOT_MB || mb > most {
        let to = if machine_mb == 0 {
            String::new()
        } else {
            format!(" to {machine_mb} MiB (this machine's memory)")
        };
        return Err(invalid(format!(
            "the engine's memory can be from {BOOT_MB} MiB (what its VM starts with){to}; {mb} MiB is not"
        )));
    }
    Ok((mb / BLOCK_MB * BLOCK_MB).max(BOOT_MB))
}

fn cpus(n: u32, machine: u32) -> Result<u32, Fault> {
    if n > machine {
        return Err(invalid(format!(
            "the engine can have from 1 to {machine} CPUs (this machine's cores); {n} is not"
        )));
    }
    Ok(n)
}

/// The size the next VM starts with: the kept setting, else the daemon's (its flag, or its size for this Mac).
pub(super) fn size_of(kept: &Settings, config: &crate::config::Config) -> VmSize {
    VmSize {
        memory_mb: kept.memory_mb.unwrap_or(config.memory_mb),
        cpus: kept.cpus.unwrap_or(config.cpus),
    }
}

/// `change` applied to `kept`, checked: nothing of `kept` has changed when it is refused.
fn apply(
    kept: &mut Settings,
    change: Configure,
    config: &crate::config::Config,
) -> Result<(), Fault> {
    let mut next = kept.clone();
    // On a Linux host there is no size to set; taking a setting back (0) asks for nothing, and is not refused.
    let sizes = |n: Option<u32>| n.is_some_and(|n| n > 0);
    if (sizes(change.memory_mb) || sizes(change.cpus)) && config.hosted {
        return Err(invalid(NO_VM));
    }
    if let Some(mb) = change.memory_mb {
        next.memory_mb = match mb {
            0 => None,
            mb => Some(memory(mb, config.machine_memory_mb)?),
        };
    }
    if let Some(n) = change.cpus {
        next.cpus = match n {
            0 => None,
            n => Some(cpus(n, config.machine_cpus)?),
        };
    }
    if let Some(proxy) = &change.proxy {
        next.proxy = crate::proxy::checked(proxy, &kept.proxy).map_err(invalid)?;
    }
    if let Some(mirrors) = &change.mirrors {
        next.mirrors = registries::mirrors(mirrors).map_err(invalid)?;
    }
    if let Some(insecure) = &change.insecure {
        next.insecure = registries::insecure(insecure).map_err(invalid)?;
    }
    if let Some(range) = &change.address_pool {
        next.address_pool = match range.trim() {
            "" => None,
            range => Some(pool::parse(range).map_err(invalid)?.to_string()),
        };
    }
    *kept = next;
    Ok(())
}

impl<F: Fs> Engine<F> {
    /// The settings as kept.
    pub(crate) fn kept(&self) -> Settings {
        self.settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Changes the kept settings: `change` works on a copy, which is written to `settings.json` and only then
    /// taken as kept and told to what reads settings (the helper's next size, the way out to registries), all
    /// under the settings' lock: one change at a time, so two that change different fields both stay, and what
    /// is in force is what the last change kept, never an earlier one's told late.
    ///
    /// # Errors
    /// `change`'s own refusal, or `host` when the file cannot be written: nothing has changed then.
    pub(crate) fn keep_settings(
        &self,
        change: impl FnOnce(&mut Settings) -> Result<(), Fault>,
    ) -> Result<Settings, Fault> {
        let mut kept = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
        let mut next = kept.clone();
        change(&mut next)?;
        if next != *kept {
            keep(&self.fs, &self.config, &next)?;
            *kept = next.clone();
        }
        // Neither takes a lock that is held while settings are asked for (`Outbound` never runs a program
        // under its own).
        self.vmm.set_size(self.size_kept(&next));
        self.vmm.set_full_flush(next.full_flush);
        self.outbound.set(&next);
        drop(kept);
        Ok(next)
    }

    fn size_kept(&self, kept: &Settings) -> VmSize {
        size_of(kept, &self.config)
    }

    /// The size the next VM starts with: the kept setting, else the daemon's (its flag, or its size for this Mac).
    pub(crate) fn vm_size_next(&self) -> VmSize {
        self.size_kept(&self.kept())
    }

    /// The size containers have now: the VM's that is up (as it was started), else the next one's.
    pub(crate) fn vm_size(&self) -> VmSize {
        self.vmm
            .size()
            .filter(|_| self.vmm.running())
            .unwrap_or_else(|| self.vm_size_next())
    }

    /// The pools the next network without a subnet of its own is cut from.
    pub(crate) fn pools(&self) -> Vec<Pool> {
        match self.kept().address_pool.and_then(|p| pool::parse(&p).ok()) {
            Some(range) => pool::pools(&range),
            None => pool::own(self.config.hosted),
        }
    }

    /// The proxy's variables as a container is given them, in force now: none with no proxy. A proxy on this
    /// Mac's loopback is named as a container reaches the Mac (`host.docker.internal`). Password and all: this
    /// goes to a process that starts, never into a record, a view or a log.
    fn proxy_env_now(&self) -> Vec<(String, String)> {
        let alias = (!self.config.hosted).then_some("host.docker.internal");
        self.outbound.in_force().env(alias)
    }

    /// The names of the proxy variables a new container is to be given at each start: those of the proxy in
    /// force, when the setting says containers get it, each unless the request or its image sets that variable
    /// already. The engine's own builder (BuildKit fetches what the engine does not hold itself) is given every
    /// one whenever a proxy is in force, whatever the setting says of containers.
    pub(crate) fn proxy_names(
        &self,
        image: &ImageRecord,
        request: &ContainerRequest,
    ) -> Vec<String> {
        let own = labels::is_managed(&request.labels);
        if !own && !self.kept().proxy.containers {
            return Vec::new();
        }
        let of_image = self.image_config(image).ok();
        let sets = |list: &[String], name: &str| {
            list.iter()
                .any(|e| e.split_once('=').map_or(e.as_str(), |(n, _)| n) == name)
        };
        let image_sets = |name: &str| of_image.as_ref().is_some_and(|c| sets(&c.config.env, name));
        self.proxy_env_now()
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| !image_sets(name) && !sets(&request.env, name))
            .collect()
    }

    /// What a container's process is started from: its request as recorded, and the proxy variables its record
    /// names, with the values of the proxy in force now. The one place the proxy's address, which may hold a
    /// password, meets a container; every start, exec and probe plans from this and not from the record.
    ///
    /// Its CPU limits are brought within the VM it starts in, which may have fewer CPUs than when it was made
    /// (`cpufit.rs`): a container that exists keeps starting.
    pub(crate) fn request_to_run(&self, record: &ContainerRecord) -> ContainerRequest {
        self.request_to_run_noting(record).0
    }

    /// [`Engine::request_to_run`], and what had to be changed of the container's CPU limits, in words for its
    /// log.
    pub(crate) fn request_to_run_noting(
        &self,
        record: &ContainerRecord,
    ) -> (ContainerRequest, Option<String>) {
        let mut request = self.as_binds(&record.request);
        let fitted = super::cpufit::fit(&mut request.resources, self.vm_size().cpus);
        // The setting is asked now as well as when the container was made: turned off since, the proxy is no
        // longer given (the engine's own builder gets it whatever the setting says of containers).
        let given = labels::is_managed(&request.labels) || self.kept().proxy.containers;
        if record.proxy_env.is_empty() || !given {
            return (request, fitted);
        }
        for (name, value) in self.proxy_env_now() {
            if record.proxy_env.contains(&name) {
                request.env.push(format!("{name}={value}"));
            }
        }
        (request, fitted)
    }

    /// The ranges the machine's own are held against: where new networks come from, and every network there is.
    fn ranges(&self, kept: &Settings) -> Vec<Cidr> {
        let mut ranges = pool::in_force(kept.address_pool.as_deref(), self.config.hosted);
        let inner = self.lock();
        for network in &inner.store.net.state.networks {
            if let Some(subnet) = network.ipv4.as_ref().map(|s| s.subnet.network())
                && !ranges.iter().any(|r| r.covers(&subnet))
            {
                ranges.push(subnet);
            }
        }
        ranges
    }

    /// The CPUs the engine decides for this machine when no count is kept: the daemon's own choice (its flag, or
    /// four fifths of the cores), and on a Linux host, where there is no VM, the machine's.
    #[must_use]
    pub fn cpus_auto(&self) -> u32 {
        if self.config.hosted {
            self.config.machine_cpus
        } else {
            self.config.cpus
        }
    }

    /// `engine.settings`: every setting, as kept and as in force. Wakes nothing.
    pub fn settings_view(&self) -> SettingsView {
        let kept = self.kept();
        let config = &self.config;
        // What the VM that is up has: with no VM up (asleep, or a Linux host) there is no "now" to say.
        let running = !config.hosted && self.vmm.running();
        let (next, now) = (self.size_kept(&kept), self.vmm.size());
        let now = now.filter(|_| running);
        let own = pool::own_range(config.hosted);
        SettingsView {
            memory_mb: kept.memory_mb,
            memory_auto_mb: if config.hosted {
                config.machine_memory_mb
            } else {
                config.memory_mb
            },
            memory_now_mb: now.map(|s| s.memory_mb),
            memory_host_mb: config.machine_memory_mb,
            cpus: kept.cpus,
            cpus_auto: Some(self.cpus_auto()),
            cpus_host: config.machine_cpus,
            cpus_now: now.map(|s| s.cpus),
            restart: now.is_some_and(|now| now != next),
            sized: !config.hosted,
            proxy: crate::proxy::shown(&kept.proxy),
            proxy_now: self.outbound.in_force().https.map(|a| a.shown()),
            overlaps: pool::overlaps(&self.ranges(&kept), &(config.machine_routes)()),
            mirrors: kept.mirrors,
            insecure: kept.insecure,
            address_pool: kept.address_pool.unwrap_or_else(|| own.to_owned()),
            address_pool_default: own.to_owned(),
        }
    }

    /// `engine.configure`: changes the fields that are there, keeps them, and answers every setting. Wakes
    /// nothing and stops nothing.
    ///
    /// # Errors
    /// `invalid`, saying which setting cannot be and why (nothing is changed then); `host` when the settings
    /// cannot be written.
    pub fn configure(&self, change: Configure) -> Result<SettingsView, Fault> {
        self.keep_settings(|kept| apply(kept, change, &self.config))?;
        Ok(self.settings_view())
    }
}

#[cfg(test)]
mod tests {
    use super::{cpus, memory};

    #[test]
    fn memory_is_whole_blocks_between_the_boot_size_and_the_machine() {
        assert_eq!(memory(2048, 16384).unwrap(), 2048);
        assert_eq!(memory(16384, 16384).unwrap(), 16384);
        assert_eq!(memory(5000, 16384).unwrap(), 4992, "whole 128 MiB blocks");
        let low = memory(2047, 16384).unwrap_err().message;
        assert!(
            low.contains("from 2048 MiB") && low.contains("to 16384 MiB"),
            "{low}"
        );
        assert!(low.contains("2047 MiB is not"), "{low}");
        assert!(memory(16385, 16384).is_err());
        // A machine whose memory is not known has no most.
        assert_eq!(memory(1 << 20, 0).unwrap(), 1 << 20);
        assert!(
            !memory(1, 0)
                .unwrap_err()
                .message
                .contains("this machine's memory")
        );
    }

    #[test]
    fn cpus_are_between_one_and_the_machines_cores() {
        assert_eq!(cpus(1, 8).unwrap(), 1);
        assert_eq!(cpus(8, 8).unwrap(), 8);
        let over = cpus(9, 8).unwrap_err().message;
        assert!(
            over.contains("from 1 to 8 CPUs") && over.contains("9 is not"),
            "{over}"
        );
    }
}
