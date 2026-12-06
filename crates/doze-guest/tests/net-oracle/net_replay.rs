//! Replays a recorded scenario through the crate's network model: the same steps, on the same starting state.

use std::collections::BTreeMap;
use std::net::IpAddr;

use doze_runspec::net::{
    Cidr, ConnectRequest, Endpoint, IpamState, Link, Mac, NetState, Network, NetworkRequest,
    PortCursor, Subnet, default_pools, parse_route_table, publish,
};
use doze_runspec::{
    Error, HostPort, NetworkMode, PortMapping, Protocol, parse_expose, parse_port_spec,
};
use serde_json::Value;

use super::{strings, text};

/// A container as the scenario made it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Box {
    pub(crate) id: String,
    pub(crate) hostname: String,
    pub(crate) domainname: String,
    pub(crate) mode: NetworkMode,
    pub(crate) extra_hosts: Vec<String>,
    pub(crate) dns: Vec<String>,
    pub(crate) dns_search: Vec<String>,
    pub(crate) dns_options: Vec<String>,
    pub(crate) networks: Vec<String>,
    pub(crate) connect: ConnectRequest,
    pub(crate) ports: Vec<PortMapping>,
}

/// The model's side of a scenario.
#[derive(Debug)]
pub(crate) struct World {
    pub(crate) state: NetState,
    pub(crate) cursor: PortCursor,
    pub(crate) boxes: BTreeMap<String, Box>,
    pub(crate) host_routes: Vec<Cidr>,
    pub(crate) ipv6_pool: Option<Cidr>,
    pub(crate) ephemeral: (u16, u16),
}

fn subnet_of(config: &Value) -> Option<Subnet> {
    let aux = config["AuxiliaryAddresses"]
        .as_object()
        .into_iter()
        .flatten();
    Some(Subnet {
        subnet: text(&config["Subnet"]).parse().ok()?,
        gateway: text(&config["Gateway"]).parse().ok()?,
        ip_range: text(&config["IPRange"]).parse().ok(),
        aux_addresses: aux
            .filter_map(|(name, a)| Some((name.clone(), text(a).parse().ok()?)))
            .collect(),
    })
}

/// The engine's state before the scenario: its networks, and on the default bridge the containers of other
/// people that were there while the scenario ran.
pub(crate) fn world(case: &Value, engine: &Value) -> World {
    let mut state = NetState::default();
    for recorded in case["before"]["networks"].as_array().unwrap() {
        let name = text(&recorded["Name"]);
        let mut network = if name == "bridge" {
            Network::default_bridge()
        } else {
            Network::default()
        };
        network.name = name.to_owned();
        if name != "bridge" {
            network.id = name.to_owned();
        }
        let ranges: Vec<Subnet> = recorded["IPAM"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(subnet_of)
            .collect();
        network.ipv4 = ranges.iter().find(|s| s.subnet.is_ipv4()).cloned();
        network.ipv6 = ranges.iter().find(|s| !s.subnet.is_ipv4()).cloned();
        state.networks.push(network);
    }
    let others = case["bridge"]["Containers"].as_array().unwrap().iter();
    for (at, other) in others
        .filter(|c| !text(&c["Name"]).starts_with("doze-rs-"))
        .enumerate()
    {
        let address = text(&other["IPv4Address"])
            .split('/')
            .next()
            .unwrap()
            .parse()
            .ok();
        state.endpoints.push(Endpoint {
            container: format!("someone-else-{at}"),
            container_name: text(&other["Name"]).to_owned(),
            hostname: String::new(),
            network: "bridge".to_owned(),
            ipv4: address,
            ipv6: None,
            mac: Mac([2, 0, 0, 0, 0, 0]),
            aliases: Vec::new(),
            links: Vec::new(),
            gw_priority: 0,
            interface: "eth0".to_owned(),
            joined: 0,
        });
    }
    let routes = strings(&engine["host_routes"]).join("\n");
    let range = engine["ip_local_port_range"].as_array().unwrap();
    let port = |v: &Value| u16::try_from(v.as_u64().unwrap()).unwrap();
    World {
        state,
        cursor: PortCursor::default(),
        boxes: BTreeMap::new(),
        host_routes: parse_route_table(&routes),
        ipv6_pool: ipv6_pool(case),
        ephemeral: (port(&range[0]), port(&range[1])),
    }
}

/// The /48 the engine cuts IPv6 networks from is its own secret; it shows in the first network it made from it.
fn ipv6_pool(case: &Value) -> Option<Cidr> {
    let networks = case["networks"].as_object()?;
    let subnets = networks
        .values()
        .flat_map(|n| n["IPAM"].as_array().into_iter().flatten());
    let v6 = subnets
        .filter_map(|c| text(&c["Subnet"]).parse::<Cidr>().ok())
        .find(|c| !c.is_ipv4())?;
    Cidr::new(v6.address(), 48).map(|c| c.network())
}

fn pairs(list: &[String]) -> BTreeMap<String, String> {
    list.iter()
        .map(|kv| {
            kv.split_once('=')
                .map_or((kv.clone(), String::new()), |(k, v)| (k.into(), v.into()))
        })
        .collect()
}

impl World {
    /// `docker network create`.
    pub(crate) fn create_network(&mut self, args: &[String], case: &Value) -> Result<(), Error> {
        let mut request = NetworkRequest::default();
        let (mut options, mut labels, mut aux) = (Vec::new(), Vec::new(), Vec::new());
        let mut words = args.iter();
        while let Some(word) = words.next() {
            let mut value = || words.next().unwrap().clone();
            match word.as_str() {
                "--subnet" => request.subnets.push(value()),
                "--gateway" => request.gateways.push(value()),
                "--ip-range" => request.ip_ranges.push(value()),
                "--aux-address" => aux.push(value()),
                "-o" => options.push(value()),
                "--label" => labels.push(value()),
                "--internal" => request.internal = true,
                "--ipv6" => request.enable_ipv6 = true,
                "--attachable" => request.attachable = true,
                name => request.name = name.to_owned(),
            }
        }
        request.id = text(&case["networks"][&request.name]["Id"]).to_owned();
        (request.options, request.labels, request.aux_addresses) =
            (pairs(&options), pairs(&labels), pairs(&aux));
        let pools = default_pools();
        let ipam = IpamState {
            networks: &[],
            host_routes: &self.host_routes,
            pools: &pools,
            ipv6_pool: self.ipv6_pool,
        };
        self.state.create_network(&request, ipam).map(|_| ())
    }

    fn connect_flags(request: &mut ConnectRequest, flag: &str, value: &str) -> bool {
        match flag {
            "--ip" => request.ipv4 = Some(value.to_owned()),
            "--ip6" => request.ipv6 = Some(value.to_owned()),
            "--network-alias" | "--alias" => request.aliases.push(value.to_owned()),
            "--link" => request.links.push(Link::parse(value)),
            "--mac-address" => request.mac = Some(value.to_owned()),
            "--gw-priority" => request.gw_priority = value.parse().unwrap(),
            _ => return false,
        }
        true
    }

    fn parse_run(args: &[String]) -> Result<Box, Error> {
        let (mut made, mut publish_all, mut exposed) = (Box::default(), false, Vec::new());
        let mut words = args.iter();
        while let Some(flag) = words.next() {
            if flag == "-P" {
                publish_all = true;
                continue;
            }
            let value = words.next().unwrap();
            if Self::connect_flags(&mut made.connect, flag, value) {
                continue;
            }
            match flag.as_str() {
                "--network" => made.networks.push(value.clone()),
                "-h" => made.hostname.clone_from(value),
                "--domainname" => made.domainname.clone_from(value),
                "--dns" => made.dns.push(value.clone()),
                "--dns-search" => made.dns_search.push(value.clone()),
                "--dns-opt" => made.dns_options.push(value.clone()),
                "--add-host" => made.extra_hosts.push(value.clone()),
                "-p" => made.ports.extend(parse_port_spec(value)?),
                "--expose" => exposed.extend(parse_expose(value)?),
                other => panic!("the net replay does not know {other}"),
            }
        }
        made.mode = NetworkMode::parse(made.networks.first().map_or("", String::as_str));
        if publish_all {
            made.ports.extend(made_ports(&exposed));
        }
        Ok(made)
    }

    /// `docker run`: connect to each network in the order given, then bind the published ports. All or nothing.
    pub(crate) fn run(&mut self, name: &str, args: &[String], case: &Value) -> Result<(), Error> {
        let mut made = Self::parse_run(args)?;
        let recorded = text(&case["containers"][name]["Id"]);
        made.id = if recorded.is_empty() {
            format!("{name}-never-started")
        } else {
            recorded.to_owned()
        };
        if let NetworkMode::Container(other) = &made.mode
            && !self.boxes.contains_key(other)
        {
            return Err(Error::Invalid(format!(
                "joining network namespace of container: No such container: {other}"
            )));
        }
        let outcome = self.attach(name, &mut made, case);
        if outcome.is_err() {
            self.state.remove_container(&made.id);
            return outcome;
        }
        self.boxes.insert(name.to_owned(), made);
        Ok(())
    }

    fn attach(&mut self, name: &str, made: &mut Box, case: &Value) -> Result<(), Error> {
        if !matches!(made.mode, NetworkMode::Bridge | NetworkMode::Named(_)) {
            return Ok(());
        }
        let mut networks = if made.networks.is_empty() {
            vec!["bridge".to_owned()]
        } else {
            made.networks.clone()
        };
        // Given several networks at once, Docker attaches them in an order that changes from run to run; the
        // order it took this time shows in the interface names, and the replay takes the same.
        networks.sort_by_key(|network| recorded_interface(case, name, network));
        for (at, network) in networks.iter().enumerate() {
            let mut request = if at == 0 {
                made.connect.clone()
            } else {
                ConnectRequest::default()
            };
            request.container.clone_from(&made.id);
            request.container_name = name.to_owned();
            request.hostname.clone_from(&made.hostname);
            request.network.clone_from(network);
            request.random = recorded_mac(case, name, network);
            self.state.connect(&request)?;
        }
        self.seed_cursor(name, &made.ports, case);
        publish(
            &mut self.state,
            &mut self.cursor,
            &made.id,
            &made.ports,
            self.ephemeral,
        )
        .map(|_| ())
    }

    /// Where the engine's port counter stood is its own secret too: the first automatic port of each protocol in
    /// a scenario is taken from the recording, and every later one must follow from it.
    fn seed_cursor(&mut self, name: &str, ports: &[PortMapping], case: &Value) {
        for protocol in [Protocol::Tcp, Protocol::Udp] {
            let automatic = ports
                .iter()
                .filter(|p| p.protocol == protocol && p.host_port == HostPort::Any);
            let wanted: Vec<String> = automatic.map(PortMapping::container_key).collect();
            let slot = if protocol == Protocol::Tcp {
                &mut self.cursor.tcp
            } else {
                &mut self.cursor.udp
            };
            if wanted.is_empty() || slot.is_some() {
                continue;
            }
            let recorded = &case["containers"][name]["Ports"];
            let lowest = wanted
                .iter()
                .filter_map(|key| text(&recorded[key][0]["HostPort"]).parse::<u16>().ok())
                .min();
            *slot = lowest.map(|port| port - 1);
        }
    }

    /// `docker network connect [flags] NETWORK CONTAINER`.
    pub(crate) fn connect(&mut self, args: &[String], case: &Value) -> Result<(), Error> {
        let mut request = ConnectRequest::default();
        let mut words = args.iter();
        let mut rest = Vec::new();
        while let Some(word) = words.next() {
            if word.starts_with("--") {
                assert!(
                    Self::connect_flags(&mut request, word, words.next().unwrap()),
                    "{word}"
                );
            } else {
                rest.push(word.clone());
            }
        }
        let (network, name) = (&rest[0], &rest[1]);
        let made = self.boxes.get_mut(name).unwrap();
        request.container.clone_from(&made.id);
        request.container_name.clone_from(name);
        request.hostname.clone_from(&made.hostname);
        request.network.clone_from(network);
        request.random = recorded_mac(case, name, network);
        made.networks.push(network.clone());
        self.state.connect(&request).map(|_| ())
    }

    /// `docker rm -f`.
    pub(crate) fn remove(&mut self, name: &str) {
        if let Some(gone) = self.boxes.remove(name) {
            self.state.remove_container(&gone.id);
        }
    }

    /// The address a container sends from when it talks to `to`: its own on the network that holds `to`, or
    /// else the one its default route leaves by.
    pub(crate) fn source_for(&self, id: &str, to: IpAddr) -> Option<IpAddr> {
        let own = doze_runspec::net::ranked(&self.state, id);
        let same_family = |e: &&Endpoint| if to.is_ipv4() { e.ipv4 } else { e.ipv6 };
        let on_link = own.iter().find(|e| {
            self.state
                .network(&e.network)
                .is_some_and(|n| n.subnets().any(|s| s.subnet.contains(to)))
        });
        on_link
            .and_then(same_family)
            .or_else(|| own.iter().find_map(same_family))
    }
}

fn made_ports(exposed: &[String]) -> Vec<PortMapping> {
    exposed
        .iter()
        .map(|key| {
            let (port, protocol) = key.split_once('/').unwrap();
            PortMapping {
                host_ip: None,
                host_port: HostPort::Any,
                container_port: port.parse().unwrap(),
                protocol: if protocol == "udp" {
                    Protocol::Udp
                } else {
                    Protocol::Tcp
                },
            }
        })
        .collect()
}

/// The engine's random Ethernet address, used as the randomness the model is given: the model must then come
/// out with the very same address, which holds only if it treats the bits as the engine does.
fn recorded_mac(case: &Value, name: &str, network: &str) -> [u8; 6] {
    let recorded = text(&case["containers"][name]["Networks"][network]["MacAddress"]);
    recorded
        .parse::<Mac>()
        .map_or([0x02, 0, 0, 0, 0, 1], |mac| mac.0)
}

/// The name of the interface the recording shows for a container's attachment, if the container was looked at.
fn recorded_interface(case: &Value, name: &str, network: &str) -> String {
    let address = text(&case["containers"][name]["Networks"][network]["IPAddress"]);
    let links = case["probes"][name]["links"]
        .as_array()
        .into_iter()
        .flatten();
    let holds = |link: &&Value| {
        let addresses = link["addresses"].as_array().into_iter().flatten();
        addresses
            .into_iter()
            .any(|a| text(&a["address"]).split('/').next() == Some(address))
    };
    links
        .into_iter()
        .find(holds)
        .map_or(String::new(), |link| text(&link["name"]).to_owned())
}
