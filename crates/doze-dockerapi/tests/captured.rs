//! Every request real clients were recorded sending (docker CLI, Compose, buildx, Testcontainers, against Moby 29.5.2),
//! replayed through the router and the body parsers. `tests/fixtures/s2-requests.jsonl` is the capture's method,
//! target and JSON body, with the user's home directory renamed.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use doze_dockerapi::Route;
use doze_dockerapi::body::{
    ContainerCreateRequest, ContainerUpdateRequest, ExecCreateRequest, NetworkConnectRequest,
    NetworkCreateRequest, NetworkDisconnectRequest, VolumeCreateRequest, parse_body,
};
use doze_dockerapi::route::route;

#[derive(serde::Deserialize)]
struct Captured {
    method: String,
    target: String,
    #[serde(default)]
    body: Option<serde_json::Value>,
}

fn captured() -> Vec<Captured> {
    let path = format!(
        "{}/tests/fixtures/s2-requests.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn every_captured_request_routes() {
    let all = captured();
    assert_eq!(all.len(), 423);
    let mut endpoints = std::collections::BTreeSet::new();
    for c in &all {
        let routed = route(&c.method, &c.target)
            .unwrap_or_else(|e| panic!("{} {}: {e:?}", c.method, c.target));
        assert!(
            routed.info.captured,
            "{} {} matched a row marked as not captured",
            c.method, c.target
        );
        endpoints.insert(format!("{:?}", routed.info.endpoint));
    }
    assert_eq!(endpoints.len(), 54, "the capture's 54 distinct endpoints");
}

#[test]
fn every_captured_body_parses_as_its_routes_type() {
    let mut parsed = 0;
    for c in captured() {
        let Some(body) = &c.body else { continue };
        let bytes = serde_json::to_vec(body).unwrap();
        let what = format!("{} {}", c.method, c.target);
        match route(&c.method, &c.target).unwrap().route {
            Route::ContainerCreate(_) => {
                let request: ContainerCreateRequest =
                    parse_body(&bytes).unwrap_or_else(|e| panic!("{what}: {e:?}"));
                assert!(
                    body.get("Image").is_none() || !request.config.image.is_empty(),
                    "{what}: the image was lost"
                );
            }
            Route::ExecCreate { .. } => drop(
                parse_body::<ExecCreateRequest>(&bytes).unwrap_or_else(|e| panic!("{what}: {e:?}")),
            ),
            Route::ContainerUpdate { .. } => drop(
                parse_body::<ContainerUpdateRequest>(&bytes)
                    .unwrap_or_else(|e| panic!("{what}: {e:?}")),
            ),
            Route::NetworkCreate => drop(
                parse_body::<NetworkCreateRequest>(&bytes)
                    .unwrap_or_else(|e| panic!("{what}: {e:?}")),
            ),
            Route::NetworkConnect { .. } => drop(
                parse_body::<NetworkConnectRequest>(&bytes)
                    .unwrap_or_else(|e| panic!("{what}: {e:?}")),
            ),
            Route::NetworkDisconnect { .. } => drop(
                parse_body::<NetworkDisconnectRequest>(&bytes)
                    .unwrap_or_else(|e| panic!("{what}: {e:?}")),
            ),
            Route::VolumeCreate => drop(
                parse_body::<VolumeCreateRequest>(&bytes)
                    .unwrap_or_else(|e| panic!("{what}: {e:?}")),
            ),
            other => panic!("{what}: a body on {other:?}"),
        }
        parsed += 1;
    }
    assert_eq!(parsed, 32);
}
