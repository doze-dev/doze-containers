//! The protocol's rules against a fake runtime that records what it was asked and can be told to refuse: the
//! fake and the helpers here, the rules one by one in `rules`, and any sequence at all in `props`.

use std::collections::{BTreeMap, BTreeSet};

use doze_containers_proto::guest::{Answer, ContainerStats, Frame, LayerSource, Op, Request};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_runspec::ProcessSpec;

use crate::agent::Agent;
use crate::plan::{PLAN_LABEL, RunPlan, tests::spec};
use crate::runtime::Runtime;

#[derive(Debug, Default)]
struct Fake {
    prepared: BTreeSet<String>,
    /// Running process ids and the container of each.
    running: BTreeMap<u32, String>,
    frozen: BTreeSet<String>,
    next_pid: u32,
    calls: Vec<String>,
    /// Calls to refuse, by name.
    refuse: BTreeSet<&'static str>,
    oom: BTreeSet<String>,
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
    fn cpus(&self) -> u32 {
        2
    }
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
    fn start(
        &mut self,
        container: &str,
        spec: &ProcessSpec,
        plan: &RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault> {
        self.call(
            "start",
            format!(
                "{container} {:?} {} caps={}",
                spec.argv,
                stdio.0,
                plan.capabilities.len()
            ),
        )?;
        assert!(self.prepared.contains(container), "started without a root");
        assert!(
            !spec.labels.contains_key(PLAN_LABEL),
            "the plan label reached the runtime"
        );
        Ok(self.spawn(container))
    }
    fn exec(
        &mut self,
        container: &str,
        init: u32,
        spec: &ProcessSpec,
        _: &RunPlan,
        stdio: &StreamTicket,
    ) -> Result<u32, Fault> {
        self.call(
            "exec",
            format!("{container} {init} {:?} {}", spec.argv, stdio.0),
        )?;
        assert_eq!(
            self.running.get(&init).map(String::as_str),
            Some(container),
            "exec into a dead container"
        );
        Ok(self.spawn(container))
    }
    fn signal(&mut self, pid: u32, signal: i32) -> Result<(), Fault> {
        assert!(
            self.running.contains_key(&pid),
            "signal to a process that is gone"
        );
        self.call("signal", format!("{pid} {signal}"))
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
        })
    }
    fn oom(&mut self, container: &str) -> bool {
        self.oom.contains(container)
    }
    fn shutdown(&mut self) -> Result<(), Fault> {
        self.call("shutdown", String::new())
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
        spec: Box::new(spec(&["sh"])),
        stdio: ticket(t),
    }
}

fn exec(c: &str, t: &str) -> Op {
    Op::Exec {
        container: c.to_owned(),
        spec: Box::new(spec(&["ps"])),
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

mod edges;
mod props;
mod rules;
