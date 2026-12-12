//! The engine's names in a registry of a test's own: every container named, with an address of its own and its ports
//! translated where the zone's network runs, at 127.0.0.1 where it does not; a label's names by the zone's rule; the
//! index held exact while any container is named; let go; kept from a second container that maps to the same label.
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

fn none() -> BTreeMap<String, String> {
    BTreeMap::new()
}

fn host(plan: Option<Plan>) -> Option<String> {
    plan.map(|p| p.own.name.host.clone())
}

fn translated(tag: &str) -> (PathBuf, Registry) {
    let home = home(tag);
    // The zone's network daemon, as `zone_usable` asks after it: this process stands in.
    std::fs::write(
        home.join(doze_names::listen::NETD_SERVING_FILE),
        std::process::id().to_string(),
    )
    .unwrap();
    let registry = Registry::open(&home, OWNER).with_net(doze_names::pool::TRANSLATED_LOOPBACK);
    (home, registry)
}

#[test]
fn with_the_network_up_a_name_has_its_own_address_its_published_ports_translated_and_its_own_ports_to_listen_on()
 {
    let (_home, registry) = translated("up");
    let mut names = Names::with(Some(registry.clone()));
    let published = [
        port(ANY4, 18080, 80, Protocol::Tcp),
        port(ANY6, 18080, 80, Protocol::Tcp),
        port(ANY4, 15353, 53, Protocol::Udp),
        port(ANY4, 9229, 9229, Protocol::Tcp),
    ];
    let plan = names
        .claim("id1", "web", &none(), (&published, &[80, 443]))
        .unwrap();
    let host = plan.own.name.host.clone();
    assert_eq!(host, "web.containers.doze");
    assert!(plan.own.translated());
    // Its own ports: exposed and published, less one a published port of the same number answers for.
    assert!(plan.ports.is_empty(), "80 and 443 stay the front door's");
    assert_eq!(plan.routes.len(), 1);
    assert_eq!(
        plan.routes[0].1, None,
        "the web port is found at the first connection"
    );
    assert_eq!(names.host_of("id1").unwrap(), host);
    let entry = registry.lookup(&host).unwrap();
    assert_ne!(entry.ip, "127.0.0.1");
    assert_eq!(entry.owner, OWNER);
    // The published ports translated to the engine's sockets for them; UDP as `<port>/udp` (decision 0026).
    let mut ports: Vec<_> = entry.ports.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    ports.sort_unstable();
    assert_eq!(
        ports,
        [("15353/udp", 15353), ("18080", 18080), ("9229", 9229)]
    );
    let file = doze_names::ports::read_ports(registry.path());
    assert_eq!(file[&host].ports.get("18080"), Some(&18080));
    // The index is held, exact: a name nobody holds under it stays unknown.
    assert!(registry.lookup("containers.doze").unwrap().exact);
    assert!(registry.lookup("dbb.containers.doze").is_none());
    assert!(registry.lookup("api.web.containers.doze").is_some());

    names.release("id1");
    assert!(registry.lookup(&host).is_none());
    assert!(names.host_of("id1").is_none());
    assert!(!doze_names::ports::read_ports(registry.path()).contains_key(&host));
    assert!(
        registry.lookup("containers.doze").is_none(),
        "no container named, no index"
    );
}

#[test]
fn without_the_network_a_name_is_on_127_0_0_1_and_a_second_container_of_the_same_label_gets_none() {
    let home = home("down");
    let registry = Registry::open(&home, OWNER);
    let mut names = Names::with(Some(registry.clone()));
    let pg = [port(ANY4, 15432, 5432, Protocol::Tcp)];
    let h = host(names.claim("a", "my_db", &none(), (&pg, &[]))).unwrap();
    assert_eq!(h, "my-db.containers.doze");
    assert_eq!(registry.lookup(&h).unwrap().ip, "127.0.0.1");
    // `my-db` maps to the same label: the first keeps it.
    assert!(names.claim("b", "my-db", &none(), (&pg, &[])).is_none());
    assert_eq!(names.host_of("a").unwrap(), h);
    // The same container claimed again (a restart) keeps it.
    assert_eq!(
        host(names.claim("a", "my_db", &none(), (&pg, &[]))).unwrap(),
        h
    );
}

#[test]
fn a_container_with_nothing_published_is_named_and_off_is_off() {
    let home = home("off");
    let mut names = Names::with(Some(Registry::open(&home, OWNER)));
    assert_eq!(
        host(names.claim("a", "worker", &none(), (&[], &[]))).unwrap(),
        "worker.containers.doze"
    );
    let labels = BTreeMap::from([(rule::NAMES_LABEL.to_owned(), "off".to_owned())]);
    assert!(names.claim("b", "quiet", &labels, (&[], &[80])).is_none());
    let mut off = Names::new(None, Path::new("/nowhere"));
    assert!(!off.on());
    assert!(off.claim("a", "web", &none(), (&[], &[80])).is_none());
}

#[test]
fn a_stacks_container_is_named_by_its_stack_not_here() {
    let home = home("stack");
    let registry = Registry::open(&home, OWNER);
    let mut names = Names::with(Some(registry.clone()));
    let web = [port(ANY4, 18083, 7700, Protocol::Tcp)];
    let labels = BTreeMap::from([(STACK_LABEL.to_owned(), "market".to_owned())]);
    assert!(
        names
            .claim("a", "market-search", &labels, (&web, &[]))
            .is_none()
    );
    assert!(registry.lookup("market-search.containers.doze").is_none());
    // The same container without the label is named as any other.
    assert_eq!(
        host(names.claim("a", "market-search", &none(), (&web, &[]))).unwrap(),
        "market-search.containers.doze"
    );
}

#[test]
fn a_labels_names_are_had_by_the_rule_and_each_refusal_is_said() {
    let home = home("label");
    let registry = Registry::open(&home, OWNER);
    let mut names = Names::with(Some(registry.clone()));
    assert!(names.claim("db", "db", &none(), (&[], &[5432])).is_some());
    let labels = BTreeMap::from([
        (
            doze_names::labels::DOMAINS_LABEL.to_owned(),
            "api.containers.doze, docs.containers.doze@8080, x.db.containers.doze, shop.doze, web.containers.doze@3000"
                .to_owned(),
        ),
        (rule::HTTP_PORT_LABEL.to_owned(), "8000".to_owned()),
    ]);
    let plan = names.claim("web", "web", &labels, (&[], &[])).unwrap();
    let routes: Vec<(String, Option<u16>)> = plan
        .routes
        .iter()
        .map(|(l, p)| (l.name.host.clone(), *p))
        .collect();
    assert_eq!(
        routes,
        vec![
            ("web.containers.doze".into(), Some(8000)),
            ("api.containers.doze".into(), None),
            ("docs.containers.doze".into(), Some(8080)),
        ]
    );
    let views = names.views_of("web");
    let said = |h: &str| views.iter().find(|v| v.host == h).unwrap().clone();
    assert_eq!(
        said("web.containers.doze").port,
        Some(3000),
        "the own name's @port is its web port"
    );
    assert!(said("api.containers.doze").refused.is_none());
    assert!(
        said("x.db.containers.doze")
            .refused
            .unwrap()
            .contains("under container db")
    );
    assert!(
        said("shop.doze")
            .refused
            .unwrap()
            .contains("only names under containers.doze")
    );
    assert_eq!(
        registry.lookup("docs.containers.doze").unwrap().ip,
        registry.lookup("web.containers.doze").unwrap().ip
    );
    assert!(registry.lookup("shop.doze").is_none());
    names.release("web");
    assert!(
        registry.lookup("api.containers.doze").is_none(),
        "a label's names go with the container"
    );
    assert!(
        registry.lookup("containers.doze").is_some(),
        "db is still named"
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
    assert!(names.claim("a", "web", &none(), (&web, &[])).is_none());
    assert_eq!(
        registry.lookup("web.containers.doze").unwrap().owner,
        "doze"
    );
    let _ = child.kill();
    let _ = child.wait();
    // Its holder gone, the name is the engine's at the next claim.
    assert!(names.claim("a", "web", &none(), (&web, &[])).is_some());
}

/// 80 and 443 at a name are the front door's: http and https by name go to it, and it finds the web port. On a Mac a
/// name's address is its own, so a container's 80 listened for at the name would take http from the front door
/// (`http://tls.containers.doze` reached an exposed 80 nothing listened on, 9 Dec). They are still the first probed.
#[test]
fn the_front_doors_ports_are_not_listened_for_at_a_name_but_are_probed_first() {
    let (_home, registry) = translated("front-ports");
    let mut names = Names::with(Some(registry));
    let plan = names
        .claim("id1", "web", &none(), (&[], &[80, 443, 5432]))
        .unwrap();
    assert_eq!(plan.ports, vec![5432]);
    assert_eq!(names.ports_of("id1"), vec![80, 443, 5432]);
}

/// A name's view says every port it answers on (docs/containers/addresses.md in doze): what the image exposes, with no
/// `-p` (`db.containers.doze:5432`), and each published port's container side, a same-numbered one included (the
/// name's translation of it reaches the same server); never the front door's 80 and 443.
#[test]
fn a_names_view_says_the_ports_it_answers_on() {
    let (_home, registry) = translated("view-ports");
    let mut names = Names::with(Some(registry));
    let published = [
        port(ANY4, 6379, 6379, Protocol::Tcp),
        port(ANY4, 5353, 53, Protocol::Udp),
    ];
    names
        .claim("id1", "db", &none(), (&published, &[80, 5432]))
        .unwrap();
    assert_eq!(names.views_of("id1")[0].ports, vec![5432, 6379]);
}

/// A name's own UDP ports (decision 0026): exposed and published as `/udp`, each once, less one a published UDP port of
/// the same number on every address answers for; the front door's 80 and 443 are TCP's only, so UDP keeps them.
#[test]
fn a_names_own_udp_ports_are_its_exposed_and_published_ones() {
    let published = [
        port(ANY4, 5353, 53, Protocol::Udp),
        port(ANY4, 9000, 9000, Protocol::Udp),
        port(ANY4, 5432, 5432, Protocol::Tcp),
    ];
    assert_eq!(
        own::own_ports_of(&published, &[443, 9000, 8125], Protocol::Udp),
        vec![53, 443, 8125]
    );
    assert_eq!(
        own::own_ports_of(&[], &[], Protocol::Udp),
        Vec::<u16>::new()
    );
    // TCP's are unchanged by UDP's.
    assert_eq!(own::own_ports(&published, &[5432, 6379]), vec![6379]);
}

#[test]
fn a_port_found_listening_is_added_to_a_translated_names_ports_once_and_never_the_front_doors() {
    let (_home, registry) = translated("learned");
    let mut names = Names::with(Some(registry));
    let pg = [port(ANY4, 15432, 5432, Protocol::Tcp)];
    names.claim("api", "api", &none(), (&pg, &[8081])).unwrap();
    // 5432 and 8081 it answers on already; 80 is the front door's; 3000 and 9229 are new.
    let (lease, new) = names.learned("api", &[80, 3000, 5432, 8081, 9229]).unwrap();
    assert_eq!(lease.name.host, "api.containers.doze");
    assert_eq!(new, [3000, 9229]);
    assert_eq!(names.views_of("api")[0].ports, [3000, 5432, 8081, 9229]);
    assert_eq!(names.ports_of("api"), [3000, 5432, 8081, 9229]);
    // Asked again, nothing is new; a container it does not name has nothing to learn.
    assert!(names.learned("api", &[3000, 9229]).is_none());
    assert!(names.learned("other", &[3000]).is_none());
}

#[test]
fn without_the_network_a_port_found_listening_is_not_added() {
    // The name is 127.0.0.1 there: a port at it would be this Mac's, not the container's.
    let registry = Registry::open(&home("learned-down"), OWNER);
    let mut names = Names::with(Some(registry));
    names.claim("api", "api", &none(), (&[], &[])).unwrap();
    assert!(names.learned("api", &[3000]).is_none());
    assert!(names.views_of("api")[0].ports.is_empty());
}
