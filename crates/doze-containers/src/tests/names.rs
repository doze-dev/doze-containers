//! `.doze` names for containers, through the engine against the fake guest and a registry of the test's own: a
//! container that publishes a port is named on start, keeps its name while it sleeps (its port is still held), shows
//! it in its view, and gives it up when it is removed; one that publishes nothing is named too; a kill of the engine
//! leaves nothing that is served (pid liveness, shown with a child process standing in for a killed daemon).

use doze_containers_proto::control::Sleep;
use doze_runspec::NetworkMode;

use super::net::on;
use super::ports::{PORTS, free_port};
use doze_fs::sim::SimFs;

use crate::testkit::{World, config, engine, eventually};

fn zone() -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "dzc-names-engine-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_published_container_is_named_while_it_holds_its_port_and_not_after_rm() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = zone();
    let (fs, world) = (SimFs::new(), std::sync::Arc::new(World::default()));
    let engine = engine(
        &fs,
        &world,
        crate::config::Config {
            names_home: Some(home.clone()),
            ..config()
        },
    );
    engine
        .pull(crate::testkit::IMAGE, None, &mut |_| {})
        .unwrap();
    let registry = doze_names::Registry::open(&home, "test");
    let port = free_port();
    let id = on(
        &engine,
        "web",
        NetworkMode::Bridge,
        &format!("{port}:80"),
        Sleep::After(0),
    );
    let entry = registry.lookup("web.containers.doze").unwrap();
    assert_eq!(entry.owner, "doze-containers");
    assert_eq!(entry.pid, i64::from(std::process::id()));
    // The front door's route: a listener of the engine on 127.0.0.1 here (no zone network), not the published port.
    assert!(entry.target.starts_with("127.0.0.1:"), "{}", entry.target);
    assert_ne!(entry.target, format!("127.0.0.1:{port}"));
    let view = engine.view(&engine.inspect(&id).unwrap());
    assert_eq!(view.hostname.as_deref(), Some("web.containers.doze"));
    // The front door's first connection finds the web port (no dial port to probe with in the fake guest: port 80
    // by its number) and is carried there.
    let front: u16 = entry.target.rsplit_once(':').unwrap().1.parse().unwrap();
    assert_eq!(super::ports::ask(front).unwrap(), b"pong");
    let view = engine.view(&engine.inspect(&id).unwrap());
    assert_eq!(view.names[0].port, Some(80));

    // Asleep, it still holds its port, and so its name.
    eventually("it is put to sleep", || {
        engine.inspect(&id).unwrap().asleep && world.running().is_empty()
    });
    assert!(registry.lookup("web.containers.doze").is_some());

    // One that publishes nothing is named too.
    let quiet = on(&engine, "quiet", NetworkMode::Bridge, "", Sleep::Default);
    assert!(registry.lookup("quiet.containers.doze").is_some());
    let view = engine.view(&engine.inspect(&quiet).unwrap());
    assert_eq!(view.hostname.as_deref(), Some("quiet.containers.doze"));
    assert_eq!(view.names.len(), 1);
    // Nothing listens there: the front door is told so in words.
    let target = registry.lookup("quiet.containers.doze").unwrap().target;
    let front: u16 = target.rsplit_once(':').unwrap().1.parse().unwrap();
    let said = String::from_utf8(super::ports::ask(front).unwrap()).unwrap();
    assert!(
        said.starts_with("HTTP/1.1 502") && said.contains("no port of this container answers http"),
        "{said}"
    );

    engine.remove(&id, true, false).unwrap();
    assert!(registry.lookup("web.containers.doze").is_none());
}

#[test]
fn a_name_whose_holder_was_killed_is_not_served() {
    let home = zone();
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let file = format!(
        r#"{{"web.containers.doze": {{"ip": "127.0.0.1", "pid": {}, "owner": "doze-containers", "tier": "qualified", "target": "127.0.0.1:8080"}}}}"#,
        child.id()
    );
    std::fs::write(home.join(doze_names::registry::FILE_NAME), file).unwrap();
    let registry = doze_names::Registry::open(&home, "test");
    assert!(registry.lookup("web.containers.doze").is_some());
    // `kill -9`: the engine runs no shutdown hook, and the name goes with its pid.
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(registry.lookup("web.containers.doze").is_none());
    assert!(registry.front_target("web.containers.doze").is_none());
}

#[test]
fn a_container_that_asks_trusts_the_doze_root_and_one_that_does_not_is_unchanged() {
    let home = zone();
    std::fs::create_dir_all(home.join("ca")).unwrap();
    let root = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
    std::fs::write(doze_names::ca_root_file(&home), root).unwrap();
    let (fs, world) = (SimFs::new(), std::sync::Arc::new(World::default()));
    let engine = engine(
        &fs,
        &world,
        crate::config::Config {
            names_home: Some(home),
            ..config()
        },
    );
    let mut labels = std::collections::BTreeMap::new();
    assert_eq!(engine.root_to_trust(&labels), None);
    labels.insert("dev.doze.ca".to_owned(), "true".to_owned());
    assert_eq!(engine.root_to_trust(&labels).as_deref(), Some(root));
    labels.insert("dev.doze.ca".to_owned(), "false".to_owned());
    assert_eq!(engine.root_to_trust(&labels), None);
    // Without a home, nothing to trust.
    let bare = crate::testkit::engine(&SimFs::new(), &world, config());
    labels.insert("dev.doze.ca".to_owned(), "1".to_owned());
    assert_eq!(bare.root_to_trust(&labels), None);
}

/// The agent carries a container's connection to the zone's block through the helper (`doze_guest::zone`, and
/// `vmm/hostlooprequest.swift`'s `hostZoneNet`); the block must be the one doze gives `.doze` names on a Mac.
#[test]
fn the_agents_zone_block_is_doze_names_block_on_a_mac() {
    use std::net::Ipv4Addr;
    let mac = doze_names::pool::VIRTUAL;
    for third in 0..=255u8 {
        for fourth in [2u8, 100, 254] {
            let ip = Ipv4Addr::new(198, 19, third, fourth);
            assert_eq!(doze_guest::zone::contains(ip), mac.in_pool(ip), "{ip}");
        }
    }
    for outside in [Ipv4Addr::new(198, 18, 0, 2), Ipv4Addr::new(198, 20, 0, 2)] {
        assert!(
            !doze_guest::zone::contains(outside) && !mac.in_pool(outside),
            "{outside}"
        );
    }
}

/// Where the zone's network runs, the network daemon translates only connections to a name's own address, so the
/// front door's route must name that address and a port registered for it: a route at the gateway itself could not
/// be reached (https by name timed out on a real Mac, 9 Dec). The translated network here is loopback's stand-in
/// (`TRANSLATED_LOOPBACK`: the gateway 127.0.0.1, names on other 127.0.x.y addresses).
#[test]
fn where_names_are_translated_the_front_doors_route_is_the_names_own_address_and_a_registered_port()
{
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = zone();
    std::fs::write(
        home.join(doze_names::listen::NETD_SERVING_FILE),
        std::process::id().to_string(),
    )
    .unwrap();
    let (fs, world) = (SimFs::new(), std::sync::Arc::new(World::default()));
    let engine = engine(
        &fs,
        &world,
        crate::config::Config {
            names_home: Some(home.clone()),
            ..config()
        },
    );
    let registry = doze_names::Registry::open(&home, crate::engine::names::OWNER)
        .with_net(doze_names::pool::TRANSLATED_LOOPBACK);
    *engine.names_lock() = crate::engine::names::Names::with(Some(registry.clone()));
    engine
        .pull(crate::testkit::IMAGE, None, &mut |_| {})
        .unwrap();
    let id = on(&engine, "web", NetworkMode::Bridge, "", Sleep::Default);
    let entry = registry.lookup("web.containers.doze").unwrap();
    assert_ne!(entry.ip, "127.0.0.1", "an address of its own");
    let (ip, public) = entry.target.rsplit_once(':').unwrap();
    assert_eq!(
        ip, entry.ip,
        "the route is the name's own address, not the gateway"
    );
    let private = *entry
        .ports
        .get(public)
        .expect("the route's port is registered");
    // The network daemon would carry it to the private port at the gateway: the front door's listener answers there
    // (that nothing in the fake container listens is its answer's to give).
    let said = String::from_utf8(super::ports::ask(private).unwrap()).unwrap();
    assert!(said.starts_with("HTTP/1.1 "), "{said}");
    engine.remove(&id, true, false).unwrap();
    assert!(registry.lookup("web.containers.doze").is_none());
}

/// Names turned on while containers run: the next list has each name at an address of its own, its ports registered
/// there; asked again nothing moves; and one asleep is renewed without waking.
#[test]
fn a_container_started_before_names_worked_is_named_by_the_next_list() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = zone();
    let (fs, world) = (SimFs::new(), std::sync::Arc::new(World::default()));
    let engine = engine(
        &fs,
        &world,
        crate::config::Config {
            names_home: Some(home.clone()),
            ..config()
        },
    );
    let registry = doze_names::Registry::open(&home, crate::engine::names::OWNER)
        .with_net(doze_names::pool::TRANSLATED_LOOPBACK);
    *engine.names_lock() = crate::engine::names::Names::with(Some(registry.clone()));
    engine
        .pull(crate::testkit::IMAGE, None, &mut |_| {})
        .unwrap();
    let port = free_port();
    let awake = on(
        &engine,
        "web",
        NetworkMode::Bridge,
        &format!("{port}:3000"),
        Sleep::Default,
    );
    let asleep = on(&engine, "db", NetworkMode::Bridge, "", Sleep::After(0));
    eventually("it sleeps", || engine.inspect(&asleep).unwrap().asleep);
    let at = |name: &str| {
        registry
            .lookup(&format!("{name}.containers.doze"))
            .unwrap()
            .ip
    };
    engine.renew_names();
    assert_eq!(
        (at("web"), at("db")),
        ("127.0.0.1".into(), "127.0.0.1".into())
    );

    std::fs::write(
        home.join(doze_names::listen::NETD_SERVING_FILE),
        std::process::id().to_string(),
    )
    .unwrap();
    engine.renew_names();
    let first = (at("web"), at("db"));
    assert!(
        first.0 != "127.0.0.1" && first.1 != "127.0.0.1",
        "{first:?}"
    );
    assert_ne!(first.0, first.1);
    let entry = registry.lookup("web.containers.doze").unwrap();
    assert!(entry.ports.contains_key("3000"), "{:?}", entry.ports);
    assert_eq!(entry.ports.get(&port.to_string()), Some(&port));
    assert!(entry.target.starts_with(&entry.ip), "{}", entry.target);
    assert!(engine.inspect(&asleep).unwrap().asleep, "nothing was woken");

    engine.renew_names();
    assert_eq!((at("web"), at("db")), first, "once is enough");
    assert_eq!(
        registry.lookup("web.containers.doze").unwrap().ports,
        entry.ports
    );
    for id in [awake, asleep] {
        engine.remove(&id, true, false).unwrap();
    }
    assert!(registry.lookup("web.containers.doze").is_none());
}
