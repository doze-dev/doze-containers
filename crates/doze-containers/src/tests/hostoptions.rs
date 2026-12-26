//! The options of a container (`HostConfig`): every one that is taken does something, or its row in
//! `crates/doze-dockerapi/spec/host-options.tsv`, which the coverage page is made from, says what the engine answers.

use std::collections::BTreeSet;
use std::sync::Arc;

use doze_dockerapi::body::HostConfig;
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Mount};
use serde_json::{Value, json};

use super::build_login::http;
use super::unserved::{json as body, on_socket, split};
use crate::engine::Engine;
use crate::testkit::{IMAGE, World, config, engine};

struct Row {
    field: &'static str,
    class: &'static str,
    example: Value,
    says: &'static str,
}

fn rows() -> Vec<Row> {
    include_str!("../../../doze-dockerapi/spec/host-options.tsv")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|line| {
            let cells: Vec<&str> = line.split('\t').collect();
            let [field, _, class, example, says] = cells[..] else {
                panic!("not five cells: {line}");
            };
            let example = serde_json::from_str(example).unwrap();
            Row {
                field,
                class,
                example,
                says,
            }
        })
        .collect()
}

fn create(socket: &std::path::Path, name: &str, host: &Value) -> (u16, Value) {
    let request = json!({ "Image": IMAGE, "HostConfig": host }).to_string();
    let head = format!("POST /v1.54/containers/create?name={name} HTTP/1.1");
    let answer = http(socket, &head, request.as_bytes());
    (split(&answer).0, body(&answer))
}

fn up(tag: &str) -> (Arc<Engine<SimFs>>, std::path::PathBuf) {
    let engine = engine(&SimFs::new(), &Arc::new(World::default()), config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let socket = on_socket(&engine, tag);
    (engine, socket)
}

fn request_of(engine: &Engine<SimFs>, name: &str) -> ContainerRequest {
    engine.inspect(name).unwrap().request
}

#[test]
fn every_option_has_a_row_and_is_answered_as_its_row_says() {
    let rows = rows();
    let written: BTreeSet<&str> = rows.iter().map(|r| r.field).collect();
    let fields = serde_json::to_value(HostConfig::default()).unwrap();
    let read: BTreeSet<&str> = fields
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(written, read, "a field without a row, or a row without one");

    let (_engine, socket) = up("options");
    assert_eq!(create(&socket, "other", &json!({})).0, 201);
    let mut wrong = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        let (code, answer) = create(&socket, &format!("row-{at}"), &row.example);
        let message = answer["message"].as_str().unwrap_or_default();
        let warnings = &answer["Warnings"];
        let right = match row.class {
            "works" | "no-effect" => code == 201 && *warnings == json!([]),
            "warned" => code == 201 && *warnings == json!([row.says]),
            "refused" => (400..=501).contains(&code) && message == row.says,
            other => panic!("{other} is no class"),
        };
        if !right || (row.class == "no-effect" && row.says.is_empty()) {
            wrong.push(format!("{} ({}): {code} {answer}", row.example, row.class));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The modes no engine knows are refused as Docker refuses them, and the modes every container has are taken.
#[test]
fn a_mode_that_is_none_is_dockers_error() {
    let (_engine, socket) = up("modes");
    for (host, says) in [
        (json!({ "PidMode": "x" }), "invalid PID mode: x"),
        (json!({ "IpcMode": "x" }), "invalid IPC mode: x"),
        (json!({ "UTSMode": "x" }), "invalid UTS mode: x"),
        (
            json!({ "CgroupnsMode": "x" }),
            "invalid cgroup namespace mode: x",
        ),
        (
            json!({ "UsernsMode": "x" }),
            "invalid user namespace mode: x",
        ),
        (
            json!({ "MemorySwappiness": 101 }),
            "Invalid value: 101, valid memory swappiness range is 0-100",
        ),
    ] {
        let (code, answer) = create(&socket, "bad", &host);
        assert_eq!((code, answer["message"].as_str()), (400, Some(says)));
    }
}

#[test]
fn the_mounts_of_another_container_are_taken_and_its_own_win() {
    let (engine, socket) = up("from");
    let first =
        json!({ "Binds": ["data:/data", "logs:/logs", "/tmp:/host"], "Tmpfs": { "/t": "" } });
    assert_eq!(create(&socket, "first", &first).0, 201);
    let second = json!({ "VolumesFrom": ["first:ro"], "Binds": ["mine:/logs"] });
    assert_eq!(create(&socket, "second", &second).0, 201);
    let mounts = request_of(&engine, "second").mounts;
    let mut seen: Vec<(String, String, bool)> = mounts
        .iter()
        .map(|m| match m {
            Mount::Volume {
                name,
                target,
                read_only,
                ..
            } => (target.clone(), name.clone().unwrap_or_default(), *read_only),
            Mount::Bind {
                source,
                target,
                read_only,
                ..
            } => (target.clone(), source.clone(), *read_only),
            Mount::Tmpfs { target, .. } => (target.clone(), "tmpfs".into(), false),
        })
        .collect();
    seen.sort();
    let had = |target: &str, name: &str, ro| (target.to_owned(), name.to_owned(), ro);
    let host = seen[1].1.clone();
    assert!(host.ends_with("/tmp"), "{host}");
    assert_eq!(
        seen,
        [
            had("/data", "data", true),
            had("/host", &host, true),
            had("/logs", "mine", false)
        ]
    );
    let (code, answer) = create(&socket, "third", &json!({ "VolumesFrom": ["nobody"] }));
    assert_eq!(
        (code, answer["message"].as_str()),
        (400, Some("No such container: nobody"))
    );
}

#[test]
fn options_the_docker_cli_sends_as_something_else_reach_the_container() {
    let (engine, socket) = up("sent");
    let open = json!({ "MaskedPaths": [], "ReadonlyPaths": [] });
    assert_eq!(create(&socket, "open", &open).0, 201);
    assert_eq!(
        request_of(&engine, "open").security_opts,
        ["systempaths=unconfined"]
    );
    // `--cpu-quota` alone is of Docker's own period, 100 ms.
    assert_eq!(
        create(&socket, "half", &json!({ "CpuQuota": 50_000 })).0,
        201
    );
    assert_eq!(request_of(&engine, "half").resources.nano_cpus, 500_000_000);
    let labelled = json!({ "Mounts": [{ "Type": "volume", "Source": "kept", "Target": "/k",
        "VolumeOptions": { "Labels": { "run": "7" } } }] });
    assert_eq!(create(&socket, "labelled", &labelled).0, 201);
    let volumes = engine.volumes();
    let (volume, _) = volumes.iter().find(|(v, _)| v.name == "kept").unwrap();
    assert_eq!(volume.labels["run"], "7");
}

/// `--ipc host` is asked for to get a large `/dev/shm`: half of the memory there is, or the size named.
#[test]
fn ipc_host_has_a_large_shared_memory_of_its_own() {
    let (engine, socket) = up("shm");
    let half = i64::from(engine.vm_size().memory_mb) << 19;
    for (name, host, size) in [
        ("large", json!({ "IpcMode": "host" }), Some(half)),
        (
            "named",
            json!({ "IpcMode": "host", "ShmSize": 1 << 30 }),
            Some(1 << 30),
        ),
        ("plain", json!({ "IpcMode": "private" }), None),
    ] {
        assert_eq!(create(&socket, name, &host).0, 201);
        assert_eq!(request_of(&engine, name).resources.shm_size, size, "{name}");
        let shown = http(
            &socket,
            &format!("GET /v1.54/containers/{name}/json HTTP/1.1"),
            b"",
        );
        let shown = body(&shown)["HostConfig"]["ShmSize"].clone();
        assert_eq!(shown, size.unwrap_or(64 << 20), "{name}");
    }
}

/// A bare number of milliseconds that may have been meant as seconds is asked about.
#[test]
fn a_bare_ready_within_is_said_to_be_milliseconds() {
    let (_engine, socket) = up("within");
    for (at, (within, says)) in [
        (
            "30",
            json!([
                "dev.doze.ready-within=30 is 30 milliseconds: write dev.doze.ready-within=30s for seconds, or \
                 dev.doze.ready-within=30ms to say so."
            ]),
        ),
        ("30s", json!([])),
        ("500ms", json!([])),
        ("120000", json!([])),
    ]
    .into_iter()
    .enumerate()
    {
        let request = json!({ "Image": IMAGE, "Labels": { "dev.doze.ready-within": within } });
        let head = format!("POST /v1.54/containers/create?name=within-{at} HTTP/1.1");
        let answer = http(&socket, &head, request.to_string().as_bytes());
        assert_eq!((split(&answer).0, &body(&answer)["Warnings"]), (201, &says));
    }
}
