//! Variables and other projects: interpolation, `include`, configs and secrets.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;

use std::collections::BTreeMap;
use std::time::Duration;

use common::{map, try_load};
use doze_compose::{ByteSize, ErrorKind, MountKind, Project, WarningKind, container_environment};

fn mounts(project: &Project, service: &str) -> Vec<String> {
    project.services[service]
        .volumes
        .iter()
        .map(|m| {
            let mode = if m.read_only { ":ro" } else { "" };
            format!("{}:{}{mode}", m.source.as_deref().unwrap_or(""), m.target)
        })
        .collect()
}

#[test]
fn interpolation_from_the_project_environment() {
    let env = map(&[
        ("TAG", "2.0"),
        ("DB_PASSWORD", "s3cret"),
        ("USER_NAME", "ada"),
        ("DEBUG", "1"),
        ("FALLBACK_URL", "http://fallback"),
        ("REPLICAS", "3"),
        ("PASSTHROUGH", "from-host"),
        ("METRICS_BIND", ""),
    ]);
    let loaded = try_load(
        &[include_str!("corpus/interpolation.yaml")],
        &env,
        &BTreeMap::new(),
    )
    .unwrap();
    let p = &loaded.project;
    assert_eq!(p.name, "demo");
    let app = &p.services["app"];
    assert_eq!(app.image.as_deref(), Some("docker.io/acme/app:2.0"));
    assert_eq!(app.container_name.as_deref(), Some("demo-app"));
    assert_eq!(p.container_name(app, 1), "demo-app");
    assert_eq!(app.ports[0].published.as_deref(), Some("8000"));
    // `${VAR-default}` keeps a value that is set but empty: the bind address is empty, so there is none.
    assert_eq!(
        (
            app.ports[1].host_ip.as_deref(),
            app.ports[1].published.as_deref()
        ),
        (None, Some("9090"))
    );
    assert_eq!(app.environment["DB_PASSWORD"].as_deref(), Some("s3cret"));
    assert_eq!(
        app.environment["GREETING"].as_deref(),
        Some("hello ada, that costs $5")
    );
    assert_eq!(app.environment["OPTIONAL"].as_deref(), Some(""));
    assert_eq!(app.environment["WITH_ALT"].as_deref(), Some("--verbose"));
    assert_eq!(
        app.environment["NESTED"].as_deref(),
        Some("http://fallback")
    );
    assert_eq!(app.environment["PASSTHROUGH"], None);
    assert_eq!(
        app.command.as_deref().unwrap(),
        ["sh", "-c", "echo \"$HOSTNAME\" && exec app --replicas=3"]
    );
}

#[test]
fn interpolated_values_that_are_not_strings() {
    let env = map(&[
        ("TAG", "2.0"),
        ("DB_PASSWORD", "s3cret"),
        ("REPLICAS", "3"),
        ("PASSTHROUGH", "from-host"),
        ("USER_NAME", "ada"),
    ]);
    let text = include_str!("corpus/interpolation.yaml");
    let loaded = try_load(&[text], &env, &BTreeMap::new()).unwrap();
    let app = &loaded.project.services["app"];
    // Values that are not strings in the model are read from the interpolated text.
    let worker = &loaded.project.services["worker"];
    assert_eq!(worker.deploy.as_ref().unwrap().replicas, Some(3));
    assert_eq!(app.mem_limit, Some(ByteSize(256 << 20)));
    assert_eq!(app.read_only, Some(false));
    let check = app.healthcheck.as_ref().unwrap();
    assert_eq!(check.test, ["CMD-SHELL", "test -n \"${HOME}\""]);
    assert_eq!(check.interval, Some(Duration::from_secs(15)));
    assert_eq!(app.volumes[0].source.as_deref(), Some("/proj/data"));
    // The one variable that is not set is reported, with where it was used.
    let unset: Vec<_> = loaded
        .warnings
        .iter()
        .filter_map(|w| match &w.kind {
            WarningKind::UnsetVariable(name) => Some((name.as_str(), w.path.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(unset, [("NOT_SET", "services.app.environment.OPTIONAL")]);
    // A bare name in `environment` takes the project environment's value when the container is made.
    let got = container_environment(app, &env, &BTreeMap::new()).unwrap();
    assert_eq!(got["PASSTHROUGH"], "from-host");
}

#[test]
fn a_missing_required_variable_is_an_error_at_its_path() {
    let e = try_load(
        &[include_str!("corpus/interpolation.yaml")],
        &map(&[("TAG", "1")]),
        &BTreeMap::new(),
    )
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Interpolation);
    assert_eq!(e.path, "services.app.environment.DB_PASSWORD");
    assert_eq!(e.file, "/proj/compose.yaml");
    assert!(e.message.contains("set DB_PASSWORD in .env"), "{e}");
    assert_eq!(e.line, Some(10));
}

#[test]
fn the_project_name_can_come_from_a_variable_or_from_outside() {
    let text = include_str!("corpus/interpolation.yaml");
    let base = [("TAG", "1"), ("DB_PASSWORD", "x"), ("REPLICAS", "1")];
    let mut env = map(&base);
    env.insert("STACK_NAME".to_owned(), "My Stack".to_owned());
    let loaded = try_load(&[text], &env, &BTreeMap::new()).unwrap();
    assert_eq!(loaded.project.name, "mystack");
    assert_eq!(
        loaded.project.services["app"].container_name.as_deref(),
        Some("mystack-app")
    );
    env.insert("COMPOSE_PROJECT_NAME".to_owned(), "from-env".to_owned());
    assert_eq!(
        try_load(&[text], &env, &BTreeMap::new())
            .unwrap()
            .project
            .name,
        "from-env"
    );
    env.insert("COMPOSE_PROJECT_NAME".to_owned(), "Not Valid".to_owned());
    assert_eq!(
        try_load(&[text], &env, &BTreeMap::new()).unwrap_err().kind,
        ErrorKind::ProjectName
    );
}

#[test]
fn include_loads_other_projects_on_their_own_terms() {
    let files = map(&[
        (
            "/proj/infra/compose.yaml",
            include_str!("corpus/include_infra.yaml"),
        ),
        ("/proj/infra/.env", "PG_TAG=15\nPROM_TAG=ignored-here\n"),
        (
            "/proj/monitoring/compose.yaml",
            include_str!("corpus/include_monitoring.yaml"),
        ),
        (
            "/proj/monitoring/compose.local.yaml",
            include_str!("corpus/include_monitoring_local.yaml"),
        ),
        ("/proj/monitoring/dev.env", "PROM_TAG=v2.53\n"),
    ]);
    let loaded = try_load(
        &[include_str!("corpus/include_main.yaml")],
        &BTreeMap::new(),
        &files,
    )
    .unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let p = &loaded.project;
    assert_eq!(
        p.services.keys().collect::<Vec<_>>(),
        ["app", "db", "prometheus"]
    );
    // The included project's own .env and directory apply to it.
    let db = &p.services["db"];
    assert_eq!(db.image.as_deref(), Some("postgres:15"));
    assert_eq!(
        mounts(p, "db"),
        [
            "/proj/infra/initdb:/docker-entrypoint-initdb.d",
            "dbdata:/var/lib/postgresql/data"
        ]
    );
    assert_eq!(db.volumes[0].kind, MountKind::Bind);
    let build = db.build.as_ref().unwrap();
    assert_eq!(
        (build.context.as_str(), build.dockerfile.as_deref()),
        ("/proj/infra", Some("Dockerfile.pg"))
    );
    // Where both define a service, the including file's definition is merged over the included one.
    assert_eq!(
        db.environment["POSTGRES_PASSWORD"].as_deref(),
        Some("overridden-by-the-including-file")
    );
    // Two files of one include merge like override files, with the named env file and directory.
    let prometheus = &p.services["prometheus"];
    assert_eq!(prometheus.image.as_deref(), Some("prom/prometheus:v2.53"));
    assert_eq!(
        mounts(p, "prometheus"),
        ["/proj/monitoring/prometheus.yml:/etc/prometheus/prometheus.yml:ro"]
    );
    assert_eq!(prometheus.ports[0].target, 9090);
    assert_eq!(
        prometheus.networks.keys().collect::<Vec<_>>(),
        ["monitoring"]
    );
    assert_eq!(mounts(p, "app"), ["/proj/app:/app"]);
    assert_eq!(p.volume_name("dbdata"), Some("proj_dbdata"));
    assert_eq!(p.network_name("monitoring"), Some("proj_monitoring"));
    assert_eq!(p.start_order().unwrap(), ["db", "prometheus", "app"]);
}

#[test]
fn include_errors() {
    let none = BTreeMap::new();
    let e = try_load(&["include: [missing.yaml]\nservices: {}\n"], &none, &none).unwrap_err();
    assert_eq!((e.kind, e.path.as_str()), (ErrorKind::File, "include[0]"));
    let files = map(&[("/proj/a.yaml", "include: [compose.yaml]\n")]);
    let e = try_load(&["include: [a.yaml]\n"], &none, &files).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Reference);
    assert!(
        e.message
            .contains("/proj/compose.yaml -> /proj/a.yaml -> /proj/compose.yaml"),
        "{e}"
    );
    let e = try_load(&["include: {path: a.yaml}\n"], &none, &none).unwrap_err();
    assert_eq!((e.kind, e.path.as_str()), (ErrorKind::Shape, "include"));
}

#[test]
fn configs_and_secrets_inline_from_files_and_from_the_environment() {
    let env = map(&[("HOME", "/home/dev"), ("API_TOKEN", "t0ken")]);
    let loaded = try_load(
        &[include_str!("corpus/configs_secrets.yaml")],
        &env,
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let p = &loaded.project;
    assert_eq!(
        p.configs["nginx_conf"].file.as_deref(),
        Some("/proj/nginx/nginx.conf")
    );
    assert_eq!(p.configs["nginx_conf"].name, "proj_nginx_conf");
    assert_eq!(
        p.configs["site"].content.as_deref(),
        Some("server {\n  listen 8080;\n}\n")
    );
    assert_eq!(p.configs["motd"].environment.as_deref(), Some("MOTD"));
    assert!(p.configs["shared"].external);
    assert_eq!(p.configs["shared"].name, "org-shared-config");
    assert_eq!(
        p.secrets["tls_key"].file.as_deref(),
        Some("/home/dev/certs/dev.key")
    );
    assert_eq!(
        p.secrets["api_token"].environment.as_deref(),
        Some("API_TOKEN")
    );
    assert_eq!(
        p.secrets["npm_token"].file.as_deref(),
        Some("/run/user/1000/npm_token")
    );
    assert_eq!(
        (
            p.secrets["vault_cert"].external,
            p.secrets["vault_cert"].name.as_str()
        ),
        (true, "vault_cert")
    );
}

#[test]
fn references_to_configs_and_secrets() {
    let env = map(&[("HOME", "/home/dev"), ("API_TOKEN", "t0ken")]);
    let text = include_str!("corpus/configs_secrets.yaml");
    let loaded = try_load(&[text], &env, &BTreeMap::new()).unwrap();
    let p = &loaded.project;
    let proxy = &p.services["proxy"];
    assert_eq!(
        (
            proxy.configs[0].source.as_str(),
            proxy.configs[0].target.as_deref()
        ),
        ("nginx_conf", None)
    );
    let site = &proxy.configs[1];
    assert_eq!(site.target.as_deref(), Some("/etc/nginx/conf.d/site.conf"));
    assert_eq!(site.mode, Some(0o440));
    assert_eq!(
        (site.uid.as_deref(), site.gid.as_deref()),
        (Some("101"), Some("101"))
    );
    assert_eq!(
        proxy.secrets[0].target.as_deref(),
        Some("/run/secrets/tls_key")
    );
    assert_eq!(
        (proxy.secrets[1].target.as_deref(), proxy.secrets[1].mode),
        (Some("token"), Some(0o400))
    );
    assert_eq!(
        proxy.secrets[2].target.as_deref(),
        Some("/run/secrets/vault_cert")
    );
    let build = proxy.build.as_ref().unwrap();
    assert_eq!(build.secrets[0].source, "npm_token");
    assert_eq!(build.secrets[1].target.as_deref(), Some("API_TOKEN"));
}

#[test]
fn a_reference_to_a_secret_or_config_that_is_not_defined() {
    let none = BTreeMap::new();
    let e = try_load(
        &["services: {a: {image: x, secrets: [nope]}}"],
        &none,
        &none,
    )
    .unwrap_err();
    assert_eq!(
        (e.kind, e.path.as_str()),
        (ErrorKind::Reference, "services.a.secrets[0]")
    );
    let e = try_load(
        &["services: {a: {image: x, configs: [{source: nope}]}}"],
        &none,
        &none,
    )
    .unwrap_err();
    assert_eq!(e.path, "services.a.configs[0]");
    let e = try_load(
        &["services: {a: {image: x}}\nsecrets: {s: {file: a, content: b}}"],
        &none,
        &none,
    )
    .unwrap_err();
    assert_eq!((e.kind, e.path.as_str()), (ErrorKind::Value, "secrets.s"));
}
