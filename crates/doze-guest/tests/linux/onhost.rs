//! The agent on a real Linux host (`--host`, as the engine on Linux starts it): it leaves the host's clock, file
//! systems and switches alone, keeps its firewall to a table of its own, mounts layer files once for every
//! container that stacks them (as files where the kernel can, through loop devices where it cannot), keeps its
//! mounts out of the host's table, and makes again a bridge that a killed agent left.

use std::path::{Path, PathBuf};
use std::process::Command;

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{NetworkSpec, Op};
use doze_runspec::net::{Cidr, NetworkPolicy, Policy};

use crate::{Agent, rootfs};

fn host(name: &str) -> Agent {
    let data = Agent::data(name);
    std::fs::create_dir_all(&data).unwrap();
    Agent::start_wrapped(name, &data, &[], &["--host"])
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn nft_tables() -> String {
    let out = Command::new("nft")
        .args(["list", "tables"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A tar of one file, `hello.txt`, by hand (ustar): what an image layer on top of the root is.
fn tar_of_one_file(content: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 512];
    let put = |header: &mut [u8; 512], at: usize, bytes: &[u8]| {
        header[at..at + bytes.len()].copy_from_slice(bytes);
    };
    put(&mut header, 0, b"hello.txt");
    put(&mut header, 100, b"0000644\0");
    put(&mut header, 108, b"0000000\0");
    put(&mut header, 116, b"0000000\0");
    put(
        &mut header,
        124,
        format!("{:011o}\0", content.len()).as_bytes(),
    );
    put(&mut header, 136, b"00000000000\0");
    put(&mut header, 156, b"0");
    put(&mut header, 257, b"ustar\x0000");
    put(&mut header, 148, b"        ");
    let sum: u32 = header.iter().map(|b| u32::from(*b)).sum();
    put(&mut header, 148, format!("{sum:06o}\0 ").as_bytes());
    let mut tar = header.to_vec();
    tar.extend_from_slice(content);
    tar.resize(tar.len().div_ceil(512) * 512 + 1024, 0);
    tar
}

/// An EROFS image of that layer, written by the engine's own converter, on the ext4 data disk (a file system
/// the kernel can mount a file from).
fn layer_image(dir: &Path, name: &str) -> PathBuf {
    use doze_fs::fs::{Fs, RealFs};
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    let (file, _) = RealFs.open_or_create(&path).unwrap();
    doze_oci::write_erofs(
        &tar_of_one_file(b"from an EROFS layer\n")[..],
        doze_oci::LayerKind::Tar,
        &doze_oci::LayerLimits::default(),
        &file,
        &mut doze_oci::DirIndex::new(),
    )
    .unwrap();
    path
}

/// The agent's own mounts of EROFS (its mount namespace's table, not the host's).
fn erofs_mounts(agent: &Agent) -> Vec<String> {
    read(&format!("/proc/{}/mountinfo", agent.pid()))
        .lines()
        .filter(|l| l.contains(" - erofs "))
        .map(str::to_owned)
        .collect()
}

/// The file an EROFS mount (a line of mountinfo) was made of: its source, or a loop device's backing file.
fn mounted_file(line: &str) -> String {
    let source = line
        .split(" - erofs ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_default();
    match source.strip_prefix("/dev/") {
        Some(device) if device.starts_with("loop") => {
            read(&format!("/sys/block/{device}/loop/backing_file"))
                .trim()
                .to_owned()
        }
        _ => source.to_owned(),
    }
}

#[test]
#[ignore = "needs root and a Linux host (guest-boot/test-linux.sh)"]
fn on_a_host_the_clock_the_disk_and_the_switches_stay_the_hosts() {
    let nf = read("/proc/sys/net/bridge/bridge-nf-call-iptables");
    let v6 = read("/proc/sys/net/ipv6/conf/all/forwarding");
    let mut agent = host("onhost-clock");
    let before = std::time::SystemTime::now();
    agent.call(Op::SetClock { unix_nanos: 5 }).unwrap();
    assert!(
        std::time::SystemTime::now() >= before,
        "the clock was not set back to 1970"
    );
    let trim = agent.call(Op::Trim).unwrap_err();
    assert_eq!(trim.code, ErrorCode::Unsupported, "{}", trim.message);
    let spec = NetworkSpec {
        name: "n".into(),
        bridge: "dzt-clock".into(),
        addresses: vec![Cidr::new("10.251.0.1".parse().unwrap(), 24).unwrap()],
        mtu: 1500,
        inter_container: true,
    };
    agent.call(Op::NetworkCreate(spec)).unwrap();
    assert_eq!(read("/proc/sys/net/bridge/bridge-nf-call-iptables"), nf);
    assert_eq!(read("/proc/sys/net/ipv6/conf/all/forwarding"), v6);
    assert_eq!(read("/proc/sys/net/ipv4/ip_forward").trim(), "1");
    agent.shutdown();
}

#[test]
#[ignore = "needs root and a Linux host (guest-boot/test-linux.sh)"]
fn on_a_host_the_firewall_is_a_table_of_its_own_and_goes_with_the_agent() {
    let mut agent = host("onhost-nft");
    let subnet = Cidr::new("10.252.0.0".parse().unwrap(), 24).unwrap();
    let spec = NetworkSpec {
        name: "n".into(),
        bridge: "dzt-nft".into(),
        addresses: vec![Cidr::new("10.252.0.1".parse().unwrap(), 24).unwrap()],
        mtu: 1500,
        inter_container: true,
    };
    agent.call(Op::NetworkCreate(spec)).unwrap();
    let policy = Policy {
        networks: vec![NetworkPolicy {
            name: "n".into(),
            bridge: "dzt-nft".into(),
            subnets: vec![subnet],
            gateways: vec!["10.252.0.1".parse().unwrap()],
            internal: false,
            inter_container: true,
            masquerade: true,
        }],
        published: Vec::new(),
        host_addresses: Vec::new(),
        named: Vec::new(),
    };
    agent.call(Op::Firewall { policy }).unwrap();
    let tables = nft_tables();
    assert!(tables.contains("table inet doze_containers"), "{tables}");
    assert!(!tables.contains("table inet doze\n"), "{tables}");
    let rules = Command::new("nft")
        .args(["list", "table", "inet", "doze_containers"])
        .output()
        .unwrap();
    let rules = String::from_utf8_lossy(&rules.stdout);
    assert!(
        rules.contains("oifname != \"dzt-nft\""),
        "masquerade by not leaving its own bridge:\n{rules}"
    );
    assert!(
        !rules.contains("dnat to"),
        "no translation in this table: {rules}"
    );
    assert!(
        tables.contains("table ip doze_containers_ports"),
        "published ports' own table: {tables}"
    );
    assert!(rules.contains("policy accept"), "{rules}");
    assert!(!rules.contains("policy drop"), "{rules}");
    agent.shutdown();
    assert!(!nft_tables().contains("doze_containers"));
}

#[test]
#[ignore = "needs root and a Linux host (guest-boot/test-linux.sh)"]
fn on_a_host_a_layer_file_is_mounted_once_for_every_container_kept_and_never_in_the_hosts_table() {
    let mut agent = host("onhost-layers");
    let image = layer_image(&Agent::data("onhost-layers").join("layers"), "hello.erofs");
    let layers = [rootfs(), image.display().to_string()];
    for id in ["l1", "l2"] {
        agent
            .prepare_layers(id, &layers, false)
            .unwrap_or_else(|f| panic!("prepare {id}: {}", f.message));
    }
    let mounts = erofs_mounts(&agent);
    assert_eq!(mounts.len(), 1, "one mount for two containers: {mounts:#?}");
    let how = if mounts[0].contains("/dev/loop") {
        "through a loop device"
    } else {
        "as a file"
    };
    eprintln!("this kernel mounts the layer {how}: {}", mounts[0]);
    assert!(
        !read("/proc/self/mountinfo").contains("onhost-layers"),
        "the agent's mounts are not in the host's table"
    );
    let stdio = agent
        .begin("l1", &crate::request("cat /hello.txt"))
        .unwrap();
    let (exit, out, err) = agent.wait(&stdio);
    assert_eq!(
        (exit.code, out.as_str()),
        (0, "from an EROFS layer\n"),
        "{err}"
    );
    agent.release("l1");
    assert_eq!(erofs_mounts(&agent).len(), 1, "still used by the second");
    agent.release("l2");
    // Kept for the next container of the image (`linux::layers`, LINGER), then let go of with the agent.
    assert_eq!(erofs_mounts(&agent).len(), 1, "kept, with its page cache");
    agent
        .prepare_layers("l3", &layers, false)
        .unwrap_or_else(|f| panic!("prepare l3: {}", f.message));
    assert_eq!(
        erofs_mounts(&agent).len(),
        1,
        "used again, not mounted again"
    );
    agent.release("l3");
    // A layer file the host removed (`docker rmi`) is let go of at the next look, so its space is not held.
    std::fs::remove_file(&image).unwrap();
    let other = layer_image(&Agent::data("onhost-layers").join("layers"), "other.erofs");
    agent
        .prepare_layers("l4", &[rootfs(), other.display().to_string()], false)
        .unwrap_or_else(|f| panic!("prepare l4: {}", f.message));
    // On a host `release` answers at once and takes the root down on a thread of its own, which is when l3 stops
    // using the old file's mount: it goes then, or at this prepare if that came later.
    let mut sources = Vec::new();
    for _ in 0..500 {
        sources = erofs_mounts(&agent)
            .iter()
            .map(|m| mounted_file(m))
            .collect();
        if sources.len() == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        sources.len() == 1 && sources[0].ends_with("other.erofs"),
        "{sources:#?}"
    );
    agent.release("l4");
    agent.shutdown();
}

#[test]
#[ignore = "needs root and a Linux host (guest-boot/test-linux.sh)"]
fn on_a_host_a_bridge_a_killed_agent_left_is_made_again() {
    let _ = Command::new("ip")
        .args(["link", "del", "dzt-left"])
        .status();
    assert!(
        Command::new("ip")
            .args(["link", "add", "dzt-left", "type", "bridge"])
            .status()
            .unwrap()
            .success()
    );
    let mut agent = host("onhost-left");
    let spec = NetworkSpec {
        name: "n".into(),
        bridge: "dzt-left".into(),
        addresses: vec![Cidr::new("10.253.0.1".parse().unwrap(), 24).unwrap()],
        mtu: 1500,
        inter_container: true,
    };
    agent
        .call(Op::NetworkCreate(spec))
        .unwrap_or_else(|f| panic!("{}", f.message));
    agent.shutdown();
    let left = Command::new("ip")
        .args(["link", "show", "dzt-left"])
        .output()
        .unwrap();
    assert!(!left.status.success(), "removed with the agent");
}

/// A volume filled from the image on a host flushes what it copied and nothing else. On a host the data directory
/// is on the host's own file system, and a flush of all of it (`syncfs`, the whole data disk in a VM) also wrote
/// back every other program's pending writes: before 3 Dec, 19-33 ms of a postgres start on Linux 6.8 (its
/// `VOLUME` is an empty directory), and as long as the host's writes take on a busy one. The agent runs under
/// strace, which records every `syncfs` and `sync` it or its threads make.
#[test]
#[ignore = "needs root and a Linux host (guest-boot/test-linux.sh)"]
fn on_a_host_filling_a_volume_flushes_the_copy_and_not_the_hosts_file_system() {
    let name = "onhost-fill";
    let data = Agent::data(name);
    std::fs::create_dir_all(&data).unwrap();
    let trace = PathBuf::from("/run/doze-guest-test/onhost-fill.strace");
    let wrapper = [
        "strace",
        "-f",
        "-qq",
        "-e",
        "trace=syncfs,sync",
        "-e",
        "signal=none",
        "-o",
        trace.to_str().unwrap(),
    ];
    let mut agent = Agent::start_wrapped(name, &data, &wrapper, &["--host"]);
    crate::volumes::create(&mut agent, "fill-empty");
    crate::volumes::create(&mut agent, "fill-full");
    // `/mnt` is an empty directory of the image, `/home` is not.
    let out = agent.sh(
        "fill-c",
        "stat -c %a /mnt; test -d /home/app && echo copied",
        crate::volumes::with(
            vec![
                crate::volumes::volume("fill-empty", "/mnt"),
                crate::volumes::volume("fill-full", "/home"),
            ],
            "true",
        ),
    );
    agent.shutdown();
    let calls = std::fs::read_to_string(&trace).unwrap_or_default();
    assert_eq!(
        out, "755\ncopied\n",
        "the empty directory's mode, and the other's content"
    );
    assert!(
        calls.trim().is_empty(),
        "the agent flushed whole file systems:\n{calls:?}"
    );
}
