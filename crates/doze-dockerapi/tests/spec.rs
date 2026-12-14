//! Docker's own API specification (`spec/swagger.yaml`, API 1.54) against the router: every operation in it has a row
//! of its own, and so an answer (built, answered as Docker answers outside a swarm, or refused by name); only a path
//! no operation has is `page not found`. `spec/answers.tsv`, which the compatibility page is generated from, is
//! written here from the table: `DOZE_WRITE_ANSWERS=1 cargo test -p doze-dockerapi --test spec` rewrites it.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use doze_dockerapi::route::answer::{NO_SEARCH, NOT_A_MANAGER, NOT_IN_A_SWARM};
use doze_dockerapi::route::route;
use doze_dockerapi::{Answer, ApiError, ENDPOINTS, Endpoint, EndpointInfo, Route, RouteError};

/// One operation of the specification.
struct Operation {
    method: String,
    path: String,
    id: String,
}

fn spec_file(name: &str) -> String {
    format!("{}/spec/{name}", env!("CARGO_MANIFEST_DIR"))
}

/// The operations under `paths:`, in the specification's order. The file is Moby's, whose layout is fixed: a path
/// at two spaces, a method at four, its `operationId` at six.
fn operations() -> Vec<Operation> {
    let text = std::fs::read_to_string(spec_file("swagger.yaml")).unwrap();
    let mut out: Vec<Operation> = Vec::new();
    let mut path = String::new();
    let mut inside = false;
    for line in text.lines() {
        if line == "paths:" {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        if !line.is_empty() && !line.starts_with(' ') {
            break;
        }
        if let Some(p) = line.strip_prefix("  /") {
            path = format!("/{}", p.trim_end().trim_end_matches(':'));
        } else if let Some(m) = line
            .strip_prefix("    ")
            .filter(|m| !m.starts_with(' '))
            .and_then(|m| m.trim_end().strip_suffix(':'))
            .filter(|m| ["get", "head", "post", "put", "delete", "patch", "options"].contains(m))
        {
            out.push(Operation {
                method: m.to_uppercase(),
                path: path.clone(),
                id: String::new(),
            });
        } else if let Some(id) = line.strip_prefix("      operationId: ") {
            out.last_mut().unwrap().id = id.trim().trim_matches('"').to_owned();
        }
    }
    out
}

/// Rows Docker's daemon routes that its specification does not list.
const OUTSIDE: &[(&str, &str)] = &[
    ("POST", "/grpc"),
    ("POST", "/build/cancel"),
    ("GET", "/containers/{id}/checkpoints"),
    ("POST", "/containers/{id}/checkpoints"),
];

/// A target for a pattern: a plain word for its parameter, and the query a route needs to be read at all.
fn target(pattern: &str) -> String {
    let path = pattern.replace("{id}", "abc").replace("{name}", "abc");
    let query = if pattern.ends_with("/archive") {
        "?path=/x"
    } else {
        ""
    };
    format!("/v1.54{path}{query}")
}

fn row_of(method: &str, pattern: &str) -> Option<&'static EndpointInfo> {
    ENDPOINTS
        .iter()
        .find(|r| r.method.as_str() == method && r.pattern == pattern)
}

#[test]
fn every_operation_of_the_specification_has_its_own_row() {
    let ops = operations();
    assert_eq!(ops.len(), 107, "the operations of API 1.54");
    for op in &ops {
        assert!(!op.id.is_empty(), "{} {}", op.method, op.path);
        let routed = route(&op.method, &target(&op.path))
            .unwrap_or_else(|e| panic!("{} {} ({}): {e:?}", op.method, op.path, op.id));
        assert_eq!(
            (routed.info.method.as_str(), routed.info.pattern),
            (op.method.as_str(), op.path.as_str()),
            "{} routed to another row",
            op.id
        );
    }
}

#[test]
fn every_row_is_an_operation_of_the_specification_or_named_outside_it() {
    let ops = operations();
    for row in ENDPOINTS {
        let method = row.method.as_str();
        let listed = ops
            .iter()
            .any(|o| o.method == method && o.path == row.pattern);
        let outside = OUTSIDE.contains(&(method, row.pattern));
        assert!(listed != outside, "{method} {}", row.pattern);
    }
}

#[test]
fn only_a_path_no_operation_has_is_page_not_found() {
    for (method, target) in [
        ("GET", "/v1.54/nothing/here"),
        ("GET", "/v1.54/swarms"),
        ("GET", "/v1.54/plugin"),
        ("POST", "/v1.54/distribution/x"),
        ("GET", "/debug/vars"),
    ] {
        let e = route(method, target).unwrap_err();
        assert!(
            matches!(
                e,
                RouteError::NotFound | RouteError::MethodNotAllowed { .. }
            ),
            "{method} {target}: {e:?}"
        );
        assert_eq!(ApiError::from(e), ApiError::page_not_found());
    }
}

fn unserved(method: &str, path: &str) -> ApiError {
    match route(method, &target(path)).unwrap().route {
        Route::Unserved(e) => e,
        other => panic!("{method} {path}: {other:?}"),
    }
}

#[test]
fn swarm_calls_answer_as_docker_outside_a_swarm_in_dockers_words() {
    let mut seen = 0;
    for row in ENDPOINTS {
        let Answer::NoSwarm(says) = row.answer else {
            continue;
        };
        seen += 1;
        let e = unserved(row.method.as_str(), row.pattern);
        assert_eq!(e.status(), 503, "{}", row.pattern);
        assert_eq!(e.to_string(), says);
        assert!(row.asleep, "{}: nothing is woken for it", row.pattern);
    }
    assert_eq!(seen, 29);
    // moby daemon/cluster: errNoManager, errNoSwarm; volume_routes.go putVolumesUpdate
    assert_eq!(
        unserved("GET", "/services").to_string(),
        "This node is not a swarm manager. Use \"docker swarm init\" or \"docker swarm join\" to connect this node to swarm and try again."
    );
    assert_eq!(unserved("GET", "/swarm").to_string(), NOT_A_MANAGER);
    assert_eq!(unserved("POST", "/swarm/leave").to_string(), NOT_IN_A_SWARM);
    assert_eq!(
        unserved("PUT", "/volumes/{name}"),
        ApiError::Unavailable(
            "volume update only valid for cluster volumes, but swarm is unavailable".into()
        )
    );
    // `{id}` keeps its slashes as elsewhere, and the longer pattern wins.
    let logs = route("GET", "/tasks/a/logs").unwrap();
    assert_eq!(logs.info.endpoint, Endpoint::TaskLogs);
}

#[test]
fn refusals_are_501_and_name_the_engine() {
    let mut seen = 0;
    for row in ENDPOINTS {
        let Answer::Refused(why) = row.answer else {
            continue;
        };
        seen += 1;
        let e = unserved(row.method.as_str(), row.pattern);
        assert_eq!(e.status(), 501, "{}", row.pattern);
        assert_eq!(e.to_string(), why);
        assert!(why.starts_with("Doze Containers does not "), "{why}");
        assert_eq!(
            e.body().unwrap(),
            serde_json::to_vec(&serde_json::json!({ "message": why })).unwrap()
        );
    }
    assert_eq!(seen, 16);
    assert_eq!(unserved("GET", "/images/search").to_string(), NO_SEARCH);
    for init in ["/swarm/init", "/swarm/join"] {
        assert!(unserved("POST", init).to_string().contains("swarm mode"));
    }
    // a plugin's name may have slashes, as in Docker (`{name:.*}`)
    assert!(matches!(
        route("POST", "/plugins/vieux/sshfs:latest/enable")
            .unwrap()
            .route,
        Route::Unserved(ApiError::NotImplemented(_))
    ));
}

#[test]
fn what_handlers_answer_as_docker_and_what_is_built_route_to_their_handler() {
    assert!(matches!(
        route("GET", "/v1.54/plugins?filters=%7B%7D").unwrap().route,
        Route::PluginList(_)
    ));
    assert!(matches!(
        route("GET", "/plugins?filters=nope").unwrap_err(),
        RouteError::Bad(e) if e.status() == 400
    ));
    assert_eq!(
        route("POST", "/build/cancel?id=x1").unwrap().route,
        Route::BuildCancel { id: "x1".into() }
    );
    assert_eq!(
        route("GET", "/distribution/ghcr.io/org/app:1.2/json")
            .unwrap()
            .route,
        Route::DistributionInspect {
            name: "ghcr.io/org/app:1.2".into()
        }
    );
    for row in ENDPOINTS {
        if matches!(row.answer, Answer::Built | Answer::AsDocker(_)) {
            let routed = route(row.method.as_str(), &target(row.pattern)).unwrap();
            assert!(
                !matches!(routed.route, Route::Unserved(_)),
                "{}",
                row.pattern
            );
        }
    }
}

/// `spec/answers.tsv` as the table says it should be: the specification's operations in its order, then the rows
/// outside it.
fn answers() -> String {
    let mut out = String::from(
        "# What doze-containers answers to each operation of Docker's API 1.54 (spec/swagger.yaml), then to the calls\n\
         # Docker routes outside it. Written from src/route/table.rs by tests/spec.rs; do not edit by hand:\n\
         # DOZE_WRITE_ANSWERS=1 cargo test -p doze-dockerapi --test spec\n\
         # method\tpath\toperation\tclass\tanswer\n",
    );
    let mut line = |method: &str, path: &str, id: &str| {
        let row = row_of(method, path).unwrap_or_else(|| panic!("{method} {path}: no row"));
        let says = row.answer.says().unwrap_or_default();
        out.push_str(&format!(
            "{method}\t{path}\t{id}\t{}\t{says}\n",
            row.answer.class()
        ));
    };
    for op in operations() {
        line(&op.method, &op.path, &op.id);
    }
    for (method, path) in OUTSIDE {
        line(method, path, "-");
    }
    out
}

#[test]
fn answers_tsv_is_what_the_table_says() {
    let path = spec_file("answers.tsv");
    let want = answers();
    if std::env::var_os("DOZE_WRITE_ANSWERS").is_some() {
        std::fs::write(&path, &want).unwrap();
    }
    let have = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        have == want,
        "spec/answers.tsv is out of date: DOZE_WRITE_ANSWERS=1 cargo test -p doze-dockerapi --test spec"
    );
}
