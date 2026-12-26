//! `GET /containers/json`: every filter narrows the list, and one the engine does not take is refused.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;

use doze_containers_proto::control::Sleep;
use doze_fs::sim::SimFs;
use doze_runspec::net::NetworkRequest;
use doze_runspec::{ContainerRequest, NetworkMode};

use super::doze::listening;
use super::net::up;
use super::ports::{PORTS, free_port};
use crate::engine::{CreateSpec, Engine};
use crate::testkit::IMAGE;

fn made(engine: &Arc<Engine<SimFs>>, name: &str, request: ContainerRequest) -> String {
    let spec = CreateSpec {
        name: Some(name.into()),
        image: IMAGE.into(),
        request,
        sleep: Sleep::Default,
        ..CreateSpec::default()
    };
    // Lists and wakes are in the order things were made, by the millisecond.
    std::thread::sleep(std::time::Duration::from_millis(3));
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    id
}

fn get(socket: &Path, filters: &str) -> (u16, String) {
    let query: String = filters.bytes().map(|b| format!("%{b:02X}")).collect();
    let mut s = UnixStream::connect(socket).unwrap();
    let request = format!(
        "GET /v1.54/containers/json?all=1&filters={query} HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n"
    );
    s.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = s.read_to_string(&mut answer);
    let status = answer.split(' ').nth(1).and_then(|c| c.parse().ok());
    (status.unwrap_or(0), answer)
}

#[test]
fn each_filter_narrows_the_list_and_an_unknown_one_is_refused() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, _, engine) = up();
    let network = engine
        .network_create(NetworkRequest {
            name: "shop".into(),
            ..NetworkRequest::default()
        })
        .unwrap();
    let port = free_port();
    made(&engine, "first", ContainerRequest::default());
    made(
        &engine,
        "onshop",
        ContainerRequest {
            network_mode: NetworkMode::Named("shop".into()),
            ..ContainerRequest::default()
        },
    );
    made(
        &engine,
        "web",
        ContainerRequest {
            ports: doze_runspec::parse_port_spec(&format!("127.0.0.1:{port}:80")).unwrap(),
            expose: vec!["9000/tcp".into()],
            ..ContainerRequest::default()
        },
    );
    let socket = listening(&engine, "filters");
    let listed = |filters: &str| {
        let (status, body) = get(&socket, filters);
        assert_eq!(status, 200, "{filters}: {body}");
        ["first", "onshop", "web"]
            .into_iter()
            .filter(|n| body.contains(&format!("\"/{n}\"")))
            .collect::<Vec<_>>()
            .join(" ")
    };

    let short = &network.id[..12];
    for (filters, want) in [
        (r#"{}"#.to_owned(), "first onshop web"),
        (r#"{"network":["shop"]}"#.to_owned(), "onshop"),
        (format!(r#"{{"network":["{short}"]}}"#), "onshop"),
        (r#"{"network":["bridge"]}"#.to_owned(), "first web"),
        (r#"{"network":["nowhere"]}"#.to_owned(), ""),
        (format!(r#"{{"publish":["{port}"]}}"#), "web"),
        (format!(r#"{{"publish":["{port}/udp"]}}"#), ""),
        (r#"{"publish":["80"]}"#.to_owned(), ""),
        (r#"{"expose":["80"]}"#.to_owned(), "web"),
        (r#"{"expose":["8000-9999/tcp"]}"#.to_owned(), "web"),
        (r#"{"health":["unhealthy"]}"#.to_owned(), ""),
        (r#"{"health":["none"]}"#.to_owned(), "first onshop web"),
        (r#"{"before":["onshop"]}"#.to_owned(), "first"),
        (r#"{"since":["onshop"]}"#.to_owned(), "web"),
        (r#"{"is-task":["true"]}"#.to_owned(), ""),
    ] {
        assert_eq!(listed(&filters), want, "{filters}");
    }
}

#[test]
fn a_filter_the_engine_does_not_take_is_refused_not_passed_over() {
    let (_, _, engine) = up();
    let socket = listening(&engine, "refused");
    for filters in [
        r#"{"nework":["shop"]}"#,
        r#"{"label!":["a"]}"#,
        r#"{"status":["up"]}"#,
        r#"{"health":["ill"]}"#,
        r#"{"publish":["http"]}"#,
        r#"{"exited":["x"]}"#,
    ] {
        let (status, body) = get(&socket, filters);
        assert_eq!(status, 400, "{filters}: {body}");
        assert!(body.contains("invalid filter"), "{filters}: {body}");
    }
    let (status, _) = get(&socket, r#"{"before":["nobody"]}"#);
    assert_eq!(status, 404);
}

/// `docker ps` shows the ports a running container exposes beside the published ones, and `inspect` has them as `null`:
/// Docker's `5432/tcp`, without an address.
#[test]
fn a_port_that_is_only_exposed_is_listed_while_the_container_runs() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, _, engine) = up();
    let port = free_port();
    let request = |network_mode| ContainerRequest {
        network_mode,
        expose: vec!["9000/tcp".into(), "53/udp".into(), "80/tcp".into()],
        ..ContainerRequest::default()
    };
    let web = made(
        &engine,
        "web",
        ContainerRequest {
            ports: doze_runspec::parse_port_spec(&format!("127.0.0.1:{port}:80")).unwrap(),
            ..request(NetworkMode::Bridge)
        },
    );
    let host = made(&engine, "onhost", request(NetworkMode::Host));
    let rows = |id: &str| {
        let row = crate::docker::inspect::summary(&engine, &engine.inspect(id).unwrap());
        let ports = row["Ports"].as_array().unwrap().iter();
        let mut said: Vec<String> = ports
            .map(|p| format!("{} {} {}", p["PrivatePort"], p["Type"], p["PublicPort"]))
            .collect();
        said.sort();
        // The image exposes ports of its own.
        said.retain(|s| ["53 ", "80 ", "9000 "].iter().any(|p| s.starts_with(p)));
        said
    };
    assert_eq!(
        rows(&web),
        [
            "53 \"udp\" null".to_owned(),
            format!("80 \"tcp\" {port}"),
            "9000 \"tcp\" null".to_owned()
        ]
    );
    assert!(rows(&host).is_empty(), "the host's network has them all");
    engine.stop(&web, Some(0)).unwrap();
    assert!(rows(&web).is_empty(), "as Docker, none once it has stopped");
}
