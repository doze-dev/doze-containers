use super::*;

fn ok(method: &str, target: &str) -> Request {
    route(method, target).unwrap_or_else(|e| panic!("{method} {target}: {e:?}"))
}

#[test]
fn version_prefix() {
    let r = ok("GET", "/v1.54/containers/json?all=1");
    assert_eq!(r.version, Some(ApiVersion::new(1, 54)));
    assert_eq!(r.info.endpoint, Endpoint::ContainerList);
    for target in ["/grpc", "/session"] {
        assert_eq!(ok("POST", target).version, None);
    }
    assert_eq!(ok("HEAD", "/_ping").version, None);
    assert_eq!(ok("HEAD", "/_ping").route, Route::Ping { head: true });
    assert_eq!(
        ok("GET", "/v1.24/_ping").version,
        Some(ApiVersion::new(1, 24))
    );
    // A volume or network may be called v1; only a leading /v<digit> segment is a version.
    assert_eq!(
        ok("GET", "/volumes/v1").route,
        Route::VolumeInspect { name: "v1".into() }
    );
    for bad in ["/v1/info", "/v1.x/info", "/v1.54", "/v1.54.1/info"] {
        assert_eq!(
            route("GET", bad).unwrap_err(),
            RouteError::NotFound,
            "{bad}"
        );
    }
}

#[test]
fn image_names_keep_slashes_tags_and_digests() {
    let name = |target: &str| match ok("GET", target).route {
        Route::ImageInspect { name, .. } => name,
        other => panic!("{other:?}"),
    };
    assert_eq!(name("/v1.54/images/alpine/json"), "alpine");
    assert_eq!(
        name("/images/ghcr.io/org/app:1.2/json"),
        "ghcr.io/org/app:1.2"
    );
    assert_eq!(
        name("/images/localhost:5000/a/b/c/json"),
        "localhost:5000/a/b/c"
    );
    assert_eq!(
        name("/images/ghcr.io%2Forg%2Fapp%3A1.2/json"),
        "ghcr.io/org/app:1.2"
    );
    assert_eq!(name("/images/app@sha256:abcd/json"), "app@sha256:abcd");
    assert_eq!(name("/images/json/json"), "json");
}

#[test]
fn image_actions_keep_slashes_too() {
    assert!(matches!(
        ok("POST", "/images/ghcr.io/org/app/push?tag=1.2").route,
        Route::ImagePush { name, params } if name == "ghcr.io/org/app" && params.tag.as_deref() == Some("1.2")
    ));
    assert!(matches!(
        ok("POST", "/images/a/b/tag?repo=c%2Fd&tag=e").route,
        Route::ImageTag { name, params } if name == "a/b" && params.repo.as_deref() == Some("c/d")
    ));
    assert!(
        matches!(ok("GET", "/images/a/b:1/history").route, Route::ImageHistory { name, .. } if name == "a/b:1")
    );
    assert!(
        matches!(ok("DELETE", "/images/a/b:1?force=1").route, Route::ImageRemove { name, params } if name == "a/b:1" && params.force)
    );
    assert!(matches!(ok("GET", "/images/a/b/get").route, Route::ImageGet(p) if p.names == ["a/b"]));
    assert!(
        matches!(ok("GET", "/images/get?names=a&names=b").route, Route::ImageGet(p) if p.names == ["a", "b"])
    );
}

#[test]
fn unknown_paths_and_wrong_methods() {
    for target in [
        "/",
        "",
        "/nope",
        "/containers",
        "/containers/",
        "/images/",
        "/exec/abc",
        "relative",
        "/v1.54/",
    ] {
        assert_eq!(
            route("GET", target).unwrap_err(),
            RouteError::NotFound,
            "{target}"
        );
    }
    assert_eq!(
        route("GET", "/containers/create").unwrap_err(),
        RouteError::MethodNotAllowed {
            allowed: vec![Method::Post, Method::Delete]
        }
    );
    assert_eq!(
        route("PATCH", "/info").unwrap_err(),
        RouteError::MethodNotAllowed {
            allowed: vec![Method::Get]
        }
    );
    assert_eq!(
        route("get", "/info").unwrap_err(),
        RouteError::MethodNotAllowed {
            allowed: vec![Method::Get]
        }
    );
    let allowed = match route("DELETE", "/_ping").unwrap_err() {
        RouteError::MethodNotAllowed { allowed } => allowed,
        other => panic!("{other:?}"),
    };
    assert_eq!(allowed, [Method::Get, Method::Head]);
    // Both become Docker's one answer.
    assert_eq!(
        ApiError::from(RouteError::NotFound),
        ApiError::page_not_found()
    );
    assert_eq!(
        ApiError::from(route("PUT", "/info").unwrap_err()).status(),
        404
    );
}

#[test]
fn bad_parameters_are_400() {
    for target in [
        "/containers/json?filters=nope",
        "/containers/json?limit=x",
        "/containers/a%zz/json",
        "/containers/json?all=%f",
        "/events?filters=%5B%5D",
    ] {
        match route("GET", target).unwrap_err() {
            RouteError::Bad(e) => assert_eq!(e.status(), 400, "{target}"),
            other => panic!("{target}: {other:?}"),
        }
    }
    let long = format!("/info?x={}", "a".repeat(MAX_TARGET_BYTES));
    assert!(matches!(
        route("GET", &long).unwrap_err(),
        RouteError::Bad(_)
    ));
}

#[test]
fn table_is_consistent() {
    assert_eq!(ENDPOINTS.iter().filter(|e| e.captured).count(), 54);
    for (i, a) in ENDPOINTS.iter().enumerate() {
        assert_eq!(EndpointInfo::of(a.endpoint).unwrap().pattern, a.pattern);
        assert!(a.pattern.starts_with('/'));
        assert_eq!(
            a.hijack.is_some(),
            matches!(
                a.endpoint,
                Endpoint::ContainerAttach
                    | Endpoint::ExecStart
                    | Endpoint::Grpc
                    | Endpoint::Session
            )
        );
        if a.hijack.is_some() {
            assert!(a.streams && !a.asleep, "{}", a.pattern);
        }
        for b in &ENDPOINTS[i + 1..] {
            assert_ne!(a.endpoint, b.endpoint);
            assert!(
                a.method != b.method || a.pattern != b.pattern,
                "{}",
                a.pattern
            );
        }
        // Each row routes its own pattern, with a plain word for the parameter.
        let target = a.pattern.replace("{id}", "abc").replace("{name}", "abc");
        let target = if a.pattern.ends_with("/archive") {
            format!("{target}?path=/x")
        } else {
            target
        };
        assert_eq!(
            ok(a.method.as_str(), &target).info.endpoint,
            a.endpoint,
            "{target}"
        );
    }
}

#[test]
fn asleep_set_is_the_one_in_s2() {
    let mut asleep: Vec<&str> = ENDPOINTS
        .iter()
        .filter(|e| e.asleep && e.captured)
        .map(|e| e.pattern)
        .collect();
    asleep.sort_unstable();
    assert_eq!(
        asleep,
        [
            "/_ping",
            "/containers/json",
            "/containers/{id}/json",
            "/events",
            "/images/json",
            "/images/{name}/history",
            "/images/{name}/json",
            "/info",
            "/networks",
            "/networks/{id}",
            "/version",
            "/volumes",
            "/volumes/{name}",
        ]
    );
    assert_eq!(
        EndpointInfo::of(Endpoint::Grpc).unwrap().hijack,
        Some(Upgrade::H2c)
    );
    assert_eq!(
        EndpointInfo::of(Endpoint::ContainerAttach)
            .unwrap()
            .hijack
            .unwrap()
            .token(),
        "tcp"
    );
}
