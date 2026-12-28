//! The protocol's rules against a fake runtime that records what it was asked and can be told to refuse: the
//! fake and the helpers here, the rules one by one in `rules`, and any sequence at all in `props`.

use std::collections::{BTreeMap, BTreeSet};

use doze_containers_proto::guest::{
    Answer, ContainerStats, Frame, LayerSource, Op, ProcessInfo, Request, VolumeListing,
};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_runspec::RunPlan;

use crate::agent::Agent;
use crate::plan::tests::plan;
use crate::runtime::Runtime;

#[derive(Debug, Default)]
struct Fake {
    prepared: BTreeSet<String>,
    /// Running process ids and the container of each.
    running: BTreeMap<u32, String>,
    frozen: BTreeSet<String>,
    /// The processes that hear no signal.
    deaf: BTreeSet<u32>,
    next_pid: u32,
    calls: Vec<String>,
    /// Calls to refuse, by name.
    refuse: BTreeSet<&'static str>,
    oom: BTreeSet<String>,
    /// What each `dial` asked to carry, in order.
    carried: Vec<crate::runtime::Carries>,
    /// The volumes that exist.
    volumes: BTreeSet<String>,
    /// Those of them that were made anonymous.
    anonymous: BTreeSet<String>,
    /// What each stream holds and has dropped, by ticket.
    streams: BTreeMap<String, (u64, u64)>,
    /// Whether the host's files are on the other side of a VM.
    remote: bool,
    /// The host binds told for each container's next start.
    host_binds: BTreeMap<String, crate::binds::HostBinds>,
}

impl Fake {
    fn call(&mut self, name: &'static str, detail: String) -> Result<(), Fault> {
        self.calls.push(format!("{name} {detail}"));
        if self.refuse.contains(name) {
            return Err(Fault::new(ErrorCode::Host, format!("{name} refused")));
        }
        Ok(())
    }

    fn spawn(&mut self, container: &str) -> u32 {
        self.next_pid += 1;
        self.running
            .insert(self.next_pid + 100, container.to_owned());
        self.next_pid + 100
    }
}

impl Runtime for Fake {
    fn prepare(
        &mut self,
        container: &str,
        layers: &[LayerSource],
        read_only: bool,
    ) -> Result<(), Fault> {
        self.call(
            "prepare",
            format!("{container} {} {read_only}", layers.len()),
        )?;
        assert!(
            self.prepared.insert(container.to_owned()),
            "prepared twice: {container}"
        );
        Ok(())
    }
    fn release(&mut self, container: &str) -> Result<(), Fault> {
        self.call("release", container.to_owned())?;
        assert!(
            !self.running.values().any(|c| c == container),
            "released while running"
        );
        assert!(
            self.prepared.remove(container),
            "released what was not prepared"
        );
        Ok(())
    }
    fn forget(&mut self, container: &str) {
        self.calls.push(format!("forget {container}"));
    }
    fn start(
        &mut self,
        container: &str,
        plan: &RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault> {
        let caps = plan.capabilities.len();
        self.call(
            "start",
            format!(
                "{container} {:?} {} caps={caps}",
                plan.process.argv, stdio.0
            ),
        )?;
        assert!(self.prepared.contains(container), "started without a root");
        Ok(self.spawn(container))
    }
    fn exec(
        &mut self,
        container: &str,
        init: u32,
        plan: &RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault> {
        self.call(
            "exec",
            format!("{container} {init} {:?} {}", plan.process.argv, stdio.0),
        )?;
        let known = self.running.get(&init).map(String::as_str);
        assert_eq!(known, Some(container), "exec into a dead container");
        Ok(self.spawn(container))
    }
    fn signal(&mut self, pid: u32, signal: i32) -> Result<(), Fault> {
        assert!(
            self.running.contains_key(&pid),
            "signal to a process that is gone"
        );
        self.call("signal", format!("{pid} {signal}"))
    }
    fn kill_after(
        &mut self,
        container: &str,
        pid: u32,
        patience: std::time::Duration,
    ) -> Result<(), Fault> {
        self.call(
            "kill_after",
            format!("{container} {pid} {}", patience.as_secs()),
        )
    }
    fn unheard(&mut self, pid: u32, signal: i32) -> Option<Vec<ProcessInfo>> {
        self.call("look", format!("{pid} {signal}")).ok()?;
        self.deaf.contains(&pid).then(|| {
            vec![ProcessInfo {
                pid,
                container_pid: 1,
                ppid: 1,
                uid: 0,
                gid: 0,
                state: "S".into(),
                tty: None,
                cpu_usec: 0,
                start_unix_secs: 0,
                command: vec!["bun".into()],
                stdio: None,
            }]
        })
    }
    fn signal_all(&mut self, container: &str, signal: i32) -> Result<(), Fault> {
        self.call("signal_all", format!("{container} {signal}"))
    }
    fn freeze(&mut self, container: &str, frozen: bool) -> Result<(), Fault> {
        self.call("freeze", format!("{container} {frozen}"))?;
        if frozen {
            assert!(self.frozen.insert(container.to_owned()), "frozen twice");
        } else {
            assert!(self.frozen.remove(container), "thawed what was not frozen");
        }
        Ok(())
    }
    fn resize(&mut self, stdio: &StreamTicket, cols: u16, rows: u16) -> Result<(), Fault> {
        self.call("resize", format!("{} {cols}x{rows}", stdio.0))
    }
    fn set_clock(&mut self, unix_nanos: u64) -> Result<(), Fault> {
        self.call("set_clock", unix_nanos.to_string())
    }
    fn stats(&mut self, container: &str) -> Result<ContainerStats, Fault> {
        self.call("stats", container.to_owned())?;
        Ok(ContainerStats {
            container: container.to_owned(),
            memory_bytes: 1,
            cpu_usec: 2,
            pids: 3,
            rx_bytes: None,
            tx_bytes: None,
            read_bytes: None,
            written_bytes: None,
        })
    }
    fn stream(&mut self, stdio: &StreamTicket) -> (u64, u64) {
        self.streams.get(&stdio.0).copied().unwrap_or((0, 0))
    }
    fn net(&mut self, call: crate::runtime::NetCall<'_>) -> Result<Answer, Fault> {
        use crate::runtime::NetCall;
        let (what, detail) = match &call {
            NetCall::Uplink => ("net_uplink", String::new()),
            NetCall::Create(spec) => ("net_create", spec.bridge.clone()),
            NetCall::Remove(spec) => ("net_remove", spec.bridge.clone()),
            NetCall::Connect {
                container,
                interface,
                ..
            } => ("net_connect", format!("{container} {}", interface.name)),
            NetCall::Disconnect {
                container,
                interface,
                ..
            } => ("net_disconnect", format!("{container} {interface}")),
            NetCall::Dns { container, .. } => ("net_dns", (*container).to_owned()),
            NetCall::Firewall(policy) => ("net_firewall", policy.networks.len().to_string()),
            NetCall::Dial {
                container,
                port,
                carries,
                ..
            } => {
                let udp = matches!(
                    carries,
                    crate::runtime::Carries::Udp | crate::runtime::Carries::UdpWithin(..)
                );
                self.carried.push(*carries);
                let detail = format!("{container} {port}{}", if udp { " udp" } else { "" });
                ("net_dial", detail)
            }
        };
        self.call(what, detail)?;
        Ok(match call {
            NetCall::Uplink => Answer::Uplink(doze_containers_proto::guest::UplinkInfo::default()),
            _ => Answer::Done {},
        })
    }

    fn volume_create(
        &mut self,
        name: &str,
        owner: (u32, u32),
        mode: u32,
        anonymous: bool,
    ) -> Result<(), Fault> {
        let mark = if anonymous { " anonymous" } else { "" };
        self.call(
            "volume_create",
            format!("{name} {}:{} {mode:o}{mark}", owner.0, owner.1),
        )?;
        if !self.volumes.insert(name.to_owned()) {
            return Err(Fault::new(ErrorCode::Unchanged, "exists"));
        }
        if anonymous {
            self.anonymous.insert(name.to_owned());
        }
        Ok(())
    }
    fn volume_anonymous(&mut self, name: &str) -> bool {
        self.anonymous.contains(name)
    }
    fn volume_remove(&mut self, name: &str) -> Result<(), Fault> {
        self.call("volume_remove", name.to_owned())?;
        if !self.volumes.remove(name) {
            return Err(Fault::new(ErrorCode::NotFound, "no such volume"));
        }
        self.anonymous.remove(name);
        Ok(())
    }
    fn volume_list(&mut self, sizes: bool) -> Result<(Vec<VolumeListing>, u64, u64), Fault> {
        self.call("volume_list", sizes.to_string())?;
        let one = |name: &String| VolumeListing {
            name: name.clone(),
            used_by: Vec::new(),
            bytes: sizes.then_some(4096),
            complete: true,
            anonymous: self.anonymous.contains(name),
        };
        Ok((self.volumes.iter().map(one).collect(), 1000, 600))
    }
    fn host_is_remote(&self) -> bool {
        self.remote
    }

    fn host(&mut self, call: crate::runtime::HostCall<'_>) -> Result<Answer, Fault> {
        use crate::runtime::HostCall;
        let (what, detail) = match &call {
            HostCall::ShareAdd(spec) => ("share_add", crate::binds::share_root(spec)),
            HostCall::ShareRemove(spec) => ("share_remove", crate::binds::share_root(spec)),
            HostCall::Binds { container, binds } => {
                self.host_binds
                    .insert((*container).to_owned(), (*binds).clone());
                return Ok(Answer::Done {});
            }
            HostCall::Sockets(paths) => ("sockets", paths.join(",")),
            HostCall::Ports {
                container, ports, ..
            } => {
                let named = ports.iter().map(|p| format!("{}={}", p.port, p.name));
                (
                    "ports",
                    format!("{container}:{}", named.collect::<Vec<_>>().join(",")),
                )
            }
            HostCall::Touch(paths) => ("touch", format!("{paths:?}")),
        };
        self.call(what, detail)?;
        Ok(match call {
            HostCall::Touch(paths) => Answer::Raised(doze_containers_proto::guest::Raised {
                files: u32::try_from(paths.iter().flatten().count()).unwrap_or(0),
                directories: 0,
                skipped: u32::try_from(paths.iter().filter(|p| p.is_none()).count()).unwrap_or(0),
            }),
            _ => Answer::Done {},
        })
    }

    fn oom(&mut self, container: &str) -> bool {
        self.oom.contains(container)
    }
    fn ops(&mut self, call: crate::runtime::OpsCall<'_>) -> Result<Answer, Fault> {
        ops::fake(self, &call)
    }
    fn shutdown(&mut self, patience: std::time::Duration) -> Result<(), Fault> {
        self.call("shutdown", patience.as_millis().to_string())
    }
}

fn layers(count: usize) -> Vec<LayerSource> {
    (0..count)
        .map(|n| LayerSource::Device {
            device: format!("/dev/vd{}", (b'a' + n as u8) as char),
        })
        .collect()
}

fn ticket(text: &str) -> StreamTicket {
    StreamTicket(text.to_owned())
}

fn ask(agent: &mut Agent<Fake>, op: Op) -> Result<Answer, Fault> {
    match agent.handle(Request { id: 9, op }) {
        Frame::Ok { id: 9, answer } => Ok(answer),
        Frame::Err { id: 9, fault } => Err(fault),
        other => panic!("not an answer to request 9: {other:?}"),
    }
}

fn prepare(c: &str) -> Op {
    Op::Prepare {
        container: c.to_owned(),
        layers: layers(2),
        read_only: false,
    }
}

fn start(c: &str, t: &str) -> Op {
    Op::Start {
        container: c.to_owned(),
        plan: Some(Box::new(plan(&["sh"]))),
        stop_signal: 15,
        stop_secs: 0,
        stdio: ticket(t),
    }
}

fn exec(c: &str, t: &str) -> Op {
    Op::Exec {
        container: c.to_owned(),
        plan: Some(Box::new(plan(&["ps"]))),
        stdio: ticket(t),
    }
}

fn started(answer: Result<Answer, Fault>) -> u32 {
    match answer {
        Ok(Answer::Started { pid }) => pid,
        other => panic!("not started: {other:?}"),
    }
}

fn code(answer: Result<Answer, Fault>) -> ErrorCode {
    answer.unwrap_err().code
}

/// A running process ends as it would on the system, and the agent is told, this process first: when it is
/// its container's first process the pid namespace dies and takes the container's other processes with it,
/// and the container's frozen cgroup is left with nothing in it (a paused container can be killed), which the
/// next start makes anew, unfrozen. The agent's answers, one for each process that ended.
fn end(
    agent: &mut Agent<Fake>,
    pid: u32,
    status: crate::runtime::ExitStatus,
) -> Vec<Option<Frame>> {
    let Some(container) = agent.runtime().running.remove(&pid) else {
        return Vec::new();
    };
    let first = matches!(
        agent.phase(&container),
        Some(crate::agent::Phase::Running { pid: p, .. }) if p == pid
    );
    let mut pids = vec![pid];
    if first {
        let fake = agent.runtime();
        fake.frozen.remove(&container);
        let rest: Vec<u32> = fake
            .running
            .iter()
            .filter(|(_, c)| **c == container)
            .map(|(p, _)| *p)
            .collect();
        for p in &rest {
            fake.running.remove(p);
        }
        pids.extend(rest);
    }
    pids.into_iter().map(|p| gone(agent, p, status)).collect()
}

/// `pid` ends with no output left to deliver: reaped, and its exit told at once.
fn gone(agent: &mut Agent<Fake>, pid: u32, status: crate::runtime::ExitStatus) -> Option<Frame> {
    let ticket = agent.reaped(pid)?;
    agent.exited(&ticket, status)
}

mod dial;
mod edges;
mod host;
mod net;
mod ops;
mod props;
mod rules;
mod volumes;
