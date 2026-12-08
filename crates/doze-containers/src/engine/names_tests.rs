//! The engine's names in a registry of a test's own: claimed with an address of its own and its ports translated
//! where the zone's network runs, at 127.0.0.1 where it does not, routed to the web port, let go, and kept from a
//! second container that maps to the same label.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use std::path::PathBuf;

fn home(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "dzc-names-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn port(host_ip: IpAddr, host: u16, inside: u16, protocol: Protocol) -> Published {
    Published {
        container: "c".into(),
        host_ip,
        host_port: host,
        protocol,
        container_ip: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)),
        container_port: inside,
    }
}

const ANY4: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
const ANY6: IpAddr = IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED);

#[test]
fn with_the_network_up_a_name_has_its_own_address_and_its_ports_translated() {
    let home = home("up");
    // The zone's network daemon, as `zone_usable` asks after it: this process stands in.
    std::fs::write(
        home.join(doze_names::listen::NETD_SERVING_FILE),
        std::process::id().to_string(),
    )
    .unwrap();
    let registry = Registry::open(&home, OWNER).with_net(doze_names::pool::TRANSLATED_LOOPBACK);
    let mut names = Names::with(Some(registry.clone()));
    let published = [
        port(ANY4, 18080, 80, Protocol::Tcp),
        port(ANY6, 18080, 80, Protocol::Tcp),
        port(ANY4, 15353, 53, Protocol::Udp),
    ];
    let host = names
        .claim("id1", "web", &BTreeMap::new(), &published)
        .unwrap();
    assert_eq!(host, "web.containers.doze");
    assert_eq!(names.host_of("id1").unwrap(), host);
    let entry = registry.lookup(&host).unwrap();
    assert_ne!(entry.ip, "127.0.0.1");
    assert_eq!(entry.owner, OWNER);
    assert_eq!(entry.target, "127.0.0.1:18080");
    // The TCP port translated to the same port of the engine's listener; UDP not.
    assert_eq!(entry.ports.get("18080"), Some(&18080));
    assert_eq!(entry.ports.len(), 1);
    let file = doze_names::ports::read_ports(registry.path());
    assert_eq!(file[&host].ports.get("18080"), Some(&18080));

    names.release("id1");
    assert!(registry.lookup(&host).is_none());
    assert!(names.host_of("id1").is_none());
    assert!(!doze_names::ports::read_ports(registry.path()).contains_key(&host));
}

#[test]
fn without_the_network_a_name_is_on_127_0_0_1_and_a_second_container_of_the_same_label_gets_none() {
    let home = home("down");
    let registry = Registry::open(&home, OWNER);
    let mut names = Names::with(Some(registry.clone()));
    let pg = [port(ANY4, 15432, 5432, Protocol::Tcp)];
    let host = names.claim("a", "my_db", &BTreeMap::new(), &pg).unwrap();
    assert_eq!(host, "my-db.containers.doze");
    let entry = registry.lookup(&host).unwrap();
    assert_eq!(entry.ip, "127.0.0.1");
    assert_eq!(entry.target, "127.0.0.1:15432");
    // `my-db` maps to the same label: the first keeps it.
    assert!(names.claim("b", "my-db", &BTreeMap::new(), &pg).is_none());
    assert_eq!(names.host_of("a").unwrap(), host);
    // The same container claimed again (a restart) keeps it.
    assert_eq!(
        names.claim("a", "my_db", &BTreeMap::new(), &pg).unwrap(),
        host
    );
}

#[test]
fn nothing_published_or_names_off_is_no_name() {
    let home = home("off");
    let mut names = Names::with(Some(Registry::open(&home, OWNER)));
    assert!(names.claim("a", "web", &BTreeMap::new(), &[]).is_none());
    let mut off = Names::new(None, Path::new("/nowhere"));
    let web = [port(ANY4, 18081, 80, Protocol::Tcp)];
    assert!(off.claim("a", "web", &BTreeMap::new(), &web).is_none());
}

#[test]
fn a_stacks_container_is_named_by_its_stack_not_here() {
    let home = home("stack");
    let registry = Registry::open(&home, OWNER);
    let mut names = Names::with(Some(registry.clone()));
    let web = [port(ANY4, 18083, 7700, Protocol::Tcp)];
    let labels = BTreeMap::from([(STACK_LABEL.to_owned(), "market".to_owned())]);
    assert!(names.claim("a", "market-search", &labels, &web).is_none());
    assert!(registry.lookup("market-search.containers.doze").is_none());
    // The same container without the label is named as any other.
    assert_eq!(
        names
            .claim("a", "market-search", &BTreeMap::new(), &web)
            .unwrap(),
        "market-search.containers.doze"
    );
}

#[test]
fn a_name_another_program_holds_is_not_taken() {
    let home = home("held");
    // Another doze program's claim: the same registry under another owner, in a child process that stays alive.
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let entry = format!(
        r#"{{"web.containers.doze": {{"ip": "127.0.0.1", "pid": {}, "owner": "doze", "tier": "qualified"}}}}"#,
        child.id()
    );
    std::fs::write(home.join(doze_names::registry::FILE_NAME), entry).unwrap();
    let registry = Registry::open(&home, OWNER);
    let mut names = Names::with(Some(registry.clone()));
    let web = [port(ANY4, 18082, 80, Protocol::Tcp)];
    assert!(names.claim("a", "web", &BTreeMap::new(), &web).is_none());
    assert_eq!(
        registry.lookup("web.containers.doze").unwrap().owner,
        "doze"
    );
    let _ = child.kill();
    let _ = child.wait();
    // Its holder gone, the name is the engine's at the next claim.
    assert!(names.claim("a", "web", &BTreeMap::new(), &web).is_some());
}
