//! One scenario: its steps through the model and, each that the model accepts, through the agent; then the
//! questions, then everything taken down again.

use std::collections::BTreeMap;
use std::net::IpAddr;

use doze_containers_proto::StreamTicket;
use doze_containers_proto::guest::Op;
use doze_guest::client::engine::spec_of;
use doze_oci::ImageConfig;
use doze_runspec::net::{NetPlan, Policy, policy};
use doze_runspec::{ContainerRequest, Error, Facts, Host, NetworkMode, RunPlan};
use serde_json::Value;

use super::net_compare::Scene;
use super::net_replay::{self, World};
use super::{Report, checks, strings, text};
use crate::{Agent, shell};

/// What every container runs: the recording's TCP echo on 8080, an NTP server for the UDP question, and a
/// sleep.
const SERVE: &str =
    "nc -lk -p 8080 -e /bin/cat & ntpd -n -l -p 127.0.0.1 >/dev/null 2>&1 & exec sleep 600";

/// The container that stands for the engine host: in the agent's own namespace.
pub(crate) const HOST_VIEW: &str = "doze-rs-hostview";

pub(crate) struct Running {
    pub(crate) stdio: StreamTicket,
}

pub(crate) struct Stage<'a> {
    pub(crate) agent: &'a mut Agent,
    pub(crate) case: &'a Value,
    pub(crate) engine: &'a Value,
    pub(crate) world: World,
    pub(crate) running: BTreeMap<String, Running>,
    networks: Vec<String>,
    unnamed: u32,
    pub(crate) outside: bool,
}

fn host_address(engine: &Value) -> IpAddr {
    text(&engine["host_address"]).parse().unwrap()
}

impl Stage<'_> {
    pub(crate) fn scene(&self) -> Scene<'_> {
        Scene {
            case: self.case,
            engine: self.engine,
            world: &self.world,
        }
    }

    pub(crate) fn rules(&self) -> Policy {
        policy(&self.world.state, &[host_address(self.engine)])
    }

    fn call(&mut self, op: Op, what: &str, report: &mut Report) -> bool {
        let outcome = self
            .agent
            .call(op)
            .map(|_| "done".to_owned())
            .unwrap_or_else(|fault| fault.message);
        report.same(&format!("agent: {what}"), "done", outcome.as_str());
        outcome == "done"
    }

    /// Makes in the agent every network of the model that it does not have yet.
    fn networks(&mut self, report: &mut Report) {
        // A network the scenario removed again has no recorded id, and the bridge's name is made from the id.
        for network in self
            .world
            .state
            .networks
            .iter_mut()
            .filter(|n| n.id.is_empty())
        {
            self.unnamed += 1;
            network.id = format!("{:012x}", self.unnamed);
        }
        let missing: Vec<_> = self
            .world
            .state
            .networks
            .iter()
            .filter(|n| !self.networks.contains(&n.name))
            .map(spec_of)
            .collect();
        for spec in missing {
            let name = spec.name.clone();
            if self.call(
                Op::NetworkCreate(spec),
                &format!("network-create {name}"),
                report,
            ) {
                self.networks.push(name);
            }
        }
    }

    fn run_plan(&self, name: &str, net: NetPlan) -> RunPlan {
        let made = &self.world.boxes[name];
        let request = ContainerRequest {
            command: Some(shell(SERVE)),
            hostname: (!made.hostname.is_empty()).then(|| made.hostname.clone()),
            domainname: (!made.domainname.is_empty()).then(|| made.domainname.clone()),
            network_mode: made.mode.clone(),
            ..ContainerRequest::default()
        };
        let host = Host {
            container_id: made.id.clone(),
            hostname: text(&self.engine["host_hostname"]).to_owned(),
            ..Host::default()
        };
        let facts = Facts {
            cpus: self.agent.capabilities.cpus,
            resolv_conf: text(&self.engine["host_resolv_conf"]).as_bytes(),
            ..Facts::default()
        };
        let plan = RunPlan::new(&ImageConfig::default(), &request, &host, facts);
        let mut plan = plan
            .unwrap_or_else(|e| panic!("{name}: the run plan: {e}"))
            .with_net(net);
        // A container in another's network is given that container's host name by the engine (Docker copies
        // it into the new container's configuration); its `/etc` files are the other's, which is the agent's doing.
        if let NetworkMode::Container(other) = &made.mode
            && let Some(owner) = self.world.boxes.get(other)
        {
            let short: String = owner.id.chars().take(12).collect();
            plan.process.hostname = if owner.hostname.is_empty() {
                short
            } else {
                owner.hostname.clone()
            };
        }
        plan
    }

    fn start(&mut self, name: &str, report: &mut Report) {
        let net = self.scene().plan(&self.world.boxes[name]);
        let plan = self.run_plan(name, net);
        self.agent.prepare(name);
        let stdio = self.agent.ticket();
        let outcome = self
            .agent
            .client
            .start(name, plan, &stdio)
            .map(|_| "started".to_owned())
            .unwrap_or_else(|f| f.message);
        report.same(&format!("agent: start {name}"), "started", outcome.as_str());
        if outcome == "started" {
            self.running.insert(name.to_owned(), Running { stdio });
        } else {
            self.agent.release(name);
        }
    }

    fn stop(&mut self, name: &str) {
        if let Some(running) = self.running.remove(name) {
            self.agent.signal(name, 9, true);
            let _ = self.agent.client.wait_exit(&running.stdio);
            self.agent.release(name);
        }
    }

    /// `docker network connect`, after the model has done it: the new interface, the routes and `/etc/hosts`
    /// as the plan now has them.
    fn connect(&mut self, network: &str, name: &str, report: &mut Report) {
        let plan = self.scene().plan(&self.world.boxes[name]);
        let Some(interface) = plan
            .interfaces
            .iter()
            .find(|i| i.network == network)
            .cloned()
        else {
            report.same(
                &format!("agent: connect {name} to {network}"),
                "an interface in the plan",
                "none",
            );
            return;
        };
        let op = Op::NetworkConnect {
            container: name.to_owned(),
            interface,
            routes: plan.routes.clone(),
            hosts: plan.hosts.clone(),
            resolv_conf: plan.resolv_conf.clone(),
        };
        self.call(op, &format!("network-connect {name} {network}"), report);
    }

    fn disconnect(
        &mut self,
        network: &str,
        name: &str,
        interface: Option<String>,
        report: &mut Report,
    ) {
        let plan = self.scene().plan(&self.world.boxes[name]);
        let Some(interface) = interface else { return };
        let op = Op::NetworkDisconnect {
            container: name.to_owned(),
            interface,
            routes: plan.routes.clone(),
            hosts: plan.hosts.clone(),
            resolv_conf: plan.resolv_conf.clone(),
        };
        self.call(op, &format!("network-disconnect {name} {network}"), report);
    }

    /// After every step: the firewall for the state as it is, and every running container's names.
    fn settle(&mut self, report: &mut Report) {
        let rules = self.rules();
        self.call(Op::Firewall { policy: rules }, "firewall", report);
        let views: Vec<_> = {
            let scene = self.scene();
            let own = self.running.keys().filter_map(|name| {
                let made = self.world.boxes.get(name)?;
                let private = matches!(made.mode, NetworkMode::Bridge | NetworkMode::Named(_));
                scene
                    .plan(made)
                    .dns
                    .filter(|_| private)
                    .map(|view| (name.clone(), view))
            });
            own.collect()
        };
        for (name, view) in views {
            self.call(
                Op::DnsReplace {
                    container: name.clone(),
                    view,
                },
                &format!("dns-replace {name}"),
                report,
            );
        }
    }

    fn interface_of(&self, name: &str, network: &str) -> Option<String> {
        let made = self.world.boxes.get(name)?;
        let found = self
            .world
            .state
            .endpoints
            .iter()
            .find(|e| e.container == made.id && e.network == network);
        found.map(|e| e.interface.clone())
    }

    /// One recorded step: through the model, which must accept or refuse it as the engine did, and then, if
    /// accepted, through the agent.
    fn step(&mut self, at: usize, step: &Value, report: &mut Report) {
        let args = strings(&step["args"]);
        let kind = text(&step["kind"]);
        let before = (kind == "disconnect")
            .then(|| self.interface_of(&args[1], &args[0]))
            .flatten();
        let outcome: Result<(), Error> = match kind {
            "net" => self.world.create_network(&args, self.case),
            "run" => self.world.run(&args[0], &args[1..], self.case),
            "connect" => self.world.connect(&args, self.case),
            "disconnect" => {
                let id = self.world.boxes[&args[1]].id.clone();
                self.world.state.disconnect(&id, &args[0]);
                Ok(())
            }
            "rm" => {
                self.world.remove(&args[0]);
                Ok(())
            }
            "netrm" => self.world.state.remove_network(&args[0]),
            other => panic!("unknown step {other}"),
        };
        let path = format!("step[{at}] {kind} {}", args.join(" "));
        report.same(
            &format!("{path}: refused"),
            &(step["exit_code"] != 0),
            &outcome.is_err(),
        );
        if outcome.is_err() || step["exit_code"] != 0 {
            return;
        }
        match kind {
            "net" => self.networks(report),
            "run" => self.start(&args[0], report),
            "connect" => {
                let plain: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
                let (network, name) = (
                    plain[plain.len() - 2].clone(),
                    plain[plain.len() - 1].clone(),
                );
                self.connect(&network, &name, report);
            }
            "disconnect" => self.disconnect(&args[0], &args[1], before, report),
            "rm" => self.stop(&args[0]),
            _ => {
                let name = args[0].clone();
                if self.call(
                    Op::NetworkRemove { name: name.clone() },
                    &format!("network-remove {name}"),
                    report,
                ) {
                    self.networks.retain(|held| *held != name);
                }
            }
        }
        self.settle(report);
    }

    /// Everything down again: containers, then networks, then the rules.
    fn take_down(&mut self, report: &mut Report) {
        let names: Vec<String> = self.running.keys().cloned().collect();
        for name in names {
            self.stop(&name);
        }
        for name in std::mem::take(&mut self.networks) {
            self.call(
                Op::NetworkRemove { name: name.clone() },
                &format!("network-remove {name} (taking down)"),
                report,
            );
        }
        self.call(
            Op::Firewall {
                policy: Policy::default(),
            },
            "firewall (empty)",
            report,
        );
    }
}

/// Replays one scenario and compares. The second value says whether any container was looked into.
pub(crate) fn scenario(
    agent: &mut Agent,
    case: &Value,
    engine: &Value,
    outside: bool,
) -> (Report, bool) {
    let mut report = Report {
        case: text(&case["name"]).to_owned(),
        ..Report::default()
    };
    let world = net_replay::world(case, engine);
    let mut stage = Stage {
        agent,
        case,
        engine,
        world,
        running: BTreeMap::new(),
        networks: Vec::new(),
        unnamed: 0,
        outside,
    };
    stage.networks(&mut report);
    for (at, step) in case["steps"].as_array().unwrap().iter().enumerate() {
        stage.step(at, step, &mut report);
    }
    let recorded: Vec<&String> = case["containers"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, c)| c["Running"] == true)
        .map(|(n, _)| n)
        .collect();
    let ours: Vec<&String> = stage.running.keys().collect();
    report.same("containers running", &recorded, &ours);
    let looked = checks::all(&mut stage, &mut report);
    stage.take_down(&mut report);
    (report, looked)
}
