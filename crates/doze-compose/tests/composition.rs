//! Several files as one project: merging, `extends`, `include`, interpolation, configs and secrets.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;

use std::collections::BTreeMap;
use std::time::Duration;

use common::{map, try_load};
use doze_compose::{ErrorKind, Project};

fn mounts(project: &Project, service: &str) -> Vec<String> {
    project.services[service]
        .volumes
        .iter()
        .map(|m| {
            format!(
                "{}:{}{}",
                m.source.as_deref().unwrap_or(""),
                m.target,
                if m.read_only { ":ro" } else { "" }
            )
        })
        .collect()
}

#[test]
fn two_files_merged_by_the_rules_of_each_key() {
    let texts = [
        include_str!("corpus/merge_base.yaml"),
        include_str!("corpus/merge_override.yaml"),
    ];
    let loaded = try_load(&texts, &map(&[("TAG", "1.4")]), &BTreeMap::new()).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let web = &loaded.project.services["web"];
    assert_eq!(web.image.as_deref(), Some("acme/web:1.4"));
    // `command` is replaced, not appended; `entrypoint` is untouched.
    assert_eq!(web.command.as_deref().unwrap(), ["serve", "--debug"]);
    assert_eq!(web.entrypoint.as_deref().unwrap(), ["/entrypoint.sh"]);
    // `environment` and `labels` merge by key, whichever form each file used.
    assert_eq!(web.environment["LOG_LEVEL"].as_deref(), Some("debug"));
    assert_eq!(web.environment["FEATURE_X"].as_deref(), Some("off"));
    assert_eq!(web.environment["DEBUGGER"], None);
    assert_eq!(web.labels["com.acme.tier"], "frontend");
    assert_eq!(web.labels["com.acme.debug"], "true");
}

#[test]
fn merged_lists_and_sections() {
    let texts = [
        include_str!("corpus/merge_base.yaml"),
        include_str!("corpus/merge_override.yaml"),
    ];
    let loaded = try_load(&texts, &map(&[("TAG", "1.4")]), &BTreeMap::new()).unwrap();
    let web = &loaded.project.services["web"];
    // Lists append; a volume with the same target replaces the earlier one in place.
    let ports: Vec<_> = web.ports.iter().map(|p| p.target).collect();
    assert_eq!(ports, [80, 9229]);
    assert_eq!(
        mounts(&loaded.project, "web"),
        [
            "/proj/config.dev:/etc/web",
            "web-data:/data",
            "/proj/src:/app/src"
        ]
    );
    assert_eq!(web.dns, ["1.1.1.1", "8.8.8.8"]);
    assert_eq!(web.cap_add, ["NET_BIND_SERVICE", "SYS_PTRACE"]);
    // `healthcheck.test` is replaced while its siblings merge.
    let check = web.healthcheck.as_ref().unwrap();
    assert_eq!(check.test, ["NONE"]);
    assert_eq!(check.interval, Some(Duration::from_secs(30)));
    // Same logging driver: the options merge.
    let logging = web.logging.as_ref().unwrap();
    assert_eq!(logging.driver.as_deref(), Some("json-file"));
    assert_eq!(
        (
            logging.options["max-size"].as_str(),
            logging.options["max-file"].as_str()
        ),
        ("10m", "3")
    );
    // The list form and the mapping form of `networks` merge.
    assert_eq!(web.networks.keys().collect::<Vec<_>>(), ["back", "front"]);
    assert_eq!(web.networks["back"].aliases, ["web-internal"]);
    assert_eq!(web.build.as_ref().unwrap().context, "/proj/web");
    let db = &loaded.project.services["db"];
    assert_eq!(
        (db.image.as_deref(), db.ports.len()),
        (Some("postgres:16"), 1)
    );
}

#[test]
fn a_third_file_resets_and_overrides() {
    let texts = [
        include_str!("corpus/merge_base.yaml"),
        include_str!("corpus/merge_override.yaml"),
        include_str!("corpus/merge_prod.yaml"),
    ];
    let loaded = try_load(&texts, &BTreeMap::new(), &BTreeMap::new()).unwrap();
    let web = &loaded.project.services["web"];
    assert_eq!(web.image.as_deref(), Some("acme/web:latest"));
    assert!(web.ports.is_empty());
    assert_eq!(web.entrypoint, None);
    assert_eq!(web.environment.len(), 1);
    assert_eq!(web.environment["LOG_LEVEL"].as_deref(), Some("warn"));
    assert_eq!(mounts(&loaded.project, "web"), ["web-data:/data"]);
    // A different logging driver replaces the section: the old driver's options do not carry over.
    let logging = web.logging.as_ref().unwrap();
    assert_eq!(logging.driver.as_deref(), Some("syslog"));
    assert!(logging.options.is_empty());
    assert_eq!(web.command.as_deref().unwrap(), ["serve", "--debug"]);
}

#[test]
fn extends_within_a_file_and_from_another_file() {
    let files = map(&[(
        "/proj/common/services.yaml",
        include_str!("corpus/extends_common.yaml"),
    )]);
    let loaded = try_load(
        &[include_str!("corpus/extends_main.yaml")],
        &BTreeMap::new(),
        &files,
    )
    .unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let p = &loaded.project;

    let api = &p.services["api"];
    assert_eq!(api.image.as_deref(), Some("acme/api"));
    assert_eq!(api.environment["TZ"].as_deref(), Some("UTC"));
    assert_eq!(api.environment["LOG_FORMAT"].as_deref(), Some("text"));
    assert_eq!(api.environment["PORT"].as_deref(), Some("8080"));
    assert_eq!(mounts(p, "api"), ["/proj/shared:/shared", "/proj/api:/app"]);
    assert_eq!(api.cap_drop, ["ALL"]);
    assert_eq!(api.restart.as_deref(), Some("always"));
    assert_eq!(api.labels["com.acme.managed"], "true");

    // Two levels: jobs extends api, which extends base. `!reset` drops what was inherited.
    let jobs = &p.services["jobs"];
    assert_eq!(jobs.image.as_deref(), Some("acme/api"));
    assert_eq!(jobs.command.as_deref().unwrap(), ["./run-jobs"]);
    assert!(jobs.ports.is_empty());
    assert_eq!(jobs.environment["TZ"].as_deref(), Some("UTC"));
    assert_eq!(api.ports.len(), 1);
}

#[test]
fn extends_from_another_file() {
    let files = map(&[(
        "/proj/common/services.yaml",
        include_str!("corpus/extends_common.yaml"),
    )]);
    let text = include_str!("corpus/extends_main.yaml");
    let loaded = try_load(&[text], &BTreeMap::new(), &files).unwrap();
    let p = &loaded.project;
    // From another file, which itself extends; its relative paths are relative to its own directory.
    let proxy = &p.services["proxy"];
    assert_eq!(proxy.image.as_deref(), Some("envoyproxy/envoy:v1.31"));
    assert_eq!(proxy.read_only, Some(true));
    assert_eq!(proxy.security_opt, ["no-new-privileges:true"]);
    assert_eq!(proxy.tmpfs, ["/tmp"]);
    assert_eq!(
        mounts(p, "proxy"),
        ["/proj/common/envoy.yaml:/etc/envoy/envoy.yaml:ro"]
    );
    assert_eq!(proxy.build.as_ref().unwrap().context, "/proj/common/proxy");
    assert_eq!(proxy.env_file[0].path, "/proj/common/proxy.env");
    assert_eq!(proxy.environment["UPSTREAM"].as_deref(), Some("api:8080"));
    assert_eq!(
        (proxy.ports[0].published.as_deref(), proxy.ports[0].target),
        (Some("80"), 8080)
    );
    // Only the services of the main file are in the project.
    assert_eq!(
        p.services.keys().collect::<Vec<_>>(),
        ["api", "base", "jobs", "proxy"]
    );
}

#[test]
fn extends_errors_say_what_is_missing_or_circular() {
    let none = BTreeMap::new();
    let e = try_load(&["services: {a: {extends: b, image: x}}"], &none, &none).unwrap_err();
    assert_eq!(
        (e.kind, e.path.as_str()),
        (ErrorKind::Reference, "services.a.extends")
    );
    assert!(e.message.contains("\"b\""), "{e}");
    let e = try_load(
        &["services: {a: {extends: {file: gone.yaml, service: b}}}"],
        &none,
        &none,
    )
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::File);
    assert!(e.message.contains("/proj/gone.yaml"), "{e}");
    let e = try_load(
        &["services: {a: {extends: b}, b: {extends: {service: a}}}"],
        &none,
        &none,
    )
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Reference);
    assert!(
        e.message
            .contains("a in /proj/compose.yaml -> b in /proj/compose.yaml -> a in"),
        "{e}"
    );
    let e = try_load(&["services: {a: {extends: {file: x.yaml}}}"], &none, &none).unwrap_err();
    assert_eq!(e.path, "services.a.extends.service");
}
