//! Each isolation property, read from inside the container.

use std::collections::BTreeMap;

use doze_runspec::{ContainerRequest, Mount, Resources, parse_ulimit};

use crate::{Agent, lines, request};

const NEEDS: &str =
    "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh";

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn it_is_process_1_alone_with_its_own_names() {
    let _ = NEEDS;
    let mut agent = Agent::start("alone");
    let asked = ContainerRequest {
        hostname: Some("box".into()),
        domainname: Some("example.test".into()),
        ..Default::default()
    };
    let out = agent.sh("c", "echo $$; ls /proc | grep -c '^[0-9]'; hostname; cat /proc/sys/kernel/domainname; cat /etc/hostname; grep -c '\\sbox' /etc/hosts; ip -o link | wc -l; ip -o link | grep -c 'lo:.*UP'; readlink /proc/self/ns/pid", asked);
    let got = lines(&out);
    // The shell, and the one or two of its pipeline that exist at the moment `ls` reads /proc.
    assert!(matches!(got[1], "2" | "3"), "only its own processes: {out}");
    assert_eq!(got[0], "1", "{out}");
    assert_eq!(
        &got[2..8],
        ["box", "example.test", "box", "0", "1", "1"],
        "{out}"
    );
    let host_pid_ns = std::fs::read_link("/proc/self/ns/pid").unwrap();
    assert_ne!(
        got[8],
        host_pid_ns.to_str().unwrap(),
        "a pid namespace of its own"
    );
    // The agent's own processes are not there to be seen or signalled.
    let out = agent.sh(
        "c",
        &format!(
            "kill -0 {} 2>&1; echo $?; ls /proc/{} 2>&1 | wc -l",
            agent.pid(),
            agent.pid()
        ),
        ContainerRequest::default(),
    );
    assert!(
        out.contains("No such process") && out.ends_with("1\n1\n"),
        "{out}"
    );
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn users_groups_and_capability_sets_are_the_plans() {
    let mut agent = Agent::start("creds");
    let show = "id -u; id -g; id -G; grep -E '^(Cap|NoNewPrivs)' /proc/self/status | tr -d '\\t'; echo $HOME; umask";
    let root = agent.sh("c", show, ContainerRequest::default());
    assert_eq!(
        lines(&root),
        [
            "0",
            "0",
            "0 1 2 3 4 6 10 11 20 26 27",
            "CapInh:0000000000000000",
            "CapPrm:00000000a80425fb",
            "CapEff:00000000a80425fb",
            "CapBnd:00000000a80425fb",
            "CapAmb:0000000000000000",
            "NoNewPrivs:0",
            "/root",
            "0022"
        ],
        "{root}"
    );

    let user = ContainerRequest {
        user: Some("app".into()),
        group_add: vec!["4242".into()],
        ..Default::default()
    };
    let app = agent.sh("c", show, user);
    assert_eq!(
        lines(&app),
        [
            "1000",
            "1000",
            "1000 2000 4242",
            "CapInh:0000000000000000",
            "CapPrm:0000000000000000",
            "CapEff:0000000000000000",
            "CapBnd:00000000a80425fb",
            "CapAmb:0000000000000000",
            "NoNewPrivs:0",
            "/home/app",
            "0022"
        ],
        "{app}"
    );

    let numeric = agent.sh(
        "c",
        "id -u; id -g; id -G",
        ContainerRequest {
            user: Some("4000:5000".into()),
            ..Default::default()
        },
    );
    assert_eq!(lines(&numeric), ["4000", "5000", "5000"]);

    let few = ContainerRequest {
        cap_drop: vec!["ALL".into()],
        cap_add: vec!["NET_BIND_SERVICE".into()],
        security_opts: vec!["no-new-privileges".into()],
        ..Default::default()
    };
    let out = agent.sh("c", "grep -E '^(CapPrm|CapEff|CapBnd|NoNewPrivs)' /proc/self/status | tr -d '\\t'; chown 1 /tmp 2>&1; echo $?", few);
    assert_eq!(
        &lines(&out)[..4],
        [
            "CapPrm:0000000000000400",
            "CapEff:0000000000000400",
            "CapBnd:0000000000000400",
            "NoNewPrivs:1"
        ],
        "{out}"
    );
    assert!(
        out.contains("Operation not permitted") && out.ends_with("1\n"),
        "without CAP_CHOWN, chown is refused: {out}"
    );

    let all = agent.sh("c", "grep -E '^(CapEff|CapBnd)' /proc/self/status | tr -d '\\t'; cat /proc/sys/kernel/cap_last_cap", ContainerRequest { privileged: true, ..Default::default() });
    let got = lines(&all);
    let last: u32 = got[2].parse().unwrap();
    let every = format!("{:016x}", (1u64 << (last.min(40) + 1)) - 1);
    assert_eq!(
        got[0],
        format!("CapEff:{every}"),
        "privileged has every capability runspec knows, up to the kernel's last"
    );
    assert_eq!(got[1], format!("CapBnd:{every}"));

    agent.prepare("nouser");
    let fault = agent
        .begin(
            "nouser",
            &ContainerRequest {
                user: Some("bob".into()),
                ..request("true")
            },
        )
        .unwrap_err();
    assert_eq!(
        fault.message,
        "unable to start container process: unable to find user bob: no matching entries in passwd file"
    );
    agent.release("nouser");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn system_paths_are_masked_and_read_only_unless_privileged() {
    let mut agent = Agent::start("paths");
    let probe = "echo x > /proc/sys/kernel/hostname; echo $?; echo b > /proc/sysrq-trigger; echo $?; wc -c < /proc/kcore; ls /sys/firmware | wc -l; echo x > /sys/kernel/uevent_helper; echo $?; mkdir /sys/fs/cgroup/x; echo $?; grep -c ' /proc/bus ro,' /proc/self/mountinfo";
    let out = agent.sh(
        "c",
        &format!("({probe}) 2>/dev/null"),
        ContainerRequest::default(),
    );
    assert_eq!(lines(&out), ["1", "1", "0", "0", "1", "1", "1"], "{out}");
    let open = agent.sh(
        "c",
        "wc -c < /proc/timer_list | grep -cv '^0$'; grep -c ' /sys rw,' /proc/self/mountinfo",
        ContainerRequest {
            privileged: true,
            ..Default::default()
        },
    );
    assert_eq!(
        lines(&open),
        ["1", "1"],
        "a privileged container sees the real files: {open}"
    );
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn limits_read_back_from_inside() {
    let mut agent = Agent::start("limits");
    let asked = ContainerRequest {
        resources: Resources {
            memory: 32 << 20,
            nano_cpus: 500_000_000,
            pids_limit: Some(20),
            ..Default::default()
        },
        ulimits: vec![
            parse_ulimit("nofile=123:456").unwrap(),
            parse_ulimit("nproc=77").unwrap(),
        ],
        sysctls: BTreeMap::from([(
            "net.ipv4.ip_unprivileged_port_start".to_owned(),
            "80".to_owned(),
        )]),
        ..Default::default()
    };
    let out = agent.sh("c", "cd /sys/fs/cgroup; cat memory.max pids.max cpu.max; ulimit -n; ulimit -Hn; ulimit -u; cat /proc/sys/net/ipv4/ip_unprivileged_port_start; cat /proc/self/cgroup", asked);
    assert_eq!(
        lines(&out),
        [
            "33554432",
            "20",
            "50000 100000",
            "123",
            "456",
            "77",
            "80",
            "0::/"
        ],
        "{out}"
    );
    // The pids limit holds: with 5 allowed, 8 background sleeps cannot all be forked.
    let forks = ContainerRequest {
        resources: Resources {
            pids_limit: Some(5),
            ..Default::default()
        },
        ..request("for i in 1 2 3 4 5 6 7 8; do sleep 2 & done; true")
    };
    let (_, _, err) = agent.run("c", &forks);
    assert!(err.contains("can't fork"), "{err}");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn the_file_system_view_is_the_plans() {
    let mut agent = Agent::start("view");
    let dev = agent.sh("c", "for n in null zero full random urandom tty; do stat -c '%n %F %t:%T %a' /dev/$n; done; readlink /dev/fd; readlink /dev/stdin; readlink /dev/ptmx; stat -f -c %T /dev /dev/shm /dev/pts /proc /sys; grep -c ' /dev/mqueue .* - mqueue ' /proc/self/mountinfo; grep -c ' /dev/shm .*size=65536k' /proc/self/mountinfo", ContainerRequest::default());
    assert_eq!(
        lines(&dev),
        [
            "/dev/null character special file 1:3 666",
            "/dev/zero character special file 1:5 666",
            "/dev/full character special file 1:7 666",
            "/dev/random character special file 1:8 666",
            "/dev/urandom character special file 1:9 666",
            "/dev/tty character special file 5:0 666",
            "/proc/self/fd",
            "/proc/self/fd/0",
            "pts/ptmx",
            "tmpfs",
            "tmpfs",
            "devpts",
            "proc",
            "sysfs",
            "1",
            "1",
        ],
        "{dev}"
    );
    // The overlay: writes land in the writable layer, the layer underneath is untouched, and a new container
    // starts from the layer again.
    let out = agent.sh("c", "echo new > /etc/motd; cat /etc/motd; grep ' / / ' /proc/self/mountinfo | grep -c ' - overlay '; mkdir -p /a/b && echo ok", ContainerRequest::default());
    assert_eq!(lines(&out), ["new", "1", "ok"]);
    assert_ne!(
        std::fs::read_to_string(format!("{}/etc/motd", crate::rootfs())).unwrap_or_default(),
        "new\n"
    );
    assert!(!std::path::Path::new(&format!("{}/a", crate::rootfs())).exists());

    std::fs::create_dir_all("/run/doze-guest-test/shared").unwrap();
    std::fs::write("/run/doze-guest-test/shared/from-host", "host\n").unwrap();
    let bind = |read_only| Mount::Bind {
        source: "/run/doze-guest-test/shared".into(),
        target: "/mnt/shared".into(),
        read_only,
        propagation: None,
    };
    let scratch = Mount::Tmpfs {
        target: "/scratch".into(),
        size_bytes: 1 << 20,
        mode: 0o700,
        read_only: false,
    };
    let asked = ContainerRequest {
        mounts: vec![bind(false), scratch],
        working_dir: Some("/made/for/me".into()),
        read_only_rootfs: true,
        env: vec!["GREETING=hi there".into()],
        ..Default::default()
    };
    let out = agent.sh("c", "pwd; echo \"$GREETING\"; cat /mnt/shared/from-host; echo in > /mnt/shared/from-container; stat -c %a /scratch; grep -c ' /scratch .*size=1024k' /proc/self/mountinfo; touch /x 2>&1; touch /scratch/y && echo wrote", asked);
    assert_eq!(
        lines(&out),
        [
            "/made/for/me",
            "hi there",
            "host",
            "700",
            "1",
            "touch: /x: Read-only file system",
            "wrote"
        ],
        "{out}"
    );
    assert_eq!(
        std::fs::read_to_string("/run/doze-guest-test/shared/from-container").unwrap(),
        "in\n"
    );
    let out = agent.sh(
        "c",
        "(echo no > /mnt/shared/x) 2>&1; cat /mnt/shared/from-host",
        ContainerRequest {
            mounts: vec![bind(true)],
            ..Default::default()
        },
    );
    assert!(
        out.contains("Read-only file system") && out.ends_with("host\n"),
        "{out}"
    );
    agent.shutdown();
}
