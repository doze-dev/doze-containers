//! A Docker client's bind mounts as the engine takes them: which sources must exist already, and what
//! `inspect` says of each; published ports as a client writes them.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use doze_fs::sim::SimFs;
use serde_json::{Value, json};

use crate::testkit::{IMAGE, World, config, engine};

/// What a create says of what it was asked for and does not do, or may not have been meant.
#[test]
fn a_create_says_what_does_nothing_and_what_a_bare_number_means() {
    let said = |body: Value| super::super::warnings::of(&serde_json::from_value(body).unwrap());
    let gpus = json!({ "Image": IMAGE, "HostConfig": { "DeviceRequests": [
        { "Driver": "", "Count": -1, "DeviceIDs": null, "Capabilities": [["gpu"]], "Options": {} },
    ] } });
    let told = said(gpus);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("--gpus is accepted and does nothing"));
    let within =
        |v: &str| said(json!({ "Image": IMAGE, "Labels": { "dev.doze.ready-within": v } }));
    assert_eq!(
        within("30"),
        [
            "dev.doze.ready-within=30 is 30 milliseconds: write dev.doze.ready-within=30s for seconds, or \
          dev.doze.ready-within=30ms to say so."
        ]
    );
    for plain in ["30s", "500ms", "120000"] {
        assert!(within(plain).is_empty(), "{plain}");
    }
    assert!(said(json!({ "Image": IMAGE, "Labels": { "dev.doze.sleep": "300" } })).is_empty());
}

fn spec_of(body: &Value) -> crate::engine::CreateSpec {
    let request = serde_json::from_value(body.clone()).unwrap();
    super::spec(Some("binds".into()), &request, body.clone()).unwrap()
}

/// `-v` makes a missing source; `--mount` refuses one; a `--mount` with `CreateMountpoint` (what Compose sends
/// for a long-syntax volume, `create_host_path` being on by default) makes it, as Docker does.
#[test]
fn only_a_mount_without_create_mountpoint_needs_its_source_to_exist() {
    let spec = spec_of(&json!({
        "Image": IMAGE,
        "HostConfig": {
            "Binds": ["/host/v:/v"],
            "Mounts": [
                { "Type": "bind", "Source": "/host/strict", "Target": "/strict" },
                { "Type": "bind", "Source": "/host/made", "Target": "/made",
                  "BindOptions": { "CreateMountpoint": true } },
                { "Type": "volume", "Source": "named", "Target": "/named" },
            ],
        },
    }));
    let must: Vec<&str> = spec.bind_must_exist.iter().map(String::as_str).collect();
    assert_eq!(must, ["/host/strict"]);
    assert_eq!(spec.request.mounts.len(), 4);
}

/// Docker Desktop's consistency hints and the SELinux labels are accepted on any host and change nothing.
#[test]
fn consistency_hints_and_selinux_labels_are_accepted_and_mean_nothing() {
    let spec = spec_of(&json!({
        "Image": IMAGE,
        "HostConfig": { "Binds": [
            "/host/a:/a:cached", "/host/b:/b:delegated", "/host/c:/c:consistent",
            "/host/d:/d:z", "/host/e:/e:Z,ro", "/host/f:/f:ro,cached",
        ] },
    }));
    let read_only: Vec<bool> = spec
        .request
        .mounts
        .iter()
        .map(|m| {
            matches!(
                m,
                doze_runspec::Mount::Bind {
                    read_only: true,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(read_only, [false, false, false, false, true, true]);
}

#[test]
fn inspect_shows_each_bind_with_the_mode_it_was_written_with() {
    let root = std::env::temp_dir().join(format!("doze-inspect-binds-{}", std::process::id()));
    std::fs::create_dir_all(root.join("src")).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    let src = root.join("src").display().to_string();
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let body = json!({
        "Image": IMAGE,
        "HostConfig": {
            "Binds": [format!("{src}:/ro:ro,cached"), format!("{src}:/plain")],
            "Mounts": [{ "Type": "bind", "Source": src, "Target": "/long", "ReadOnly": true }],
        },
    });
    let record = engine.create(spec_of(&body)).unwrap();
    let shown = crate::docker::inspect::container(&engine, &record);
    let _ = std::fs::remove_dir_all(&root);
    let mounts: Vec<(String, String, bool)> = shown["Mounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            assert_eq!(m["Type"], "bind");
            assert_eq!(m["Source"], src.as_str());
            assert_eq!(m["Propagation"], "rprivate");
            let text = |key: &str| m[key].as_str().unwrap().to_owned();
            (
                text("Destination"),
                text("Mode"),
                m["RW"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        mounts,
        [
            ("/ro".to_owned(), "ro,cached".to_owned(), false),
            ("/plain".to_owned(), String::new(), true),
            ("/long".to_owned(), String::new(), false),
        ]
    );
}

/// A host port of `"0"` is any free port, as an empty one is (Moby's allocator takes 0 as "pick one"); Moby 29's
/// Go client writes `"0"` for a port published without one, and Testcontainers' Ryuk was published on port 0.
#[test]
fn a_host_port_of_zero_is_any_free_port() {
    let spec = spec_of(&json!({
        "Image": IMAGE,
        "ExposedPorts": { "8080/tcp": {} },
        "HostConfig": { "PortBindings": {
            "8080/tcp": [{ "HostIp": "", "HostPort": "0" }],
            "53/udp": [{ "HostIp": "127.0.0.1", "HostPort": "0" }],
            "9000/tcp": [{ "HostIp": "", "HostPort": "9001" }],
        } },
    }));
    let mut ports: Vec<_> = spec
        .request
        .ports
        .iter()
        .map(|p| (p.container_port, p.host_port))
        .collect();
    ports.sort_by_key(|p| p.0);
    assert_eq!(
        ports,
        [
            (53, doze_runspec::HostPort::Any),
            (8080, doze_runspec::HostPort::Any),
            (9000, doze_runspec::HostPort::Fixed(9001)),
        ]
    );
}
