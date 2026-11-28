//! Every short form of ports and volumes next to the long forms, and a service with nearly every key.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;

use std::collections::BTreeMap;

use common::{map, simple, try_load};
use doze_compose::{ByteSize, MountKind, Period, WarningKind, container_environment};

#[test]
fn every_port_form() {
    let p = simple(include_str!("corpus/ports_volumes.yaml")).project;
    let edge = &p.services["edge"];
    let brief: Vec<String> = edge
        .ports
        .iter()
        .map(|p| {
            let ip = p.host_ip.as_deref().unwrap_or("");
            let published = p.published.as_deref().unwrap_or("");
            format!("{ip}|{published}|{}|{}", p.target, p.protocol)
        })
        .collect();
    let mut want: Vec<String> = vec!["||3000|tcp".into(), "||8000|tcp".into()];
    // The second `3000` (the start of the range) is the same port as the first: one entry.
    want.extend((3001..=3005).map(|port| format!("||{port}|tcp")));
    want.extend(
        [
            "|8000|8000|tcp",
            "|9090|8080|tcp",
            "|9091|8081|tcp",
            "|49100|22|tcp",
        ]
        .map(String::from),
    );
    want.extend(["|8000-9000|80|tcp", "127.0.0.1|8001|8001|tcp"].map(String::from));
    want.extend((5000..=5010).map(|port| format!("127.0.0.1|{port}|{port}|tcp")));
    want.extend(
        [
            "127.0.0.1||5000|tcp",
            "|6060|6060|udp",
            "|12400-12500|1240|tcp",
        ]
        .map(String::from),
    );
    want.extend(["::1|6001|6001|tcp", "::|53|53|udp"].map(String::from));
    want.extend(["127.0.0.1|8080|80|tcp", "|8443-8450|443|tcp", "||9000|tcp"].map(String::from));
    assert_eq!(brief, want);

    let long = edge
        .ports
        .iter()
        .find(|p| p.name.as_deref() == Some("web"))
        .unwrap();
    assert_eq!(
        (long.mode.as_str(), long.app_protocol.as_deref()),
        ("host", Some("http"))
    );
    assert_eq!(edge.ports[0].mode, "ingress");
    assert_eq!(edge.expose, ["3000", "8000-8010", "53/udp"]);
}

#[test]
fn every_volume_form() {
    let env = map(&[("HOME", "/home/dev")]);
    let loaded = try_load(
        &[include_str!("corpus/ports_volumes.yaml")],
        &env,
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let p = &loaded.project;
    let v = &p.services["edge"].volumes;
    let brief: Vec<(MountKind, &str, &str, bool)> = v
        .iter()
        .map(|m| {
            (
                m.kind,
                m.source.as_deref().unwrap_or("-"),
                m.target.as_str(),
                m.read_only,
            )
        })
        .collect();
    use MountKind::{Bind, Tmpfs, Volume};
    let sock = "/var/run/postgres/postgres.sock";
    assert_eq!(
        brief,
        [
            (Bind, sock, sock, false),
            (Volume, "dbdata", "/var/lib/postgresql/data", false),
            (Volume, "-", "/anonymous/data", false),
            (Bind, "/proj/relative", "/rel", false),
            (Bind, "/sibling", "/sibling", true),
            (Bind, "/home/dev/.aws", "/root/.aws", true),
            (Bind, "/proj", "/workspace", false),
            (Bind, "/proj/code", "/code", false),
            (Bind, "/proj/priv", "/priv", false),
            (Volume, "cache", "/cache", false),
            (Bind, "/proj/rw", "/rw", false),
            (Bind, "/proj/static", "/opt/app/static", true),
            (Volume, "dbdata", "/backup", false),
            (Tmpfs, "-", "/run/scratch", false),
            (Bind, "/var/run/docker.sock", "/var/run/docker.sock", false),
        ]
    );
}

#[test]
fn volume_options_in_both_syntaxes() {
    let env = map(&[("HOME", "/home/dev")]);
    let text = include_str!("corpus/ports_volumes.yaml");
    let loaded = try_load(&[text], &env, &BTreeMap::new()).unwrap();
    let p = &loaded.project;
    let v = &p.services["edge"].volumes;
    // The short syntax always carries bind options (and creates a missing host path).
    assert!(v[3].bind.as_ref().unwrap().create_host_path);
    assert_eq!(v[6].consistency.as_deref(), Some("cached"));
    assert_eq!(v[7].consistency.as_deref(), Some("delegated"));
    assert_eq!(v[7].bind.as_ref().unwrap().selinux.as_deref(), Some("z"));
    let private = v[8].bind.as_ref().unwrap();
    assert_eq!(
        (private.selinux.as_deref(), private.propagation.as_deref()),
        (Some("Z"), Some("rshared"))
    );
    assert!(v[9].volume.as_ref().unwrap().nocopy);
    // The long syntax.
    let bind = v[11].bind.as_ref().unwrap();
    assert_eq!(bind.propagation.as_deref(), Some("rslave"));
    assert!(!bind.create_host_path);
    assert_eq!(bind.selinux.as_deref(), Some("z"));
    let volume = v[12].volume.as_ref().unwrap();
    assert_eq!(
        (volume.nocopy, volume.subpath.as_deref()),
        (true, Some("backups"))
    );
    let tmpfs = v[13].tmpfs.as_ref().unwrap();
    assert_eq!(
        (tmpfs.size, tmpfs.mode),
        (Some(ByteSize(64 << 20)), Some(0o1777))
    );
    assert!(v[14].bind.is_none());
    assert_eq!(
        p.services["edge"].tmpfs,
        ["/run", "/tmp:size=64m,mode=1777"]
    );
}

#[test]
fn volume_definitions() {
    let p = simple(include_str!("corpus/ports_volumes.yaml")).project;
    assert_eq!(p.volumes["dbdata"].driver.as_deref(), Some("local"));
    assert_eq!(p.volumes["dbdata"].driver_opts["device"], "/mnt/fast");
    assert_eq!(p.volume_name("dbdata"), Some("proj_dbdata"));
    assert!(p.volumes["cache"].external);
    assert_eq!(p.volume_name("cache"), Some("cache"));
}

#[test]
fn a_volume_that_is_not_declared_is_an_error_with_a_hint() {
    let e = common::try_simple("services: {a: {image: x, volumes: ['data:/data']}}").unwrap_err();
    assert_eq!(e.path, "services.a.volumes[0]");
    assert!(e.message.contains("start the path with ./"), "{e}");
    let short = "services: {a: {image: x, volumes: ['./d:/data:ro,weird']}}";
    let loaded = simple(short);
    assert_eq!(
        loaded.warnings[0].kind,
        WarningKind::IgnoredOption("weird".to_owned())
    );
    assert_eq!(loaded.warnings[0].path, "services.a.volumes[0]");
}

#[test]
fn a_service_with_nearly_every_key() {
    let loaded = simple(include_str!("corpus/kitchen_sink.yaml"));
    // The one warning is for the old `external: {name: ...}` spelling, which Compose warns about too.
    let kinds: Vec<_> = loaded
        .warnings
        .iter()
        .map(|w| (w.path.as_str(), &w.kind))
        .collect();
    let deprecated = WarningKind::Deprecated("external.name".to_owned());
    assert_eq!(kinds, [("networks.legacy_outside.external", &deprecated)]);
    let p = &loaded.project;
    assert_eq!(p.name, "sink");
    let s = &p.services["everything"];
    assert_eq!(s.platform.as_deref(), Some("linux/arm64/v8"));
    assert_eq!(s.pull_policy.as_deref(), Some("missing"));
    assert_eq!(p.container_name(s, 1), "the-one");
    assert_eq!(
        (s.hostname.as_deref(), s.domainname.as_deref()),
        (Some("sink"), Some("example.internal"))
    );
    assert_eq!(
        (s.user.as_deref(), s.working_dir.as_deref()),
        (Some("1000:1000"), Some("/srv"))
    );
    assert_eq!(s.entrypoint.as_deref().unwrap(), ["/sbin/tini", "--"]);
    assert_eq!(
        s.command.as_deref().unwrap(),
        ["run", "--flag", "two words", "single $quoted"]
    );
    assert_eq!(s.stop_signal.as_deref(), Some("SIGINT"));
    assert_eq!(s.stop_grace_period, Some(Period::from_secs(45)));
    assert_eq!(
        (s.init, s.privileged, s.read_only),
        (Some(true), Some(false), Some(true))
    );
    assert_eq!((s.stdin_open, s.tty), (Some(true), Some(true)));
    assert_eq!(
        (s.restart.as_deref(), s.scale, s.cpus),
        (Some("on-failure:5"), Some(1), Some(1.5))
    );
}

#[test]
fn limits_and_security_keys() {
    let loaded = simple(include_str!("corpus/kitchen_sink.yaml"));
    let s = &loaded.project.services["everything"];
    assert_eq!(s.mem_limit, Some(ByteSize(512 << 20)));
    assert_eq!(s.mem_reservation, Some(ByteSize(128 << 20)));
    assert_eq!(s.memswap_limit, Some(ByteSize(-1)));
    assert_eq!(s.shm_size, Some(ByteSize(64 << 20)));
    assert_eq!(
        (s.pid.as_deref(), s.ipc.as_deref()),
        (Some("host"), Some("shareable"))
    );
    assert_eq!((s.cap_add.len(), s.cap_drop.len()), (1, 2));
    assert_eq!(s.security_opt, ["seccomp=unconfined", "label:disable"]);
    assert_eq!(s.sysctls["net.core.somaxconn"], "1024");
    assert_eq!(s.sysctls["net.ipv4.tcp_syncookies"], "0");
    assert_eq!(s.ulimits["nproc"].hard, 65535);
}

#[test]
fn hosts_dns_labels_and_logging() {
    let loaded = simple(include_str!("corpus/kitchen_sink.yaml"));
    let s = &loaded.project.services["everything"];
    let hosts: Vec<_> = s
        .extra_hosts
        .iter()
        .map(|h| (h.host.as_str(), h.address.as_str()))
        .collect();
    assert_eq!(
        hosts,
        [
            ("host.docker.internal", "host-gateway"),
            ("db.local", "10.0.0.5"),
            ("v6.local", "::1"),
            ("v6colon.local", "::1"),
        ]
    );
    assert_eq!(s.dns, ["1.1.1.1", "9.9.9.9"]);
    assert_eq!(
        (s.dns_search.as_slice(), s.dns_opt.as_slice()),
        (
            &["example.internal".to_owned()][..],
            &["ndots:2".to_owned()][..]
        )
    );
    assert_eq!(s.labels["com.example.description"], "Kitchen sink");
    assert_eq!(s.labels["com.example.empty"], "");
    assert_eq!(s.annotations["com.example.note"], "kept");
    assert_eq!(s.logging.as_ref().unwrap().options["max-file"], "3");
}

#[test]
fn networks_devices_and_links() {
    let loaded = simple(include_str!("corpus/kitchen_sink.yaml"));
    let p = &loaded.project;
    let s = &p.services["everything"];
    let front = &s.networks["frontend"];
    assert_eq!(front.aliases, ["sink", "everything.local"]);
    assert_eq!(front.ipv4_address.as_deref(), Some("172.28.0.10"));
    assert_eq!(front.ipv6_address.as_deref(), Some("2001:db8::10"));
    assert_eq!(front.priority, Some(100));
    assert!(s.networks.contains_key("backend") && !s.networks.contains_key("default"));
    let device = &s.devices[0];
    assert_eq!(
        (
            device.source.as_str(),
            device.target.as_str(),
            device.permissions.as_str()
        ),
        ("/dev/null", "/dev/nully", "r")
    );
    // `links` is a dependency.
    assert!(s.depends_on["helper"].restart);
    assert_eq!(p.start_order().unwrap(), ["helper", "everything"]);
    // An empty command clears the image's command.
    assert_eq!(p.services["helper"].command.as_deref(), Some(&[][..]));
}

#[test]
fn develop_untyped_keys_and_extensions() {
    let loaded = simple(include_str!("corpus/kitchen_sink.yaml"));
    let p = &loaded.project;
    let s = &p.services["everything"];
    let watch = &s.develop.as_ref().unwrap().watch;
    assert_eq!(
        (watch[0].path.as_str(), watch[0].action.as_str()),
        ("/proj/src", "sync")
    );
    assert_eq!(
        (watch[0].target.as_deref(), watch[0].ignore.as_slice()),
        (Some("/srv/src"), &["node_modules/".to_owned()][..])
    );
    assert_eq!(
        (watch[1].path.as_str(), watch[1].action.as_str()),
        ("/proj/package.json", "rebuild")
    );
    // Known to the specification, not acted on by Doze: kept as written. Extensions too.
    assert_eq!(s.other["cgroup_parent"], "/doze");
    assert_eq!(s.oom_score_adj, Some(-500));
    assert_eq!(s.other["group_add"][0], "audio");
    assert_eq!(s.other["userns_mode"], "host");
    assert_eq!(
        s.extensions["x-doze"]["note"],
        "an extension inside a service"
    );
    assert_eq!(p.extensions["x-top-level"]["anything"][1], 2);
}

#[test]
fn env_files_in_order_then_environment() {
    let loaded = simple(include_str!("corpus/kitchen_sink.yaml"));
    let s = &loaded.project.services["everything"];
    let listed: Vec<_> = s
        .env_file
        .iter()
        .map(|f| (f.path.as_str(), f.required, f.format.as_deref()))
        .collect();
    assert_eq!(
        listed,
        [
            ("/proj/common.env", true, None),
            ("/proj/override.env", false, None),
            ("/proj/raw.env", true, Some("raw"))
        ]
    );
    let files = map(&[
        (
            "/proj/common.env",
            "MODE=from-file\nSHARED=common\nFROM_HOST=file-value\nQUOTED=\"a b\" # note\n",
        ),
        (
            "/proj/raw.env",
            "RAW=\"kept $AS_IS\"\n# comment\nSHARED=raw\n",
        ),
    ]);
    // The optional file is missing, which is fine; FROM_HOST is not set on the host, so it is not passed.
    let got = container_environment(s, &BTreeMap::new(), &files).unwrap();
    let want = map(&[
        ("MODE", "production"),
        ("EMPTY", ""),
        ("SHARED", "raw"),
        ("QUOTED", "a b"),
        ("RAW", "\"kept $AS_IS\""),
    ]);
    assert_eq!(got, want);
    let got = container_environment(s, &map(&[("FROM_HOST", "host-value")]), &files).unwrap();
    assert_eq!(got["FROM_HOST"], "host-value");
    // A required file that is missing is an error that names the entry.
    let e = container_environment(s, &BTreeMap::new(), &BTreeMap::new()).unwrap_err();
    assert_eq!(e.path, "services.everything.env_file[0]");
    assert!(e.message.contains("/proj/common.env"), "{e}");
}

#[test]
fn top_level_networks_and_volumes() {
    let p = simple(include_str!("corpus/kitchen_sink.yaml")).project;
    let front = &p.networks["frontend"];
    assert_eq!(front.name, "sink_frontend");
    assert_eq!(front.driver.as_deref(), Some("bridge"));
    assert_eq!(
        front.driver_opts["com.docker.network.bridge.name"],
        "br-front"
    );
    assert_eq!(
        (front.enable_ipv6, front.attachable, front.internal),
        (Some(true), true, false)
    );
    let ipam = front.ipam.as_ref().unwrap();
    assert_eq!(ipam.driver.as_deref(), Some("default"));
    assert_eq!(ipam.config[0].subnet.as_deref(), Some("172.28.0.0/16"));
    assert_eq!(ipam.config[0].ip_range.as_deref(), Some("172.28.5.0/24"));
    assert_eq!(ipam.config[0].gateway.as_deref(), Some("172.28.5.254"));
    assert_eq!(ipam.config[0].aux_addresses["host1"], "172.28.1.5");
    assert_eq!(ipam.config[1].subnet.as_deref(), Some("2001:db8::/64"));
}

#[test]
fn external_networks_and_volume_names() {
    let p = simple(include_str!("corpus/kitchen_sink.yaml")).project;
    let ipam = p.networks["frontend"].ipam.as_ref().unwrap();
    assert_eq!(ipam.options["foo"], "bar");
    assert_eq!(
        (
            p.networks["backend"].internal,
            p.networks["backend"].name.as_str()
        ),
        (true, "shared-backend")
    );
    assert_eq!(
        (
            p.networks["outside"].external,
            p.networks["outside"].name.as_str()
        ),
        (true, "outside")
    );
    assert_eq!(p.networks["legacy_outside"].name, "really-old-name");
    assert!(p.networks["legacy_outside"].external);
    // No service uses the default network here, so none is added.
    assert!(!p.networks.contains_key("default"));
    assert_eq!(p.volumes["plain"].name, "sink_plain");
    assert_eq!(p.volumes["named"].name, "my-volume");
    assert_eq!(p.volumes["named"].labels["keep"], "yes");
    assert_eq!(p.volumes["nfs"].driver_opts["device"], ":/exports/data");
    assert_eq!(
        (
            p.volumes["shared"].external,
            p.volumes["shared"].name.as_str()
        ),
        (true, "shared")
    );
}
