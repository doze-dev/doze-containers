//! The JSON this crate writes has Docker's field names. The lists here were typed from Docker's API, not from the structs.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use doze_dockerapi::ApiError;
use doze_dockerapi::body::*;
use serde::Serialize;
use serde_json::{Value, json};

fn value<T: Serialize>(v: &T) -> Value {
    serde_json::from_slice(&to_json(v).unwrap()).unwrap()
}

fn text<T: Serialize>(v: &T) -> String {
    String::from_utf8(to_json(v).unwrap()).unwrap()
}

/// The keys of a default value's JSON must be exactly these.
fn assert_keys<T: Serialize + Default>(expected: &[&str]) {
    let v = value(&T::default());
    let mut got: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    let mut want = expected.to_vec();
    got.sort_unstable();
    want.sort_unstable();
    assert_eq!(got, want, "{}", std::any::type_name::<T>());
}

#[rustfmt::skip]
const EXEC_INSPECT: &[&str] = &[
    "ID", "Running", "ExitCode", "ProcessConfig", "OpenStdin", "OpenStderr", "OpenStdout", "CanRemove", "ContainerID", "DetachKeys", "Pid",
];
#[rustfmt::skip]
const CONTAINER_INSPECT: &[&str] = &[
    "Id", "Created", "Path", "Args", "State", "Image", "ResolvConfPath", "HostnamePath", "HostsPath", "LogPath", "Name", "RestartCount",
    "Driver", "Platform", "MountLabel", "ProcessLabel", "AppArmorProfile", "ExecIDs", "HostConfig", "GraphDriver", "Mounts", "Config",
    "NetworkSettings",
];
#[rustfmt::skip]
const CONTAINER_STATE: &[&str] = &[
    "Status", "Running", "Paused", "Restarting", "OOMKilled", "Dead", "Pid", "ExitCode", "Error", "StartedAt", "FinishedAt",
];
#[rustfmt::skip]
const ENDPOINT_SETTINGS: &[&str] = &[
    "IPAMConfig", "Links", "Aliases", "MacAddress", "DriverOpts", "GwPriority", "NetworkID", "EndpointID", "Gateway", "IPAddress",
    "IPPrefixLen", "IPv6Gateway", "GlobalIPv6Address", "GlobalIPv6PrefixLen", "DNSNames",
];
#[rustfmt::skip]
const CONTAINER_CONFIG: &[&str] = &[
    "Hostname", "Domainname", "User", "AttachStdin", "AttachStdout", "AttachStderr", "ExposedPorts", "Tty", "OpenStdin", "StdinOnce",
    "Env", "Cmd", "Healthcheck", "ArgsEscaped", "Image", "Volumes", "WorkingDir", "Entrypoint", "NetworkDisabled", "OnBuild", "Labels",
    "StopSignal", "StopTimeout", "Shell",
];
#[rustfmt::skip]
const HOST_CONFIG: &[&str] = &[
    "Binds", "ContainerIDFile", "LogConfig", "NetworkMode", "PortBindings", "RestartPolicy", "AutoRemove", "VolumeDriver", "VolumesFrom",
    "ConsoleSize", "Annotations", "CapAdd", "CapDrop", "CgroupnsMode", "Dns", "DnsOptions", "DnsSearch", "ExtraHosts", "GroupAdd",
    "IpcMode", "Cgroup", "Links", "OomScoreAdj", "PidMode", "Privileged", "PublishAllPorts", "ReadonlyRootfs", "SecurityOpt",
    "StorageOpt", "Tmpfs", "UTSMode", "UsernsMode", "ShmSize", "Sysctls", "Runtime", "Isolation", "MaskedPaths", "ReadonlyPaths",
    "Mounts", "Init", "CpuShares", "Memory", "NanoCpus", "CgroupParent", "BlkioWeight", "BlkioWeightDevice", "BlkioDeviceReadBps",
    "BlkioDeviceWriteBps", "BlkioDeviceReadIOps", "BlkioDeviceWriteIOps", "CpuPeriod", "CpuQuota", "CpuRealtimePeriod",
    "CpuRealtimeRuntime", "CpusetCpus", "CpusetMems", "Devices", "DeviceCgroupRules", "DeviceRequests", "MemoryReservation",
    "MemorySwap", "MemorySwappiness", "OomKillDisable", "PidsLimit", "Ulimits",
];
#[rustfmt::skip]
const MOUNT: &[&str] = &[
    "Type", "Source", "Target", "ReadOnly", "Consistency", "BindOptions", "VolumeOptions", "TmpfsOptions", "ImageOptions",
];
#[rustfmt::skip]
const CONTAINER_SUMMARY: &[&str] = &[
    "Id", "Names", "Image", "ImageID", "Command", "Created", "Ports", "Labels", "State", "Status", "HostConfig", "NetworkSettings", "Mounts",
];

#[test]
fn small_container_answers_byte_for_byte() {
    let created = ContainerCreateResponse {
        id: "abc".into(),
        warnings: vec![],
    };
    assert_eq!(text(&created), r#"{"Id":"abc","Warnings":[]}"#);
    assert_eq!(text(&IdResponse { id: "e1".into() }), r#"{"Id":"e1"}"#);
    let waited = ContainerWaitResponse {
        status_code: 137,
        error: None,
    };
    assert_eq!(text(&waited), r#"{"StatusCode":137}"#);
    let error = Some(WaitExitError {
        message: "gone".into(),
    });
    let failed = ContainerWaitResponse {
        status_code: 125,
        error,
    };
    assert_eq!(
        text(&failed),
        r#"{"StatusCode":125,"Error":{"Message":"gone"}}"#
    );
    assert_eq!(
        text(&ContainerUpdateResponse::default()),
        r#"{"Warnings":[]}"#
    );
    let top = TopResponse {
        titles: vec!["PID".into()],
        processes: vec![vec!["1".into()]],
    };
    assert_eq!(text(&top), r#"{"Titles":["PID"],"Processes":[["1"]]}"#);
    let change = FilesystemChange {
        path: "/tmp/x".into(),
        kind: 1,
    };
    assert_eq!(text(&change), r#"{"Path":"/tmp/x","Kind":1}"#);
    let body = ApiError::no_such_image("x:1").body().unwrap();
    assert_eq!(body, br#"{"message":"No such image: x:1"}"#);
}

#[test]
fn exec_inspect_names() {
    let running = ExecInspect {
        id: "e1".into(),
        running: true,
        container_id: "c1".into(),
        ..ExecInspect::default()
    };
    let v = value(&running);
    assert_eq!(v["ID"], "e1");
    assert_eq!(v["ContainerID"], "c1");
    assert_eq!(v["ExitCode"], Value::Null);
    assert_eq!(
        v["ProcessConfig"],
        json!({"tty": false, "entrypoint": "", "arguments": []})
    );
    assert_keys::<ExecInspect>(EXEC_INSPECT);
    let done = ExecInspect {
        exit_code: Some(0),
        ..running
    };
    assert_eq!(value(&done)["ExitCode"], 0);
}

#[test]
fn container_inspect_names() {
    assert_keys::<ContainerInspect>(CONTAINER_INSPECT);
    assert_keys::<ContainerState>(CONTAINER_STATE);
    let health = Health {
        status: "healthy".into(),
        failing_streak: 0,
        log: vec![HealthLogEntry::default()],
    };
    let healthy = ContainerState {
        health: Some(health),
        ..ContainerState::default()
    };
    assert_eq!(
        value(&healthy)["Health"],
        json!({"Status": "healthy", "FailingStreak": 0, "Log": [{"Start": "", "End": "", "ExitCode": 0, "Output": ""}]})
    );
    assert_keys::<NetworkSettings>(&["SandboxID", "SandboxKey", "Ports", "Networks"]);
    assert_keys::<EndpointSettings>(ENDPOINT_SETTINGS);
    assert_keys::<EndpointIpamConfig>(&["IPv4Address", "IPv6Address", "LinkLocalIPs"]);
    let mount = MountPoint {
        r#type: "volume".into(),
        name: "data".into(),
        rw: true,
        ..MountPoint::default()
    };
    assert_eq!(
        value(&mount),
        json!({"Type": "volume", "Name": "data", "Source": "", "Destination": "", "Mode": "", "RW": true, "Propagation": ""})
    );
    let sized = ContainerInspect {
        size_rw: Some(1),
        size_root_fs: Some(2),
        ..ContainerInspect::default()
    };
    assert_eq!(
        (&value(&sized)["SizeRw"], &value(&sized)["SizeRootFs"]),
        (&json!(1), &json!(2))
    );
    assert_keys::<GraphDriver>(&["Name", "Data"]);
}

#[test]
fn ports_in_inspect_as_testcontainers_reads_them() {
    let mut settings = NetworkSettings::default();
    let binding = PortBinding {
        host_ip: "0.0.0.0".into(),
        host_port: "32768".into(),
    };
    settings
        .ports
        .insert("6379/tcp".into(), Some(vec![binding]));
    settings.ports.insert("9000/tcp".into(), None);
    assert_eq!(
        value(&settings)["Ports"],
        json!({"6379/tcp": [{"HostIp": "0.0.0.0", "HostPort": "32768"}], "9000/tcp": null})
    );
}

#[test]
fn config_and_host_config_names() {
    assert_keys::<ContainerConfig>(CONTAINER_CONFIG);
    assert_keys::<HealthConfig>(&[
        "Test",
        "Interval",
        "Timeout",
        "StartPeriod",
        "StartInterval",
        "Retries",
    ]);
    assert_keys::<HostConfig>(HOST_CONFIG);
    assert_keys::<Mount>(MOUNT);
    assert_keys::<DeviceRequest>(&["Driver", "Count", "DeviceIDs", "Capabilities", "Options"]);
    assert_keys::<DeviceMapping>(&["PathOnHost", "PathInContainer", "CgroupPermissions"]);
    assert_keys::<Ulimit>(&["Name", "Hard", "Soft"]);
    assert_keys::<BlkioWeight>(&["Path", "Weight"]);
    assert_keys::<BlkioRate>(&["Path", "Rate"]);
    assert_keys::<RestartPolicy>(&["Name", "MaximumRetryCount"]);
    assert_keys::<LogConfig>(&["Type", "Config"]);
    assert_keys::<BindOptions>(&[
        "Propagation",
        "NonRecursive",
        "CreateMountpoint",
        "ReadOnlyNonRecursive",
        "ReadOnlyForceRecursive",
    ]);
    assert_keys::<VolumeOptions>(&["NoCopy", "Labels", "Subpath", "DriverConfig"]);
    assert_keys::<TmpfsOptions>(&["SizeBytes", "Mode", "Options"]);
    assert_keys::<NetworkingConfig>(&["EndpointsConfig"]);
}

#[test]
fn list_item_names() {
    assert_keys::<ContainerSummary>(CONTAINER_SUMMARY);
    let published = PortSummary {
        ip: "0.0.0.0".into(),
        private_port: 80,
        public_port: Some(8080),
        r#type: "tcp".into(),
    };
    assert_eq!(
        value(&published),
        json!({"IP": "0.0.0.0", "PrivatePort": 80, "PublicPort": 8080, "Type": "tcp"})
    );
    let exposed = PortSummary {
        private_port: 80,
        r#type: "tcp".into(),
        ..PortSummary::default()
    };
    assert_eq!(value(&exposed), json!({"PrivatePort": 80, "Type": "tcp"}));
    assert_eq!(
        value(&ContainerSummary::default())["HostConfig"],
        json!({"NetworkMode": ""})
    );
    assert_eq!(
        value(&ContainerSummary::default())["NetworkSettings"],
        json!({"Networks": {}})
    );
    assert_keys::<ContainerPruneResponse>(&["ContainersDeleted", "SpaceReclaimed"]);
}
