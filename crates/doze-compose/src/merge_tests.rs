use super::*;
use crate::yaml::parse;

fn merged(base: &str, over: &str) -> serde_json::Value {
    try_merge(base, over).unwrap()
}

fn try_merge(base: &str, over: &str) -> Result<serde_json::Value, Error> {
    let files = ["base.yaml".to_owned(), "over.yaml".to_owned()];
    let (a, b) = (
        parse(base, 0).unwrap().remove(0),
        parse(over, 1).unwrap().remove(0),
    );
    let mut node = merge(&files, a, b, &mut Vec::new())?;
    strip_tags(&mut node);
    Ok(node.to_json())
}

fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn mappings_merge_scalars_replace_lists_append() {
    let got = merged(
        "services: {web: {image: a, user: root, cap_add: [NET_ADMIN], expose: [80]}}",
        "services: {web: {image: b, cap_add: [SYS_TIME, NET_ADMIN], expose: [80, 81]}, db: {image: pg}}",
    );
    let want = json(
        r#"{"services": {"web": {"image": "b", "user": "root", "cap_add": ["NET_ADMIN", "SYS_TIME"],
            "expose": [80, 81]}, "db": {"image": "pg"}}}"#,
    );
    assert_eq!(got, want);
}

#[test]
fn command_entrypoint_and_test_replace() {
    let got = merged(
        "services: {web: {command: [a, b], entrypoint: [x], healthcheck: {test: [CMD, a], retries: 2}}}",
        "services: {web: {command: [c], entrypoint: y z, healthcheck: {test: [CMD, b]}}}",
    );
    let want = json(
        r#"{"services": {"web": {"command": ["c"], "entrypoint": "y z",
            "healthcheck": {"test": ["CMD", "b"], "retries": 2}}}}"#,
    );
    assert_eq!(got, want);
}

#[test]
fn environment_and_labels_merge_by_key_across_both_forms() {
    let got = merged(
        "services: {web: {environment: {A: 1, B: 2, KEEP: }, labels: [x=1, y=2]}}",
        "services: {web: {environment: [B=two, C=3], labels: {y: two}}}",
    );
    let want = json(
        r#"{"services": {"web": {"environment": ["A=1", "B=two", "KEEP", "C=3"], "labels": ["x=1", "y=two"]}}}"#,
    );
    assert_eq!(got, want);
}

#[test]
fn ports_and_volumes_are_unique_by_what_they_claim() {
    let got = merged(
        "services: {web: {ports: ['80:80'], volumes: ['./a:/data', 'named:/keep']}}",
        "services: {web: {ports: ['80:80', '443:443'], volumes: ['./b:/data:ro']}}",
    );
    let want = json(
        r#"{"services": {"web": {"ports": ["80:80", "443:443"], "volumes": ["./b:/data:ro", "named:/keep"]}}}"#,
    );
    assert_eq!(got, want);
}

#[test]
fn depends_on_and_networks_merge_across_forms() {
    let got = merged(
        "services: {web: {depends_on: [db], networks: [front]}}",
        "services: {web: {depends_on: {db: {condition: service_healthy}, cache: {condition: service_started}}, networks: {back: {aliases: [api]}}}}",
    );
    let want = json(
        r#"{"services": {"web": {
            "depends_on": {"db": {"condition": "service_healthy", "required": true},
                           "cache": {"condition": "service_started"}},
            "networks": {"front": null, "back": {"aliases": ["api"]}}}}}"#,
    );
    assert_eq!(got, want);
}

#[test]
fn build_string_and_mapping_merge() {
    let got = merged(
        "services: {web: {build: ./app}}",
        "services: {web: {build: {target: dev, args: [A=1]}}}",
    );
    let want = json(
        r#"{"services": {"web": {"build": {"context": "./app", "target": "dev", "args": ["A=1"]}}}}"#,
    );
    assert_eq!(got, want);
}

#[test]
fn logging_is_replaced_when_the_driver_changes() {
    let base = "services: {web: {logging: {driver: json-file, options: {max-size: 10m}}}}";
    let same = merged(base, "services: {web: {logging: {options: {max-file: 3}}}}");
    assert_eq!(
        same["services"]["web"]["logging"]["options"],
        json(r#"{"max-size": "10m", "max-file": 3}"#)
    );
    let other = merged(base, "services: {web: {logging: {driver: syslog}}}");
    assert_eq!(
        other["services"]["web"]["logging"],
        json(r#"{"driver": "syslog"}"#)
    );
}

#[test]
fn reset_removes_and_override_replaces() {
    let got = merged(
        "services: {web: {image: a, ports: ['80:80'], environment: {A: 1}, volumes: ['a:/a']}}",
        "services: {web: {ports: !reset [], environment: !override {B: 2}, volumes: !override ['b:/b']}}",
    );
    let want = json(
        r#"{"services": {"web": {"image": "a", "environment": {"B": 2}, "volumes": ["b:/b"]}}}"#,
    );
    assert_eq!(got, want);
}

#[test]
fn a_null_keeps_what_was_there() {
    let got = merged(
        "services: {web: {image: a, user: u}}",
        "services: {web: {user: }}",
    );
    assert_eq!(
        got,
        json(r#"{"services": {"web": {"image": "a", "user": "u"}}}"#)
    );
}

#[test]
fn a_shape_mismatch_is_an_error_that_names_the_path_and_file() {
    let e = try_merge(
        "services: {web: {cap_add: [A]}}",
        "services:\n  web:\n    cap_add: B\n",
    )
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Merge);
    assert_eq!(
        (e.file.as_str(), e.path.as_str(), e.line),
        ("over.yaml", "services.web.cap_add", Some(3))
    );
}
