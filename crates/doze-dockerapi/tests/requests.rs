//! Create-style requests in the shapes the S2 capture saw each client send, and Docker's tolerance for odd input.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use doze_dockerapi::body::*;
use doze_dockerapi::parse::{
    BindSource, MountKind, RestartPolicyKind, parse_bind, parse_exposed_ports, parse_port_bindings,
    parse_restart_policy, validate_healthcheck, validate_mount,
};

/// The fields the matrix lists for the Docker CLI, in one request.
const DOCKER_CLI: &str = r#"{
  "Hostname":"","Domainname":"","User":"1000:1000","AttachStdin":true,"AttachStdout":true,"AttachStderr":true,
  "ExposedPorts":{"80/tcp":{}},"Tty":true,"OpenStdin":true,"StdinOnce":true,
  "Env":["A=1","B"],"Cmd":["sh","-c","sleep 1"],
  "Healthcheck":{"Test":["CMD-SHELL","true"],"Interval":1000000000,"Timeout":500000000,"Retries":3},
  "Image":"alpine:3.20","Volumes":{},"WorkingDir":"","Entrypoint":null,"OnBuild":null,
  "Labels":{"doze.s2":"1"},
  "HostConfig":{
    "Binds":["doze-s2-vol:/data"],"ContainerIDFile":"",
    "LogConfig":{"Type":"","Config":{}},"NetworkMode":"bridge",
    "PortBindings":{"80/tcp":[{"HostIp":"","HostPort":"8080"}]},
    "RestartPolicy":{"Name":"on-failure","MaximumRetryCount":2},
    "AutoRemove":false,"VolumeDriver":"","VolumesFrom":null,"ConsoleSize":[40,120],
    "CapAdd":null,"CapDrop":["ALL"],"CgroupnsMode":"","Dns":[],"DnsOptions":[],"DnsSearch":[],"ExtraHosts":null,
    "GroupAdd":null,"IpcMode":"","Cgroup":"","Links":null,"OomScoreAdj":0,"PidMode":"",
    "Privileged":true,"PublishAllPorts":false,"ReadonlyRootfs":true,
    "SecurityOpt":["no-new-privileges"],"Tmpfs":{"/tmp":"rw,noexec"},"UTSMode":"","UsernsMode":"","ShmSize":0,
    "Isolation":"","CpuShares":0,"Memory":268435456,"NanoCpus":1500000000,"CgroupParent":"",
    "BlkioWeight":0,"BlkioWeightDevice":[],"BlkioDeviceReadBps":[],"BlkioDeviceWriteBps":[],
    "BlkioDeviceReadIOps":[],"BlkioDeviceWriteIOps":[],"CpuPeriod":0,"CpuQuota":0,
    "CpuRealtimePeriod":0,"CpuRealtimeRuntime":0,"CpusetCpus":"","CpusetMems":"","Devices":[],
    "DeviceCgroupRules":null,"DeviceRequests":null,"MemoryReservation":0,"MemorySwap":0,
    "MemorySwappiness":-1,"OomKillDisable":false,"PidsLimit":0,"Ulimits":[],
    "CpuCount":0,"CpuPercent":0,"IOMaximumIOps":0,"IOMaximumBandwidth":0,
    "MaskedPaths":null,"ReadonlyPaths":null,"Init":true
  },
  "NetworkingConfig":{"EndpointsConfig":{}}
}"#;

#[test]
fn docker_cli_create() {
    let r: ContainerCreateRequest = parse_body(DOCKER_CLI.as_bytes()).unwrap();
    let c = &r.config;
    assert_eq!(
        (c.image.as_str(), c.user.as_str()),
        ("alpine:3.20", "1000:1000")
    );
    assert!(
        c.tty
            && c.open_stdin
            && c.stdin_once
            && c.attach_stdin
            && c.attach_stdout
            && c.attach_stderr
    );
    assert_eq!(c.cmd.as_ref().unwrap().0, ["sh", "-c", "sleep 1"]);
    assert_eq!(c.entrypoint, None);
    assert_eq!(c.env, ["A=1", "B"]);
    assert_eq!(c.labels.get("doze.s2").map(String::as_str), Some("1"));
    assert_eq!(parse_exposed_ports(&c.exposed_ports).unwrap().len(), 1);
    let health = c.healthcheck.as_ref().unwrap();
    validate_healthcheck(health).unwrap();
    assert_eq!(
        (health.interval, health.timeout, health.retries),
        (1_000_000_000, 500_000_000, 3)
    );
}

#[test]
fn docker_cli_create_host_config() {
    let r: ContainerCreateRequest = parse_body(DOCKER_CLI.as_bytes()).unwrap();
    let h = &r.host_config;
    assert_eq!(h.network_mode, "bridge");
    assert_eq!(h.console_size, [40, 120]);
    assert_eq!(
        (h.memory, h.nano_cpus, h.memory_swappiness),
        (268_435_456, 1_500_000_000, Some(-1))
    );
    assert_eq!(h.cap_drop, ["ALL"]);
    assert!(h.cap_add.is_empty() && h.extra_hosts.is_empty() && h.device_requests.is_empty());
    assert!(h.readonly_rootfs && h.privileged && !h.auto_remove);
    assert_eq!(h.security_opt, ["no-new-privileges"]);
    assert_eq!(h.tmpfs.get("/tmp").map(String::as_str), Some("rw,noexec"));
    assert_eq!(h.init, Some(true));
    assert_eq!(
        (h.masked_paths.as_ref(), h.oom_kill_disable),
        (None, Some(false))
    );
    assert_eq!(
        parse_restart_policy(&h.restart_policy.name, h.restart_policy.maximum_retry_count).unwrap(),
        RestartPolicyKind::OnFailure { max_retries: 2 }
    );
    assert_eq!(parse_port_bindings(&h.port_bindings).unwrap().len(), 1);
    assert_eq!(
        parse_bind(&h.binds[0]).unwrap().source,
        BindSource::Volume("doze-s2-vol".into())
    );
    assert!(r.networking_config.endpoints_config.is_empty());
}

#[test]
fn compose_create() {
    let body = r#"{"AttachStdout":true,"AttachStderr":true,"Image":"redis:7",
      "Labels":{"com.docker.compose.project":"doze-s2c","com.docker.compose.service":"cache","com.docker.compose.oneoff":"False"},
      "Healthcheck":{"Test":["CMD","redis-cli","ping"],"Interval":2000000000,"Retries":5},
      "Env":["X=1"],"ExposedPorts":{"6379/tcp":{}},"Cmd":["redis-server"],
      "HostConfig":{"LogConfig":{"Type":"json-file"},"NetworkMode":"doze-s2c_default","RestartPolicy":{"Name":"no"},
        "ConsoleSize":[0,0],"Binds":["doze-s2c_cachedata:/data:rw"],"Memory":134217728,
        "PortBindings":{"6379/tcp":[{"HostIp":"","HostPort":"0"}]},"AutoRemove":false,"ExtraHosts":["host.docker.internal:host-gateway"]},
      "NetworkingConfig":{"EndpointsConfig":{"doze-s2c_default":{"Aliases":["cache","doze-s2c-cache-1"],"IPAMConfig":null}}}}"#;
    let r: ContainerCreateRequest = parse_body(body.as_bytes()).unwrap();
    assert_eq!(r.config.labels.len(), 3);
    assert_eq!(r.host_config.network_mode, "doze-s2c_default");
    assert_eq!(r.host_config.log_config.r#type, "json-file");
    assert_eq!(
        r.host_config.extra_hosts,
        ["host.docker.internal:host-gateway"]
    );
    let endpoint = &r.networking_config.endpoints_config["doze-s2c_default"];
    assert_eq!(endpoint.aliases, ["cache", "doze-s2c-cache-1"]);
    assert_eq!(endpoint.ipam_config, None);
    assert_eq!(
        parse_restart_policy(&r.host_config.restart_policy.name, 0).unwrap(),
        RestartPolicyKind::No
    );
}

#[test]
fn buildx_container_driver_create() {
    let body = r#"{"Image":"moby/buildkit:buildx-stable-1","Entrypoint":["buildkitd"],"Cmd":["--allow-insecure-entitlement=network.host"],
      "HostConfig":{"LogConfig":{},"RestartPolicy":{"Name":"unless-stopped"},"ConsoleSize":[0,0],"NetworkMode":"default","AutoRemove":false,
        "DeviceRequests":[{"Driver":"","Count":-1,"DeviceIDs":null,"Capabilities":[["gpu"]],"Options":null}],
        "Privileged":true,"CgroupParent":"/docker/buildx",
        "Mounts":[{"Type":"volume","Source":"buildx_buildkit_doze-s2-builder0_state","Target":"/var/lib/buildkit"}],"Init":true}}"#;
    let r: ContainerCreateRequest = parse_body(body.as_bytes()).unwrap();
    let h = &r.host_config;
    assert_eq!(r.config.entrypoint.as_ref().unwrap().0, ["buildkitd"]);
    assert!(h.privileged);
    assert_eq!(
        (h.init, h.cgroup_parent.as_str()),
        (Some(true), "/docker/buildx")
    );
    assert_eq!(h.device_requests[0].count, -1);
    assert_eq!(h.device_requests[0].capabilities, [["gpu"]]);
    assert!(h.device_requests[0].device_ids.is_empty());
    assert_eq!(validate_mount(&h.mounts[0]).unwrap(), MountKind::Volume);
    assert_eq!(
        parse_restart_policy(&h.restart_policy.name, 0).unwrap(),
        RestartPolicyKind::UnlessStopped
    );
}

#[test]
fn python_sdk_create_with_the_socket_bind() {
    // Testcontainers' Ryuk: a bind of the client's own socket path (S2 finding 6).
    let body = r#"{"ExposedPorts":{"8080/tcp":{}},"Env":["RYUK_VERBOSE=false"],"Image":"testcontainers/ryuk:0.8.1",
      "Volumes":{"/var/run/docker.sock":{}},"Labels":{"org.testcontainers":"true"},
      "HostConfig":{"NetworkMode":"default","Binds":["/Users/me/.dz2/p.sock:/var/run/docker.sock:rw"],
        "PortBindings":{"8080/tcp":[{"HostIp":"","HostPort":""}]},"AutoRemove":true}}"#;
    let r: ContainerCreateRequest = parse_body(body.as_bytes()).unwrap();
    assert!(r.host_config.auto_remove);
    assert!(r.config.volumes.contains_key("/var/run/docker.sock"));
    let bind = parse_bind(&r.host_config.binds[0]).unwrap();
    assert_eq!(
        bind.source,
        BindSource::HostPath("/Users/me/.dz2/p.sock".into())
    );
    assert_eq!(
        (bind.target.as_str(), bind.read_only),
        ("/var/run/docker.sock", false)
    );
}

#[test]
fn tolerance() {
    // Null everywhere, a string for Cmd, unknown fields at every level.
    let body = r#"{"Image":"a","Cmd":"echo hi","Env":null,"Labels":null,"ExposedPorts":null,"Tty":null,"Future":{"x":1},
      "HostConfig":{"Binds":null,"PortBindings":null,"RestartPolicy":null,"Memory":null,"ConsoleSize":null,"Mounts":null,
        "LogConfig":null,"Sysctls":null,"Ulimits":[{"Name":"nofile","Hard":10,"Soft":5,"New":1}],"Unknown":[1,2]},
      "NetworkingConfig":null}"#;
    let r: ContainerCreateRequest = parse_body(body.as_bytes()).unwrap();
    assert_eq!(r.config.cmd.as_ref().unwrap().0, ["echo hi"]);
    assert_eq!(
        r.host_config,
        HostConfig {
            ulimits: vec![Ulimit {
                name: "nofile".into(),
                hard: 10,
                soft: 5
            }],
            ..HostConfig::default()
        }
    );
    let null_host: ContainerCreateRequest =
        parse_body(br#"{"Image":"a","HostConfig":null}"#).unwrap();
    assert_eq!(null_host.host_config, HostConfig::default());
    let empty: ContainerCreateRequest = parse_body(b"{}").unwrap();
    assert_eq!(empty, ContainerCreateRequest::default());
    // A wrong type is a 400, as it is in Docker.
    for bad in [
        r#"{"Image":1}"#,
        r#"{"HostConfig":{"Memory":"1g"}}"#,
        r#"{"Env":"A=1"}"#,
        "",
        "nope",
        "[]",
    ] {
        assert_eq!(
            parse_body::<ContainerCreateRequest>(bad.as_bytes())
                .unwrap_err()
                .status(),
            400,
            "{bad}"
        );
    }
}

#[test]
fn create_request_writes_back_flat() {
    let r: ContainerCreateRequest = parse_body(DOCKER_CLI.as_bytes()).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&to_json(&r).unwrap()).unwrap();
    assert_eq!(json["Image"], "alpine:3.20");
    assert_eq!(json["HostConfig"]["NanoCpus"], 1_500_000_000_i64);
    assert_eq!(
        json["NetworkingConfig"]["EndpointsConfig"],
        serde_json::json!({})
    );
    assert!(json.get("config").is_none() && json.get("Config").is_none());
    let again: ContainerCreateRequest = parse_body(&to_json(&r).unwrap()).unwrap();
    assert_eq!(again, r);
}

#[test]
fn the_other_requests() {
    let update: ContainerUpdateRequest =
        parse_body(br#"{"Memory":536870912,"RestartPolicy":{"Name":"always"}}"#).unwrap();
    assert_eq!(
        (update.memory, update.restart_policy.unwrap().name.as_str()),
        (536_870_912, "always")
    );
    let net: NetworkCreateRequest = parse_body(
        br#"{"Name":"doze-s2-net","Driver":"bridge","IPAM":{"Driver":"default","Config":[{"Subnet":"172.28.0.0/16","Gateway":"172.28.0.1"}]},"Labels":{"a":"b"},"CheckDuplicate":true}"#,
    )
    .unwrap();
    assert_eq!(
        (net.name.as_str(), net.driver.as_str()),
        ("doze-s2-net", "bridge")
    );
    assert_eq!(net.ipam.unwrap().config[0].subnet, "172.28.0.0/16");
    assert_eq!(net.enable_ipv4, None);
    let compose_net: NetworkCreateRequest =
        parse_body(br#"{"Name":"shop_default","Labels":{"com.docker.compose.network":"default"}}"#)
            .unwrap();
    assert_eq!(compose_net.ipam, None);
    let vol: VolumeCreateRequest =
        parse_body(br#"{"Driver":"local","Labels":{"a":"b"},"Name":"doze-s2-vol"}"#).unwrap();
    assert_eq!(
        (vol.name.as_str(), vol.driver.as_str()),
        ("doze-s2-vol", "local")
    );
    let exec: ExecCreateRequest = parse_body(
        br#"{"User":"","Privileged":false,"Tty":true,"ConsoleSize":[24,80],"AttachStdin":true,"AttachStderr":true,"AttachStdout":true,"DetachKeys":"","Env":null,"WorkingDir":"","Cmd":["sh"]}"#,
    )
    .unwrap();
    assert_eq!(
        (exec.cmd.0.as_slice(), exec.console_size, exec.tty),
        (&["sh".to_owned()][..], Some([24, 80]), true)
    );
    let start: ExecStartRequest =
        parse_body(br#"{"Detach":false,"Tty":true,"ConsoleSize":[24,80]}"#).unwrap();
    assert!(start.tty && !start.detach);
    let connect: NetworkConnectRequest =
        parse_body(br#"{"Container":"web","EndpointConfig":{"Aliases":["w"]}}"#).unwrap();
    assert_eq!(
        (
            connect.container.as_str(),
            connect.endpoint_config.unwrap().aliases
        ),
        ("web", vec!["w".to_owned()])
    );
    let disconnect: NetworkDisconnectRequest =
        parse_body(br#"{"Container":"web","Force":true}"#).unwrap();
    assert!(disconnect.force);
}
