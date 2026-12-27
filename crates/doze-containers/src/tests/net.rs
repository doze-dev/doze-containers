//! Networking against the fake guest: what the agent is told and when, networks across a power cut, joining
//! another container's network, and a Linux host's own networks. Published ports are in `ports.rs`.

use std::sync::Arc;

use doze_containers_proto::ErrorCode;
use doze_containers_proto::control::Sleep;
use doze_fs::sim::SimFs;
use doze_runspec::net::NetworkRequest;
use doze_runspec::{ContainerRequest, NetworkMode, parse_port_spec};

use crate::engine::{CreateSpec, Engine};
use crate::testkit::{IMAGE, World, config, engine, eventually};

pub(super) fn up() -> (SimFs, Arc<World>, Arc<Engine<SimFs>>) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    (fs, world, engine)
}

pub(super) fn calls(world: &World, name: &str) -> usize {
    world
        .state
        .lock()
        .unwrap()
        .calls
        .iter()
        .filter(|c| *c == name)
        .count()
}

pub(super) fn on(
    engine: &Arc<Engine<SimFs>>,
    name: &str,
    network: NetworkMode,
    ports: &str,
    sleep: Sleep,
) -> String {
    let ports = if ports.is_empty() {
        Vec::new()
    } else {
        parse_port_spec(ports).unwrap()
    };
    let request = ContainerRequest {
        network_mode: network,
        ports,
        ..ContainerRequest::default()
    };
    let spec = CreateSpec {
        name: Some(name.into()),
        image: IMAGE.into(),
        request,
        sleep,
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    id
}

#[test]
fn a_container_gets_an_address_and_the_agent_is_told_only_what_changed() {
    let (_, world, engine) = up();
    let network = engine
        .network_create(NetworkRequest {
            name: "app".into(),
            ..NetworkRequest::default()
        })
        .unwrap();
    assert_eq!(network.id.len(), 64);
    assert_eq!(
        world.state.lock().unwrap().boots,
        0,
        "making a network does not wake the VM"
    );
    let a = on(
        &engine,
        "aa",
        NetworkMode::Named("app".into()),
        "",
        Sleep::Default,
    );
    assert_eq!(
        world.state.lock().unwrap().networks,
        vec!["app".to_owned()],
        "the bridge is made when a container needs it"
    );
    let firewalls = calls(&world, "firewall");
    assert_eq!(firewalls, 1, "the first policy is sent");
    let b = on(
        &engine,
        "bb",
        NetworkMode::Named("app".into()),
        "",
        Sleep::Default,
    );
    assert_eq!(calls(&world, "network-create"), 1, "and made once");
    assert_eq!(
        calls(&world, "firewall"),
        firewalls,
        "a second container without ports changes no rule"
    );
    assert!(
        calls(&world, "dns-replace") >= 1,
        "the first container is told the second's name"
    );
    assert_ne!(engine.net_of(&a).0[0].ipv4, engine.net_of(&b).0[0].ipv4);
    assert_eq!(
        engine.network_remove("app").unwrap_err().code,
        ErrorCode::Conflict,
        "a network in use stays"
    );
    world.exit(&a, 0);
    world.exit(&b, 0);
    eventually("the addresses are given back", || {
        engine.net_of(&a).0.is_empty() && engine.net_of(&b).0.is_empty()
    });
    engine.network_remove("app").unwrap();
    assert!(
        world.state.lock().unwrap().networks.is_empty(),
        "and its bridge goes with it"
    );
    assert_eq!(
        engine.network_remove("bridge").unwrap_err().code,
        ErrorCode::Invalid
    );
}

#[test]
fn networks_survive_a_power_cut_and_endpoints_do_not_outlive_the_vm() {
    let (fs, _world, engine) = up();
    engine
        .network_create(NetworkRequest {
            name: "kept".into(),
            ..NetworkRequest::default()
        })
        .unwrap();
    let id = on(
        &engine,
        "cc",
        NetworkMode::Named("kept".into()),
        "",
        Sleep::Default,
    );
    assert_eq!(engine.net_of(&id).0.len(), 1);
    let cut = doze_fs::sim::Cut {
        data: doze_fs::sim::DataCut::Zero,
        names: doze_fs::sim::NameCut::Random,
        seed: 7,
    };
    let again = crate::testkit::engine(&fs.power_cut(cut), &Arc::new(World::default()), config());
    again.resume();
    assert!(
        again.network_list().iter().any(|(n, ..)| n.name == "kept"),
        "a network that was acknowledged is there"
    );
    assert!(
        again.net_of(&id).0.is_empty(),
        "nothing has an address when no VM runs"
    );
}

/// Moby's refusal, in its words: a container that joins the network namespace of one that is not running.
#[test]
fn joining_the_network_of_a_container_that_is_not_running_is_refused_in_mobys_words() {
    let (_, world, engine) = up();
    let id = on(&engine, "ns", NetworkMode::Bridge, "", Sleep::Default);
    world.exit(&id, 127);
    eventually("the first container has exited", || {
        engine
            .lock()
            .store
            .containers
            .get(&id)
            .is_some_and(|c| c.phase == crate::state::Phase::Exited)
    });
    let spec = CreateSpec {
        name: Some("joiner".into()),
        image: IMAGE.into(),
        request: ContainerRequest {
            network_mode: NetworkMode::Container("ns".into()),
            ..ContainerRequest::default()
        },
        ..CreateSpec::default()
    };
    let joiner = engine.create(spec).unwrap().id;
    let refused = engine.start(&joiner).unwrap_err();
    assert_eq!(
        refused.message,
        "cannot join network namespace of a non running container: container ns is exited"
    );
    assert_eq!(refused.code, ErrorCode::Conflict);
}

/// A Linux host (`Config::hosted`): the default bridge is the engine's own (`dzc0`, 10.208.0.0/16) and so is a
/// new network's bridge (`dz-...`, 10.x), the agent gets the layers' host paths, and `host.docker.internal` is
/// the host at the default bridge's gateway, not a VM's router.
#[test]
fn on_a_linux_host_networks_layers_and_the_host_gateway_are_the_hosts_own() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut config = crate::config::Config::hosted(
        std::path::Path::new("/data"),
        std::path::Path::new("/run"),
        std::path::Path::new("/assets"),
    );
    config.idle_exit_ms = Some(0);
    let engine = crate::testkit::engine(&fs, &world, config);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let network = engine
        .network_create(NetworkRequest {
            name: "mine".into(),
            ..NetworkRequest::default()
        })
        .unwrap();
    assert!(
        network.bridge_name().starts_with("dz-"),
        "{}",
        network.bridge_name()
    );
    let subnet = network.ipv4.as_ref().unwrap().subnet.to_string();
    assert!(subnet.starts_with("10.2"), "{subnet}");
    let id = on(&engine, "web", NetworkMode::Bridge, "", Sleep::Default);
    let (endpoints, _) = engine.net_of(&id);
    assert!(
        endpoints[0]
            .ipv4
            .unwrap()
            .to_string()
            .starts_with("10.208."),
        "{endpoints:?}"
    );
    let state = world.state.lock().unwrap();
    assert!(
        state.layers.iter().all(|l| l.starts_with("/data/layers/")),
        "{:?}",
        state.layers
    );
    assert!(state.networks.iter().any(|n| n == "bridge"));
    let start = state.last_start.as_ref().unwrap().to_string();
    assert!(
        start.contains("host.docker.internal") && start.contains("10.208.0.1"),
        "{start}"
    );
    assert!(!start.contains("docker0"));
}

/// In the VM the Mac is the VM's router, under Docker Desktop's two names and Podman's, in every container's hosts
/// file; a name the container gives itself (`--add-host`) is its own, and `--network none` gets none of them.
#[test]
fn in_the_vm_the_three_names_of_the_mac_are_the_router_unless_given() {
    let (_, world, engine) = up();
    let last_start = || {
        let state = world.state.lock().unwrap();
        state.last_start.as_ref().unwrap().to_string()
    };
    on(&engine, "plain", NetworkMode::Bridge, "", Sleep::Default);
    let start = last_start();
    for name in [
        "host.docker.internal",
        "gateway.docker.internal",
        "host.containers.internal",
    ] {
        assert!(
            start.contains(&format!("192.168.64.1\\t{name}")),
            "{name}: {start}"
        );
    }
    let request = ContainerRequest {
        extra_hosts: vec!["gateway.docker.internal:10.1.2.3".into()],
        ..ContainerRequest::default()
    };
    let spec = CreateSpec {
        name: Some("given".into()),
        image: IMAGE.into(),
        request,
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    let start = last_start();
    assert!(
        start.contains("10.1.2.3\\tgateway.docker.internal"),
        "{start}"
    );
    assert!(
        !start.contains("192.168.64.1\\tgateway.docker.internal"),
        "{start}"
    );
    assert!(
        start.contains("192.168.64.1\\thost.docker.internal"),
        "{start}"
    );
    on(&engine, "none", NetworkMode::None, "", Sleep::Default);
    assert!(!last_start().contains("docker.internal"));
}

/// With `--dns` on the default bridge the container asks the servers it named itself: the agent is given a DNS view, so
/// it does not take the `resolv.conf`'s servers for the VM's own and answer in their place. The view names none of them:
/// what reaches it was sent to the router, and is the Mac's to answer.
#[test]
fn in_the_vm_the_servers_a_container_names_are_its_own_to_ask() {
    let (_, world, engine) = up();
    let network = |request: ContainerRequest, name: &str| {
        let spec = CreateSpec {
            name: Some(name.into()),
            image: IMAGE.into(),
            request,
            ..CreateSpec::default()
        };
        let id = engine.create(spec).unwrap().id;
        engine.start(&id).unwrap();
        let state = world.state.lock().unwrap();
        state.last_start.as_ref().unwrap()["plan"]["net"].clone()
    };
    let dns = vec!["172.17.0.9".to_owned()];

    let plain = network(ContainerRequest::default(), "plain");
    assert!(plain["dns"].is_null(), "{plain}");

    let bridge = ContainerRequest {
        dns: dns.clone(),
        ..ContainerRequest::default()
    };
    let named = network(bridge, "named");
    assert_eq!(named["resolv_conf"], "nameserver 172.17.0.9\n");
    assert_eq!(named["dns"]["upstream"], serde_json::json!([]), "{named}");
    assert_eq!(named["dns"]["forward"], true);

    // On a user network the container's server asks them for it.
    engine
        .network_create(NetworkRequest {
            name: "own".into(),
            ..NetworkRequest::default()
        })
        .unwrap();
    let own = ContainerRequest {
        dns: dns.clone(),
        network_mode: NetworkMode::Named("own".into()),
        ..ContainerRequest::default()
    };
    let own = network(own, "own-dns");
    assert_eq!(own["dns"]["upstream"], serde_json::json!(dns), "{own}");
}
