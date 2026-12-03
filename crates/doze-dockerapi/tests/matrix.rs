//! Every endpoint row of docs/port/containers/spikes/s2-api-matrix.md routes, and every query parameter the matrix saw is read.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use doze_dockerapi::route::{WaitCondition, route};
use doze_dockerapi::{ApiVersion, ENDPOINTS, Method, Route};

/// One row of the matrix: method, the matrix's endpoint column, a concrete path for it, and the parameters of
/// its "Query parameters seen" column, each with a value that is not the default.
type Row = (
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
);

const FILTERS: &str = "filters=%7B%22label%22%3A%5B%22com.docker.compose.project%3Dshop%22%5D%7D";

/// Copied by hand from the matrix, in its order. 54 rows.
#[rustfmt::skip]
const ROWS: &[Row] = &[
    ("HEAD", "/_ping", "/_ping", &[]),
    ("POST", "/build", "/build", &["dockerfile=Dockerfile.dev", "labels=%7B%22a%22%3A%22b%22%7D", "t=app%3A1", "version=1"]),
    ("POST", "/commit", "/commit", &["container=web", "repo=snap", "tag=v1"]),
    ("POST", "/containers/create", "/containers/create", &["name=web"]),
    ("GET", "/containers/json", "/containers/json", &[FILTERS, "all=1"]),
    ("DELETE", "/containers/{id}", "/containers/abc123", &["force=1", "v=1"]),
    ("GET", "/containers/{id}/archive", "/containers/abc123/archive", &["path=%2Fetc%2Fhosts"]),
    ("HEAD", "/containers/{id}/archive", "/containers/abc123/archive", &["path=%2Fetc%2Fhosts"]),
    ("PUT", "/containers/{id}/archive", "/containers/abc123/archive", &["noOverwriteDirNonDir=true", "path=%2Ftmp"]),
    ("POST", "/containers/{id}/attach", "/containers/abc123/attach", &["stderr=1", "stdout=1", "stream=1", "stdin=1"]),
    ("GET", "/containers/{id}/changes", "/containers/abc123/changes", &[]),
    ("POST", "/containers/{id}/exec", "/containers/abc123/exec", &[]),
    ("GET", "/containers/{id}/export", "/containers/abc123/export", &[]),
    ("GET", "/containers/{id}/json", "/containers/abc123/json", &[]),
    ("POST", "/containers/{id}/kill", "/containers/abc123/kill", &["signal=SIGINT"]),
    ("GET", "/containers/{id}/logs", "/containers/abc123/logs", &["stderr=1", "stdout=1", "tail=10", "since=1700000000", "timestamps=1", "follow=1"]),
    ("POST", "/containers/{id}/pause", "/containers/abc123/pause", &[]),
    ("POST", "/containers/{id}/rename", "/containers/abc123/rename", &["name=web2"]),
    ("POST", "/containers/{id}/restart", "/containers/abc123/restart", &[]),
    ("POST", "/containers/{id}/start", "/containers/abc123/start", &[]),
    ("GET", "/containers/{id}/stats", "/containers/abc123/stats", &["stream=0"]),
    ("POST", "/containers/{id}/stop", "/containers/abc123/stop", &[]),
    ("GET", "/containers/{id}/top", "/containers/abc123/top", &[]),
    ("POST", "/containers/{id}/unpause", "/containers/abc123/unpause", &[]),
    ("POST", "/containers/{id}/update", "/containers/abc123/update", &[]),
    ("POST", "/containers/{id}/wait", "/containers/abc123/wait", &["condition=next-exit"]),
    ("GET", "/events", "/events", &[FILTERS]),
    ("GET", "/exec/{id}/json", "/exec/e1f2/json", &[]),
    ("POST", "/exec/{id}/start", "/exec/e1f2/start", &[]),
    ("POST", "/grpc", "/grpc", &[]),
    ("POST", "/images/create", "/images/create", &["fromImage=alpine", "tag=3.20"]),
    ("GET", "/images/get", "/images/get", &["names=alpine%3A3.20"]),
    ("GET", "/images/json", "/images/json", &["manifests=1"]),
    ("POST", "/images/load", "/images/load", &["quiet=1"]),
    ("POST", "/images/prune", "/images/prune", &["filters=%7B%22dangling%22%3A%5B%22true%22%5D%7D"]),
    ("DELETE", "/images/{name}", "/images/alpine:3.20", &["force=1"]),
    ("GET", "/images/{name}/history", "/images/alpine:3.20/history", &[]),
    ("GET", "/images/{name}/json", "/images/ghcr.io/org/app:1.2/json", &["manifests=1", "platform=%7B%22os%22%3A%22linux%22%7D"]),
    ("POST", "/images/{name}/push", "/images/localhost:5000/app/push", &["tag=1"]),
    ("POST", "/images/{name}/tag", "/images/alpine:3.20/tag", &["repo=localhost%3A5000%2Fapp", "tag=1"]),
    ("GET", "/info", "/info", &[]),
    ("GET", "/networks", "/networks", &[FILTERS]),
    ("POST", "/networks/create", "/networks/create", &[]),
    ("DELETE", "/networks/{id}", "/networks/shop_default", &[]),
    ("GET", "/networks/{id}", "/networks/shop_default", &[]),
    ("POST", "/networks/{id}/connect", "/networks/shop_default/connect", &[]),
    ("POST", "/networks/{id}/disconnect", "/networks/shop_default/disconnect", &[]),
    ("POST", "/session", "/session", &[]),
    ("GET", "/system/df", "/system/df", &[]),
    ("GET", "/version", "/version", &[]),
    ("GET", "/volumes", "/volumes", &[FILTERS]),
    ("POST", "/volumes/create", "/volumes/create", &[]),
    ("DELETE", "/volumes/{name}", "/volumes/shop_data", &["force=1"]),
    ("GET", "/volumes/{name}", "/volumes/shop_data", &[]),
];

fn target(path: &str, params: &[&str]) -> String {
    if params.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", params.join("&"))
    }
}

#[test]
fn the_table_is_the_matrix() {
    assert_eq!(ROWS.len(), 54);
    for info in ENDPOINTS.iter().filter(|e| e.captured) {
        let rows = ROWS
            .iter()
            .filter(|r| r.0 == info.method.as_str() && r.1 == info.pattern)
            .count();
        assert_eq!(rows, 1, "{} {}", info.method.as_str(), info.pattern);
    }
}

#[test]
fn every_row_routes_with_and_without_a_version() {
    for (method, pattern, path, params) in ROWS {
        let plain = target(path, params);
        let bare = route(method, &plain).unwrap_or_else(|e| panic!("{method} {plain}: {e:?}"));
        assert_eq!(bare.version, None, "{plain}");
        assert_eq!(bare.info.pattern, *pattern, "{plain}");
        assert_eq!(Some(bare.info.method), Method::parse(method));
        assert!(bare.info.captured, "{plain}");
        let versioned = route(method, &format!("/v1.54{plain}")).unwrap();
        assert_eq!(versioned.version, Some(ApiVersion::new(1, 54)), "{plain}");
        assert_eq!(versioned.route, bare.route, "{plain}");
        assert_eq!(versioned.info.endpoint, bare.info.endpoint, "{plain}");
    }
}

/// Leaving any one listed parameter out changes the routed request, so each one is read and not ignored.
#[test]
fn every_listed_parameter_is_read() {
    for (method, _, path, params) in ROWS {
        let all = route(method, &target(path, params)).map(|r| r.route);
        assert!(all.is_ok(), "{method} {path}");
        for skip in 0..params.len() {
            let fewer: Vec<&str> = params
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != skip)
                .map(|(_, p)| *p)
                .collect();
            let without = route(method, &target(path, &fewer)).map(|r| r.route);
            assert_ne!(
                without, all,
                "{method} {path}: {} made no difference",
                params[skip]
            );
        }
    }
}

#[test]
fn flags_from_the_matrix() {
    for (method, pattern, path, params) in ROWS {
        let info = route(method, &target(path, params)).unwrap().info;
        // The matrix's Hijack column and its Notes (upgrade=tcp, upgrade=h2c).
        let hijack = match *pattern {
            "/containers/{id}/attach" | "/exec/{id}/start" => Some("tcp"),
            "/grpc" | "/session" => Some("h2c"),
            _ => None,
        };
        assert_eq!(info.hijack.map(|u| u.token()), hijack, "{pattern}");
    }
}

fn routed(method: &str, target: &str) -> Route {
    route(method, target).unwrap().route
}

#[test]
fn container_parameters_have_their_values() {
    let Route::ContainerList(list) =
        routed("GET", &format!("/v1.54/containers/json?all=1&{FILTERS}"))
    else {
        panic!()
    };
    assert!(list.all);
    assert_eq!(
        list.filters.get("label"),
        ["com.docker.compose.project=shop"]
    );
    let Route::ContainerLogs { id, params } = routed(
        "GET",
        "/v1.54/containers/abc/logs?follow=1&stderr=1&stdout=1&tail=10&since=1700000000&timestamps=1",
    ) else {
        panic!()
    };
    assert_eq!(id, "abc");
    assert!(params.follow && params.stdout && params.stderr && params.timestamps);
    assert_eq!(
        (params.tail_lines(), params.since.as_deref()),
        (Some(10), Some("1700000000"))
    );
    let Route::ContainerAttach { params, .. } = routed(
        "POST",
        "/containers/abc/attach?stderr=1&stdout=1&stream=1&stdin=1",
    ) else {
        panic!()
    };
    assert!(params.stream && params.stdin && params.stdout && params.stderr && !params.logs);
    assert_eq!(
        routed("POST", "/containers/abc/wait?condition=next-exit"),
        Route::ContainerWait {
            id: "abc".into(),
            condition: WaitCondition::NextExit
        }
    );
    assert_eq!(
        routed("POST", "/containers/abc/kill?signal=SIGINT"),
        Route::ContainerKill {
            id: "abc".into(),
            signal: Some("SIGINT".into())
        }
    );
    assert_eq!(
        routed("POST", "/containers/abc/rename?name=web2"),
        Route::ContainerRename {
            id: "abc".into(),
            name: "web2".into()
        }
    );
    let Route::ContainerArchivePut { params, .. } = routed(
        "PUT",
        "/containers/abc/archive?noOverwriteDirNonDir=true&path=%2Ftmp",
    ) else {
        panic!()
    };
    assert_eq!(
        (params.path.as_str(), params.no_overwrite_dir_non_dir),
        ("/tmp", true)
    );
    let Route::ContainerRemove { params, .. } = routed("DELETE", "/containers/abc?force=1&v=1")
    else {
        panic!()
    };
    assert!(params.force && params.volumes);
    let Route::ContainerCreate(create) = routed("POST", "/containers/create?name=web") else {
        panic!()
    };
    assert_eq!(create.name.as_deref(), Some("web"));
}

#[test]
fn image_parameters_have_their_values() {
    let Route::ImageCreate(pull) = routed("POST", "/v1.54/images/create?fromImage=alpine&tag=3.20")
    else {
        panic!()
    };
    assert_eq!(
        pull.reference().unwrap().to_string(),
        "docker.io/library/alpine:3.20"
    );
    let Route::Build(build) = routed(
        "POST",
        "/build?dockerfile=Dockerfile.dev&labels=%7B%22a%22%3A%22b%22%7D&t=app%3A1&version=1",
    ) else {
        panic!()
    };
    assert_eq!(
        (build.dockerfile.as_deref(), build.version.as_deref()),
        (Some("Dockerfile.dev"), Some("1"))
    );
    assert_eq!(build.tags, ["app:1"]);
    assert_eq!(build.labels.get("a").map(String::as_str), Some("b"));
    let Route::Commit(commit) = routed("POST", "/commit?container=web&repo=snap&tag=v1") else {
        panic!()
    };
    assert_eq!(
        (
            commit.container.as_str(),
            commit.repo.as_deref(),
            commit.tag.as_deref()
        ),
        ("web", Some("snap"), Some("v1"))
    );
    let Route::ImageInspect { name, params } = routed(
        "GET",
        "/images/ghcr.io/org/app:1.2/json?manifests=1&platform=%7B%22os%22%3A%22linux%22%7D",
    ) else {
        panic!()
    };
    assert_eq!(name, "ghcr.io/org/app:1.2");
    assert_eq!(
        (params.manifests, params.platform.as_deref()),
        (true, Some(r#"{"os":"linux"}"#))
    );
    let Route::ImageTag { name, params } = routed(
        "POST",
        "/images/alpine:3.20/tag?repo=localhost%3A5000%2Fapp&tag=1",
    ) else {
        panic!()
    };
    assert_eq!(
        (name.as_str(), params.repo.as_deref(), params.tag.as_deref()),
        ("alpine:3.20", Some("localhost:5000/app"), Some("1"))
    );
    let Route::ImagePrune(filters) = routed(
        "POST",
        "/images/prune?filters=%7B%22dangling%22%3A%5B%22true%22%5D%7D",
    ) else {
        panic!()
    };
    assert_eq!(filters.get("dangling"), ["true"]);
    let Route::ImageList(list) = routed("GET", "/images/json?manifests=1") else {
        panic!()
    };
    assert!(list.manifests && !list.all);
    let Route::ImageLoad(load) = routed("POST", "/images/load?quiet=1") else {
        panic!()
    };
    assert!(load.quiet);
}

#[test]
fn legacy_filters_and_booleans_on_real_routes() {
    // {"label":{"a=b":true}}, the map-of-maps form.
    let legacy = "filters=%7B%22label%22%3A%7B%22a%3Db%22%3Atrue%7D%7D";
    for target in ["/containers/json", "/events", "/networks", "/volumes"] {
        let filters = match routed("GET", &format!("{target}?{legacy}")) {
            Route::ContainerList(p) => p.filters,
            Route::Events(p) => p.filters,
            Route::NetworkList(f) | Route::VolumeList(f) => f,
            other => panic!("{other:?}"),
        };
        assert_eq!(filters.get("label"), ["a=b"], "{target}");
    }
    for (value, expected) in [
        ("1", true),
        ("true", true),
        ("True", true),
        ("0", false),
        ("false", false),
        ("", false),
    ] {
        let Route::ContainerList(p) = routed("GET", &format!("/containers/json?all={value}"))
        else {
            panic!()
        };
        assert_eq!(p.all, expected, "all={value}");
    }
}

#[test]
fn build_prune_parameters_have_their_values() {
    // `docker builder prune -a --filter until=24h --keep-storage 1gb` (API 1.47), and `reserved-space` (1.48 on).
    let Route::BuildPrune(prune) = routed(
        "POST",
        "/v1.47/build/prune?all=1&filters=%7B%22until%22%3A%7B%2224h%22%3Atrue%7D%7D&keep-storage=1000000000",
    ) else {
        panic!()
    };
    assert!(prune.all);
    assert_eq!(prune.filters.get("until"), ["24h"]);
    assert_eq!(prune.keep_storage, Some(1_000_000_000));
    let Route::BuildPrune(prune) = routed(
        "POST",
        "/v1.51/build/prune?reserved-space=5&max-used-space=7",
    ) else {
        panic!()
    };
    assert!(!prune.all && prune.filters.get("until").is_empty());
    assert_eq!(
        (prune.keep_storage, prune.max_used_space),
        (Some(5), Some(7))
    );
    let Route::Build(_) = routed("POST", "/build") else {
        panic!("/build is still the build")
    };
}
