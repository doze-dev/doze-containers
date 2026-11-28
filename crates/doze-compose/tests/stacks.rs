//! Whole projects in the shapes real ones have, each checked against the model it must resolve to.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;

use std::time::Duration;

use std::collections::BTreeMap;

use common::{map, simple, strings, try_load};
use doze_compose::{
    ByteSize, Condition, DeviceCount, ErrorKind, Loaded, MountKind, Project, WarningKind,
    container_environment,
};

type Texts = BTreeMap<String, String>;

/// The web stack, with the environment and the files it was loaded with.
fn webstack() -> (Loaded, Texts, Texts) {
    let files = map(&[(
        "/proj/.env.app",
        "SECRET_KEY_BASE=abc\nRAILS_ENV=test\nAPP_HOST=${HOST_NAME}\n",
    )]);
    let env = map(&[("HOST_NAME", "dev.local")]);
    let loaded = try_load(&[include_str!("corpus/webstack.yaml")], &env, &files).unwrap();
    (loaded, env, files)
}

#[test]
fn a_web_application_with_a_database_a_cache_and_a_worker() {
    let (loaded, _, _) = webstack();
    let p = &loaded.project;
    assert_eq!(p.name, "shop");
    assert_eq!(
        p.services.keys().collect::<Vec<_>>(),
        ["cache", "db", "web", "worker"]
    );
    assert!(
        loaded
            .warnings
            .iter()
            .any(|w| w.kind == WarningKind::ObsoleteVersion)
    );
    assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
    assert!(p.extensions.contains_key("x-app"));

    let web = &p.services["web"];
    assert_eq!(web.image.as_deref(), Some("ghcr.io/acme/shop:dev"));
    let build = web.build.as_ref().unwrap();
    assert_eq!(build.context, "/proj");
    assert_eq!(build.dockerfile.as_deref(), Some("docker/Dockerfile"));
    assert_eq!(build.target.as_deref(), Some("runtime"));
    assert_eq!(build.args["RUBY_VERSION"].as_deref(), Some("3.3"));
    // A build argument with no value comes from the project environment, or is left out.
    assert!(!build.args.contains_key("GIT_SHA"));
    assert_eq!(build.cache_from, ["ghcr.io/acme/shop:cache"]);
    assert_eq!(
        web.command.as_deref().unwrap(),
        [
            "bundle", "exec", "rails", "server", "-b", "0.0.0.0", "-p", "3000"
        ]
    );
    assert_eq!(web.restart.as_deref(), Some("unless-stopped"));
    assert_eq!((web.stdin_open, web.tty), (Some(true), Some(true)));
    assert_eq!(
        web.labels["traefik.http.routers.shop.rule"],
        "Host(`shop.localhost`)"
    );
    assert_eq!(web.ports.len(), 1);
    assert_eq!(
        (web.ports[0].published.as_deref(), web.ports[0].target),
        (Some("3000"), 3000)
    );
}

#[test]
fn the_web_service_mounts_and_dependencies() {
    let (loaded, _, _) = webstack();
    let p = &loaded.project;
    let web = &p.services["web"];
    let mounts: Vec<_> = web
        .volumes
        .iter()
        .map(|m| (m.kind, m.source.as_deref().unwrap(), m.target.as_str()))
        .collect();
    assert_eq!(
        mounts,
        [
            (MountKind::Bind, "/proj", "/app"),
            (MountKind::Volume, "bundle", "/usr/local/bundle"),
            (MountKind::Bind, "/proj/tmp/pids", "/app/tmp/pids"),
        ]
    );
    assert_eq!(web.volumes[0].consistency.as_deref(), Some("cached"));
    assert_eq!(web.depends_on["db"].condition, Condition::ServiceHealthy);
    assert_eq!(web.depends_on["cache"].condition, Condition::ServiceStarted);
    assert_eq!(web.networks.keys().collect::<Vec<_>>(), ["default"]);
    assert_eq!(web.env_file[0].path, "/proj/.env.app");
}

#[test]
fn the_worker_scales_and_the_database_has_a_health_check() {
    let (loaded, _, _) = webstack();
    let p = &loaded.project;
    let worker = &p.services["worker"];
    assert_eq!(
        worker.command.as_deref().unwrap(),
        ["bundle", "exec", "sidekiq", "-C", "config/sidekiq.yml"]
    );
    assert_eq!(
        worker.environment["SIDEKIQ_CONCURRENCY"].as_deref(),
        Some("5")
    );
    assert_eq!(
        worker.environment["RAILS_ENV"].as_deref(),
        Some("development")
    );
    assert_eq!(worker.stop_grace_period, Some(Duration::from_secs(90)));
    assert_eq!(Project::replicas(worker), 2);
    assert_eq!(p.container_name(worker, 2), "shop-worker-2");

    let db = &p.services["db"];
    let check = db.healthcheck.as_ref().unwrap();
    assert_eq!(check.test, ["CMD-SHELL", "pg_isready -U shop -d shop"]);
    assert_eq!(check.interval, Some(Duration::from_secs(5)));
    assert_eq!(
        (check.retries, check.start_period),
        (Some(10), Some(Duration::from_secs(20)))
    );
    assert_eq!(db.ports[0].host_ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(db.shm_size, Some(ByteSize(256 * 1024 * 1024)));
    assert_eq!(db.volumes[1].source.as_deref(), Some("/proj/docker/initdb"));
    assert!(db.volumes[1].read_only);
}

#[test]
fn the_cache_the_names_the_order_and_the_environment() {
    let (loaded, env, files) = webstack();
    let p = &loaded.project;
    let web = &p.services["web"];
    let cache = &p.services["cache"];
    assert_eq!(
        cache.command.as_deref().unwrap(),
        ["redis-server", "--save", "60", "1", "--loglevel", "warning"]
    );
    assert_eq!(cache.expose, ["6379"]);

    assert_eq!(p.volume_name("pgdata"), Some("shop_pgdata"));
    assert_eq!(p.volume_name("redis"), Some("shop-redis-data"));
    assert_eq!(p.network_name("default"), Some("shop_default"));
    assert_eq!(p.start_order().unwrap(), ["cache", "db", "web", "worker"]);

    // `environment` wins over `env_file`; the file's values are interpolated from the project environment.
    let got = container_environment(web, &env, &files).unwrap();
    assert_eq!(got["RAILS_ENV"], "development");
    assert_eq!(got["SECRET_KEY_BASE"], "abc");
    assert_eq!(got["APP_HOST"], "dev.local");
    assert_eq!(got["REDIS_URL"], "redis://cache:6379/0");
}

#[test]
fn a_chain_of_health_checks_and_start_conditions() {
    let p = simple(include_str!("corpus/health_chain.yaml")).project;
    assert_eq!(p.name, "proj");
    let api = &p.services["api"];
    assert_eq!(
        api.depends_on["migrate"].condition,
        Condition::ServiceCompletedSuccessfully
    );
    assert_eq!(api.depends_on["db"].condition, Condition::ServiceHealthy);
    assert!(!api.depends_on["metrics"].required);
    let check = api.healthcheck.as_ref().unwrap();
    assert_eq!(
        check.test,
        [
            "CMD-SHELL",
            "curl -f http://localhost:8080/healthz || exit 1"
        ]
    );
    assert_eq!(check.start_period, Some(Duration::from_secs(60)));
    assert_eq!(check.start_interval, Some(Duration::from_millis(500)));
    assert_eq!(api.init, Some(true));
    assert!(p.services["gateway"].depends_on["api"].restart);
    assert_eq!(p.services["migrate"].restart.as_deref(), Some("no"));
    let db_check = p.services["db"].healthcheck.as_ref().unwrap();
    assert_eq!(
        db_check.test,
        ["CMD", "mysqladmin", "ping", "-h", "localhost"]
    );
    assert_eq!(db_check.interval, Some(Duration::from_secs(90)));

    // `links` and `network_mode: service:x` are dependencies too, and such a service joins no network.
    let legacy = &p.services["legacy"];
    assert!(legacy.healthcheck.as_ref().unwrap().disable);
    assert_eq!(
        legacy.depends_on.keys().collect::<Vec<_>>(),
        ["db", "gateway"]
    );
    assert!(legacy.depends_on["gateway"].restart);
    assert!(legacy.networks.is_empty());

    // `metrics` is optional and its profile is off: it stays listed, and the order passes over it.
    let selected = p.select(&[], &[]).unwrap();
    assert!(!selected.services["api"].depends_on["metrics"].required);
    assert!(!selected.services.contains_key("metrics"));
    assert_eq!(
        selected.start_order().unwrap(),
        ["db", "migrate", "api", "gateway", "legacy"]
    );
}

#[test]
fn profiles_turn_services_on_and_a_dependency_does_not() {
    let p = simple(include_str!("corpus/profiles.yaml")).project;
    let on = |profiles: &[&str], targets: &[&str]| -> Vec<String> {
        let selected = p.select(&strings(profiles), &strings(targets)).unwrap();
        selected.services.keys().cloned().collect()
    };
    assert_eq!(on(&[], &[]), ["app", "db", "reporter"]);
    assert_eq!(
        on(&["debug"], &[]),
        ["adminer", "app", "db", "mailhog", "reporter"]
    );
    assert_eq!(on(&["mail"], &[]), ["app", "db", "mailhog", "reporter"]);
    assert_eq!(on(&["*"], &[]).len(), 7);
    // Naming a service turns its own profile on, and keeps only it and what it needs.
    assert_eq!(on(&[], &["adminer"]), ["adminer", "db"]);
    assert_eq!(on(&["mail"], &["e2e"]), ["app", "db", "e2e", "mailhog"]);
    assert_eq!(on(&[], &["app"]), ["app", "db"]);

    // e2e needs mailhog, whose profiles are not on: that is an error that says how to fix it.
    let e = p.select(&[], &strings(&["e2e"])).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Reference);
    assert_eq!(e.path, "services.e2e.depends_on.mailhog");
    assert!(e.message.contains("debug, mail"), "{e}");
    assert!(
        p.select(&[], &strings(&["nope"]))
            .unwrap_err()
            .message
            .contains("no such service")
    );

    // An optional dependency that is off does not count for the order; when its profile is on it comes first.
    let plain = p.select(&[], &[]).unwrap();
    assert!(!plain.services["reporter"].depends_on["tracer"].required);
    assert_eq!(plain.disabled_services.len(), 4);
    assert_eq!(plain.start_order().unwrap(), ["db", "app", "reporter"]);
    let observed = p.select(&strings(&["observability"]), &[]).unwrap();
    assert_eq!(
        observed.start_order().unwrap(),
        ["db", "app", "tracer", "reporter"]
    );
    assert_eq!(observed.profiles, ["observability"]);
}

#[test]
fn gpu_reservations_and_resource_limits() {
    let loaded = simple(include_str!("corpus/gpu.yaml"));
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let trainer = &loaded.project.services["trainer"];
    let resources = trainer.deploy.as_ref().unwrap().resources.as_ref().unwrap();
    let limits = resources.limits.as_ref().unwrap();
    assert_eq!(limits.cpus, Some(8.0));
    assert_eq!(limits.memory, Some(ByteSize(32 << 30)));
    assert_eq!(limits.pids, Some(2048));
    let reservations = resources.reservations.as_ref().unwrap();
    assert_eq!(reservations.cpus, Some(0.5));
    assert_eq!(reservations.memory, Some(ByteSize(512 << 20)));
    let gpu = &reservations.devices[0];
    assert_eq!(gpu.driver.as_deref(), Some("nvidia"));
    assert_eq!(gpu.count, Some(DeviceCount::All));
    assert_eq!(gpu.capabilities, ["gpu"]);
}

#[test]
fn restart_policy_and_ulimits() {
    let loaded = simple(include_str!("corpus/gpu.yaml"));
    let trainer = &loaded.project.services["trainer"];
    let policy = trainer
        .deploy
        .as_ref()
        .unwrap()
        .restart_policy
        .as_ref()
        .unwrap();
    assert_eq!(policy.condition.as_deref(), Some("on-failure"));
    assert_eq!(policy.delay, Some(Duration::from_secs(5)));
    assert_eq!(
        (policy.max_attempts, policy.window),
        (Some(3), Some(Duration::from_secs(120)))
    );
    assert_eq!(
        (
            trainer.ulimits["memlock"].soft,
            trainer.ulimits["memlock"].hard
        ),
        (-1, -1)
    );
    assert_eq!(
        (
            trainer.ulimits["nofile"].soft,
            trainer.ulimits["nofile"].hard
        ),
        (65536, 1_048_576)
    );
    assert_eq!(trainer.ipc.as_deref(), Some("host"));
    assert_eq!(trainer.shm_size, Some(ByteSize(8 << 30)));
}

#[test]
fn gpus_by_id_and_keys_that_are_kept_untyped() {
    let loaded = simple(include_str!("corpus/gpu.yaml"));
    let inference = &loaded.project.services["inference"];
    let devices = &inference
        .deploy
        .as_ref()
        .unwrap()
        .resources
        .as_ref()
        .unwrap()
        .reservations
        .as_ref()
        .unwrap()
        .devices;
    assert_eq!(devices[0].device_ids, ["0", "GPU-3a23c669"]);
    assert_eq!(devices[0].count, None);
    assert_eq!(devices[0].capabilities, ["gpu", "compute"]);
    assert_eq!(devices[0].options["virtualization"], "false");
    assert_eq!(devices[1].count, Some(DeviceCount::Count(2)));
    // Keys of the specification that Doze does not act on stay in the model, untyped.
    assert_eq!(inference.other["runtime"], "nvidia");
    assert_eq!(inference.other["gpus"], "all");
    let host: Vec<_> = inference
        .devices
        .iter()
        .map(|d| (d.source.as_str(), d.target.as_str(), d.permissions.as_str()))
        .collect();
    assert_eq!(
        host,
        [
            ("/dev/dri", "/dev/dri", "rwm"),
            ("/dev/ttyUSB0", "/dev/ttyUSB0", "rw"),
            ("/dev/fuse", "/dev/fuse", "rwm")
        ]
    );
}

#[test]
fn count_and_device_ids_together_are_refused() {
    let text = "services: {a: {image: x, deploy: {resources: {reservations: {devices: [{count: 1, device_ids: ['0'], capabilities: [gpu]}]}}}}}";
    let e = common::try_simple(text).unwrap_err();
    assert_eq!(
        e.path,
        "services.a.deploy.resources.reservations.devices[0]"
    );
}
