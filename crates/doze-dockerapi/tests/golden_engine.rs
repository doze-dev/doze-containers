//! Images, volumes, networks and the engine's own answers have Docker's field names. See `golden.rs`.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use doze_dockerapi::ApiVersion;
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
const IMAGE_INSPECT: &[&str] = &[
    "Id", "RepoTags", "RepoDigests", "Parent", "Comment", "Created", "DockerVersion", "Author", "Config", "Architecture", "Os", "Size",
    "GraphDriver", "RootFS", "Metadata",
];
#[rustfmt::skip]
const NETWORK_INSPECT: &[&str] = &[
    "Name", "Id", "Created", "Scope", "Driver", "EnableIPv4", "EnableIPv6", "IPAM", "Internal", "Attachable", "Ingress", "ConfigFrom",
    "ConfigOnly", "Containers", "Options", "Labels",
];
#[rustfmt::skip]
const VERSION: &[&str] = &[
    "Platform", "Components", "Version", "ApiVersion", "MinAPIVersion", "GitCommit", "GoVersion", "Os", "Arch", "KernelVersion", "BuildTime",
];
#[rustfmt::skip]
const INFO: &[&str] = &[
    "ID", "Containers", "ContainersRunning", "ContainersPaused", "ContainersStopped", "Images", "Driver", "DriverStatus", "Plugins",
    "MemoryLimit", "SwapLimit", "CpuCfsPeriod", "CpuCfsQuota", "CPUShares", "CPUSet", "PidsLimit", "IPv4Forwarding", "Debug", "NFd",
    "OomKillDisable", "NGoroutines", "SystemTime", "LoggingDriver", "CgroupDriver", "CgroupVersion", "NEventsListener", "KernelVersion",
    "OperatingSystem", "OSVersion", "OSType", "Architecture", "IndexServerAddress", "RegistryConfig", "NCPU", "MemTotal",
    "GenericResources", "DockerRootDir", "HttpProxy", "HttpsProxy", "NoProxy", "Name", "Labels", "ExperimentalBuild", "ServerVersion",
    "Runtimes", "DefaultRuntime", "Swarm", "LiveRestoreEnabled", "Isolation", "InitBinary", "ContainerdCommit", "RuncCommit",
    "InitCommit", "SecurityOptions", "CDISpecDirs", "Warnings",
];
#[rustfmt::skip]
const BUILD_CACHE: &[&str] = &[
    "ID", "Parents", "Type", "Description", "InUse", "Shared", "Size", "CreatedAt", "LastUsedAt", "UsageCount",
];

#[test]
fn small_other_answers_byte_for_byte() {
    let network = NetworkCreateResponse {
        id: "n1".into(),
        warning: String::new(),
    };
    assert_eq!(text(&network), r#"{"Id":"n1","Warning":""}"#);
    let pruned = VolumePruneResponse {
        volumes_deleted: vec!["v".into()],
        space_reclaimed: 42,
    };
    assert_eq!(
        text(&pruned),
        r#"{"VolumesDeleted":["v"],"SpaceReclaimed":42}"#
    );
    assert_eq!(
        text(&NetworkPruneResponse::default()),
        r#"{"NetworksDeleted":[]}"#
    );
    let untagged = ImageDeleteItem {
        untagged: "alpine:3.20".into(),
        deleted: String::new(),
    };
    assert_eq!(text(&vec![untagged]), r#"[{"Untagged":"alpine:3.20"}]"#);
    let deleted = ImageDeleteItem {
        untagged: String::new(),
        deleted: "sha256:ab".into(),
    };
    assert_eq!(text(&deleted), r#"{"Deleted":"sha256:ab"}"#);
}

#[test]
fn image_names() {
    assert_keys::<ImageInspect>(IMAGE_INSPECT);
    assert_eq!(
        value(&ImageInspect::default())["RootFS"],
        json!({"Type": "", "Layers": []})
    );
    assert_eq!(
        value(&ImageInspect::default())["Metadata"],
        json!({"LastTagTime": ""})
    );
    let arm = ImageInspect {
        variant: "v8".into(),
        os_version: "10".into(),
        ..ImageInspect::default()
    };
    assert_eq!(
        (&value(&arm)["Variant"], &value(&arm)["OsVersion"]),
        (&json!("v8"), &json!("10"))
    );
    assert_keys::<ImageSummary>(&[
        "Id",
        "ParentId",
        "RepoTags",
        "RepoDigests",
        "Created",
        "Size",
        "SharedSize",
        "Labels",
        "Containers",
    ]);
    assert_keys::<HistoryItem>(&["Id", "Created", "CreatedBy", "Tags", "Size", "Comment"]);
    assert_keys::<ImagePruneResponse>(&["ImagesDeleted", "SpaceReclaimed"]);
}

#[test]
fn volume_and_network_names() {
    assert_keys::<Volume>(&["Driver", "Labels", "Mountpoint", "Name", "Options", "Scope"]);
    let usage_data = Some(VolumeUsage {
        size: 10,
        ref_count: 1,
    });
    let volume = Volume {
        created_at: "2026-01-02T03:04:05Z".into(),
        usage_data,
        ..Volume::default()
    };
    assert_eq!(value(&volume)["CreatedAt"], "2026-01-02T03:04:05Z");
    assert_eq!(
        value(&volume)["UsageData"],
        json!({"Size": 10, "RefCount": 1})
    );
    assert_keys::<VolumeListResponse>(&["Volumes", "Warnings"]);
    assert_keys::<NetworkInspect>(NETWORK_INSPECT);
    let range = IpamConfig {
        subnet: "172.20.0.0/16".into(),
        gateway: "172.20.0.1".into(),
        ..IpamConfig::default()
    };
    let ipam = Ipam {
        driver: "default".into(),
        options: None,
        config: vec![range],
    };
    assert_eq!(
        value(&ipam),
        json!({"Driver": "default", "Options": null, "Config": [{"Subnet": "172.20.0.0/16", "Gateway": "172.20.0.1"}]})
    );
    let full = IpamConfig {
        ip_range: "172.20.1.0/24".into(),
        ..IpamConfig::default()
    };
    assert_eq!(value(&full), json!({"IPRange": "172.20.1.0/24"}));
    assert_keys::<NetworkContainer>(&[
        "Name",
        "EndpointID",
        "MacAddress",
        "IPv4Address",
        "IPv6Address",
    ]);
    assert_eq!(
        value(&NetworkInspect::default())["ConfigFrom"],
        json!({"Network": ""})
    );
}

#[test]
fn version_and_df_names() {
    assert_keys::<Version>(VERSION);
    let component = ComponentVersion {
        name: "Engine".into(),
        version: "29.5.2".into(),
        ..ComponentVersion::default()
    };
    assert_eq!(
        value(&component),
        json!({"Name": "Engine", "Version": "29.5.2"})
    );
    assert_eq!(value(&Version::default())["Platform"], json!({"Name": ""}));
    let experimental = Version {
        experimental: true,
        ..Version::default()
    };
    assert_eq!(value(&experimental)["Experimental"], true);
    assert_keys::<DiskUsage>(&[
        "LayersSize",
        "Images",
        "Containers",
        "Volumes",
        "BuildCache",
    ]);
    assert_keys::<BuildCacheRecord>(BUILD_CACHE);
}

#[test]
fn info_names() {
    assert_keys::<Info>(INFO);
    let info = Info::default();
    assert_eq!(
        value(&info)["Plugins"],
        json!({"Volume": [], "Network": [], "Authorization": null, "Log": []})
    );
    assert_eq!(value(&info)["RuncCommit"], json!({"ID": ""}));
    assert_keys::<SwarmInfo>(&[
        "NodeID",
        "NodeAddr",
        "LocalNodeState",
        "ControlAvailable",
        "Error",
        "RemoteManagers",
    ]);
    assert_keys::<RegistryConfig>(&["IndexConfigs", "InsecureRegistryCIDRs", "Mirrors"]);
    let mut with_runtime = Info::default();
    with_runtime.runtimes.insert(
        "runc".into(),
        RuntimeInfo {
            path: "runc".into(),
        },
    );
    with_runtime
        .driver_status
        .push(["Backing Filesystem".into(), "extfs".into()]);
    assert_eq!(
        value(&with_runtime)["Runtimes"],
        json!({"runc": {"path": "runc"}})
    );
    assert_eq!(
        value(&with_runtime)["DriverStatus"],
        json!([["Backing Filesystem", "extfs"]])
    );
}

#[test]
fn ping_headers() {
    let ping = PingHeaders::new(ApiVersion::new(1, 54), "29.5.2");
    let head = ping.to_pairs(true);
    let get = |name: &str| {
        head.iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(get("Api-Version"), Some("1.54"));
    assert_eq!(get("Builder-Version"), Some("2"));
    assert_eq!(get("Docker-Experimental"), Some("false"));
    assert_eq!(get("Ostype"), Some("linux"));
    assert_eq!(get("Server"), Some("Docker/29.5.2 (linux)"));
    assert_eq!(get("Swarm"), Some("inactive"));
    assert_eq!(
        get("Cache-Control"),
        Some("no-cache, no-store, must-revalidate")
    );
    assert_eq!(get("Pragma"), Some("no-cache"));
    assert_eq!(get("Content-Length"), Some("0"));
    let body = ping.to_pairs(false);
    assert!(body.contains(&("Content-Length", "2".to_owned())));
    assert_eq!(PingHeaders::BODY, b"OK");
    let legacy = PingHeaders {
        buildkit: false,
        ..ping
    };
    assert!(
        legacy
            .to_pairs(true)
            .contains(&("Builder-Version", "1".to_owned()))
    );
}
