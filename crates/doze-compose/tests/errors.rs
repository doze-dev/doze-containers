//! Errors a person can act on: the file, the path in the document, and what was expected. And warnings.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;

use std::collections::BTreeMap;

use common::{MAIN, simple, try_load, try_simple};
use doze_compose::{ErrorKind, NoFiles, Options, Source, WarningKind, load};

/// One case per line: keys for a service (YAML, flow style), the path of the error, and words in its message.
const CASES: &str = r#"
ports: ["80:80", "80:http"]                      | services.web.ports[1]                 | container port
ports: [{target: http}]                          | services.web.ports[0].target          | expected a container port
ports: 80                                        | services.web.ports                    | expected a list, found the number 80
ports: [{published: 80}]                         | services.web.ports[0]                 | needs a `target`
ports: [{target: 80, published: true}]           | services.web.ports[0].published       | a host port as a whole number or a string
ports: ["1.2.3:80:80"]                           | services.web.ports[0]                 | invalid host IP address
ports: ["80/icmp"]                               | services.web.ports[0]                 | expected tcp, udp or sctp
ports: ["1-3:1-2"]                               | services.web.ports[0]                 | not the same length
volumes: ["ab::c"]                               | services.web.volumes[0]               | empty section
volumes: ["ab:/c:ro:z"]                          | services.web.volumes[0]               | too many colons
volumes: [{type: nfs, target: /x}]               | services.web.volumes[0].type          | bind, volume
volumes: [{type: bind, target: /x}]              | services.web.volumes[0]               | needs a `source`
volumes: [{type: volume, source: v}]             | services.web.volumes[0]               | needs a `target`
volumes: [{type: tmpfs, target: /t, tmpfs: {size: big}}] | services.web.volumes[0].tmpfs.size | not a byte size
healthcheck: {interval: 30}                      | services.web.healthcheck.interval     | a duration such as 30s
healthcheck: {test: [curl, x]}                   | services.web.healthcheck.test         | starts with CMD
healthcheck: {retries: many}                     | services.web.healthcheck.retries      | whole number
mem_limit: lots                                  | services.web.mem_limit                | not a byte size
privileged: maybe                                | services.web.privileged               | expected true or false, found the string "maybe"
depends_on: {db: {condition: ready}}             | services.web.depends_on.db.condition  | service_healthy
depends_on: db                                   | services.web.depends_on               | a list of service names or a mapping
command: 'unterminated "quote'                   | services.web.command                  | not a valid command line
command: {a: b}                                  | services.web.command                  | a command as a string or a list
environment: just-a-string                       | services.web.environment              | a mapping or a list of NAME=value
environment: {A: [1]}                            | services.web.environment.A            | expected a string, found a list
extra_hosts: [nohost]                            | services.web.extra_hosts[0]           | host=address
ulimits: {nofile: {soft: 1}}                     | services.web.ulimits.nofile           | both `soft` and `hard`
deploy: {replicas: -1}                           | services.web.deploy.replicas          | not negative
deploy: {resources: {limits: {cpus: fast}}}      | services.web.deploy.resources.limits.cpus | a number
devices: ["a:b:c:d"]                             | services.web.devices[0]               | source[:target[:permissions]]
networks: [missing]                              | services.web.networks.missing         | not defined under the top-level `networks`
network_mode: host, networks: [default]          | services.web                          | cannot both be set
build: {shm_size: [1]}                           | services.web.build.shm_size           | a size such as 512m
build: [a]                                       | services.web.build                    | a build context as a string, or a mapping
develop: {watch: [{path: ., action: dance}]}     | services.web.develop.watch[0]         | unknown watch action
env_file: [{required: false}]                    | services.web.env_file[0]              | needs a `path`
secrets: [{target: x}]                           | services.web.secrets[0]               | `source`
stop_grace_period: 5                             | services.web.stop_grace_period        | a duration such as 30s
labels: {a: {b: c}}                              | services.web.labels.a                 | expected a string, found a mapping
profiles: dev                                    | services.web.profiles                 | expected a list
"#;

#[test]
fn every_error_names_its_path_and_what_was_expected() {
    let mut seen = 0;
    for line in CASES.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split(" | ").map(str::trim).collect();
        let [body, path, needle] = parts[..] else {
            panic!("bad case {line:?}")
        };
        let text = format!("services: {{web: {{image: x, {body}}}}}");
        let e = try_simple(&text).unwrap_err();
        assert_eq!(e.file, MAIN);
        assert_eq!(e.path, path, "{body} gave {}", e.message);
        assert!(
            e.message.contains(needle),
            "{body} gave {:?}, wanted {needle:?}",
            e.message
        );
        seen += 1;
    }
    assert_eq!(seen, 40);
}

#[test]
fn errors_at_the_top_of_a_file() {
    let e = try_simple("- a\n- b\n").unwrap_err();
    assert_eq!((e.kind, e.path.as_str()), (ErrorKind::Shape, ""));
    assert!(
        e.message
            .contains("expected a mapping at the top of the file, found a list")
    );
    let e = try_simple("services: [a]\n").unwrap_err();
    assert_eq!(e.path, "services");
    let e = try_simple("services:\n  web: nginx\n").unwrap_err();
    assert_eq!((e.path.as_str(), e.line), ("services.web", Some(2)));
    assert_eq!(
        e.to_string(),
        "/proj/compose.yaml:2: services.web: expected a mapping, found the string \"nginx\""
    );
    let e = try_simple("services:\n  web: {}\n").unwrap_err();
    assert!(e.message.contains("needs an `image` or a `build`"));
    let e = try_simple("services:\n  web:\n    image: x\n  bad: [\n").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Yaml);
    assert!(e.line.is_some());
    let e = try_simple("services: {a: {image: x}}\nnetworks: {n: {ipam: {config: {subnet: x}}}}")
        .unwrap_err();
    assert_eq!(e.path, "networks.n.ipam.config");
    let e = try_simple("services: {a: {image: x}}\nvolumes: {v: {external: perhaps}}").unwrap_err();
    assert_eq!(e.path, "volumes.v.external");
}

#[test]
fn an_error_names_the_file_it_is_in_when_there_are_several() {
    let none = BTreeMap::new();
    let base = "services:\n  web:\n    image: x\n";
    let over = "services:\n  web:\n    stop_grace_period: soon\n";
    let e = try_load(&[base, over], &none, &none).unwrap_err();
    assert_eq!(e.file, "/proj/compose.1.yaml");
    assert_eq!(
        (e.path.as_str(), e.line),
        ("services.web.stop_grace_period", Some(3))
    );
    // A merge that cannot be done names the later file and says how to replace instead.
    let over = "services:\n  web:\n    environment: 5\n    cap_add: NET_ADMIN\n";
    let base = "services:\n  web:\n    image: x\n    cap_add: [A]\n";
    let e = try_load(&[base, over], &none, &none).unwrap_err();
    assert_eq!(
        (e.kind, e.file.as_str(), e.path.as_str()),
        (
            ErrorKind::Merge,
            "/proj/compose.1.yaml",
            "services.web.cap_add"
        )
    );
    assert!(e.message.contains("!override"));
}

#[test]
fn a_dependency_cycle_is_named() {
    let text = "services:\n  a: {image: x, depends_on: [b]}\n  b: {image: x, depends_on: [c]}\n  c: {image: x, depends_on: [a]}\n  d: {image: x, depends_on: [a]}\n";
    let e = simple(text).project.start_order().unwrap_err();
    assert_eq!(e.kind, ErrorKind::Cycle);
    assert_eq!(e.message, "`depends_on` goes in a circle: a -> b -> c -> a");
    assert_eq!(e.path, "services.c.depends_on.a");
    let e = simple("services: {a: {image: x, depends_on: [a]}}")
        .project
        .start_order()
        .unwrap_err();
    assert_eq!(e.message, "`depends_on` goes in a circle: a -> a");
    let e = try_simple("services: {a: {image: x, depends_on: [ghost]}}").unwrap_err();
    assert_eq!(
        (e.kind, e.path.as_str()),
        (ErrorKind::Reference, "services.a.depends_on.ghost")
    );
}

#[test]
fn unknown_keys_are_warnings_with_their_path_and_never_errors() {
    let text = "
x-anything: {goes: here}
verison: 3
services:
  web:
    image: x
    imagee: typo
    x-ok: true
    build:
      contxt: .
    healthcheck:
      tset: [CMD, true]
    deploy:
      resources:
        limits:
          cpu: 1
    ports:
      - target: 80
        publish: 8080
    networks:
      default:
        alias: [a]
networks:
  default:
    drivr: bridge
volumes:
  v:
    labelz: {}
";
    let loaded = simple(text);
    let got: Vec<(String, String)> = loaded
        .warnings
        .iter()
        .map(|w| match &w.kind {
            WarningKind::UnknownKey(key) => (w.path.clone(), key.clone()),
            other => panic!("unexpected warning {other:?}"),
        })
        .collect();
    let want = [
        ("services.web.build", "contxt"),
        ("services.web.ports[0]", "publish"),
        ("services.web.networks.default", "alias"),
        ("services.web.healthcheck", "tset"),
        ("services.web.deploy.resources.limits", "cpu"),
        ("services.web", "imagee"),
        ("networks.default", "drivr"),
        ("volumes.v", "labelz"),
        ("", "verison"),
    ];
    let want: Vec<(String, String)> = want
        .iter()
        .map(|(p, k)| ((*p).to_owned(), (*k).to_owned()))
        .collect();
    assert_eq!(got, want);
    assert!(loaded.warnings.iter().all(|w| w.file == MAIN));
    assert_eq!(
        loaded.warnings[5].to_string(),
        "/proj/compose.yaml: services.web: unknown key \"imagee\" was ignored"
    );
}

#[test]
fn project_names() {
    let env = BTreeMap::new();
    let run = |text: &str, dir: &str, name: Option<&str>| {
        let sources = [Source {
            label: "c.yaml",
            text,
        }];
        load(
            &sources,
            &Options {
                project_dir: dir,
                project_name: name,
                env: &env,
                files: &NoFiles,
            },
        )
    };
    let text = "services: {a: {image: x}}";
    assert_eq!(
        run(text, "/home/me/My Shop", None).unwrap().project.name,
        "myshop"
    );
    assert_eq!(
        run(text, "/home/me/My Shop", Some("given"))
            .unwrap()
            .project
            .name,
        "given"
    );
    assert_eq!(
        run("name: In_File-1\nservices: {a: {image: x}}", "/d", None)
            .unwrap()
            .project
            .name,
        "in_file-1"
    );
    let e = run(text, "/home/me/shop", Some("Has Spaces")).unwrap_err();
    assert_eq!((e.kind, e.path.as_str()), (ErrorKind::ProjectName, "name"));
    assert_eq!(
        run(text, "/", None).unwrap_err().kind,
        ErrorKind::ProjectName
    );
    assert_eq!(
        run("name: [a]\nservices: {}", "/d", None).unwrap_err().path,
        "name"
    );
    let project = run(text, "/srv/app", None).unwrap().project;
    assert_eq!(project.directory, "/srv/app");
    assert_eq!(project.network_name("default"), Some("app_default"));
    assert_eq!(project.container_name(&project.services["a"], 1), "app-a-1");
    let empty: [Source<'_>; 0] = [];
    assert!(
        load(
            &empty,
            &Options {
                project_dir: "/d",
                project_name: None,
                env: &env,
                files: &NoFiles
            }
        )
        .is_err()
    );
}

#[test]
fn what_compose_accepts_and_does_not_use_is_warned_about() {
    let text = "services: {web: {image: x, mem_limit: 1.5, shm_size: 1e3, tty: \"yes\", stop_grace_period: \"-5s\", \
                environment: {BUILD_DATE: 2024-01-01}, ports: [{target: 80, published: anything}]}}";
    let loaded = simple(text);
    let web = &loaded.project.services["web"];
    // The sizes are dropped, as Compose drops them, and said to be.
    assert_eq!((web.mem_limit, web.shm_size), (None, None));
    let kinds: Vec<_> = loaded
        .warnings
        .iter()
        .map(|w| (w.path.as_str(), w.kind.clone()))
        .collect();
    let want = [
        (
            "services.web.tty",
            WarningKind::LegacyBoolean("yes".to_owned()),
        ),
        (
            "services.web.shm_size",
            WarningKind::DroppedValue("1000".to_owned()),
        ),
        (
            "services.web.mem_limit",
            WarningKind::DroppedValue("1.5".to_owned()),
        ),
    ];
    assert_eq!(kinds, want);
    // What Compose passes on is passed on: a negative duration, a date as Go prints it, any published text.
    assert_eq!(web.tty, Some(true));
    let grace = web.stop_grace_period.unwrap();
    assert_eq!(
        (grace.as_nanos(), grace.to_string().as_str()),
        (-5_000_000_000, "-5s")
    );
    assert_eq!(
        web.environment["BUILD_DATE"].as_deref(),
        Some("2024-01-01 00:00:00 +0000 UTC")
    );
    assert_eq!(web.ports[0].published.as_deref(), Some("anything"));
    assert_eq!(web.ports[0].published_range, None);
}
