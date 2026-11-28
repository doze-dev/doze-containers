//! A container as a boundary, on this kernel: the device program passes the verifier and decides opens, and the
//! system-call filter is installed and decides calls. (The full table of what an image would try is ring c's,
//! `examples/vmtest/boundary.rs`, where perl is there to make raw system calls; here the tools are busybox's.)

use doze_runspec::ContainerRequest;

use crate::{Agent, lines, request};

const PROBES: &str = "mknod /dev/xk c 1 11; mknod /dev/xm c 1 1; mknod /dev/xb b 7 0; ls /dev/xk /dev/xm /dev/xb | wc -l; \
    (echo '<6>doze-guest test' > /dev/xk) 2>&1 && echo kmsg-written; (head -c 1 /dev/xm >/dev/null) 2>&1 && echo mem-read; \
    (head -c 1 /dev/xb > /dev/null) 2>&1; echo null > /dev/null && echo null-written; head -c 4 /dev/urandom | wc -c; \
    mount -t tmpfs none /mnt 2>&1 && echo mounted; hostname changed 2>&1 && echo renamed; unshare -U true 2>&1; echo unshare=$?; \
    grep -E '^(Seccomp|Seccomp_filters|NoNewPrivs):' /proc/self/status | tr -d '\\t' | tr '\\n' ' '";

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn the_device_program_and_the_system_call_filter_hold_on_this_kernel() {
    let mut agent = Agent::start("boundary");
    assert!(
        agent
            .capabilities
            .features
            .iter()
            .any(|f| f == "cgroup.devices"),
        "{:?}",
        agent.capabilities.features
    );
    assert!(agent.capabilities.features.iter().any(|f| f == "seccomp"));

    let (_, default, _) = agent.run("c", &request(PROBES));
    assert_eq!(lines(&default)[0], "3", "any node may be made: {default}");
    assert_eq!(
        default
            .lines()
            .filter(|l| l.contains("not permitted") || l.contains("ermission denied"))
            .count(),
        6,
        "kmsg, mem, a loop device, mount, hostname, unshare: {default}"
    );
    for worked in [
        "kmsg-written",
        "mem-read",
        "mounted",
        "renamed",
        "unshare=0",
    ] {
        assert!(!default.contains(worked), "{worked} in {default}");
    }
    assert!(
        default.contains("null-written\n4\n"),
        "the standard nodes still work: {default}"
    );
    assert!(
        default.contains("NoNewPrivs:0 Seccomp:2 Seccomp_filters:1"),
        "one filter, without no_new_privs: {default}"
    );

    // No system-call filter, the same capabilities and device rules: the devices are still refused, mount and
    // hostname are refused by the missing capability, and the process says it has no filter.
    let unconfined = ContainerRequest {
        security_opts: vec!["seccomp=unconfined".into()],
        ..request(PROBES)
    };
    let (_, out, _) = agent.run("c", &unconfined);
    assert!(out.contains("Seccomp:0 Seccomp_filters:0"), "{out}");
    assert!(
        !out.contains("kmsg-written")
            && !out.contains("mem-read")
            && !out.contains("mounted")
            && !out.contains("renamed"),
        "{out}"
    );
    // And the one probe only the filter stops: without it, this kernel lets a user namespace be made.
    assert!(out.contains("unshare=0"), "{out}");

    // With no_new_privs the filter goes in after the capabilities are set, and is still there.
    let locked = ContainerRequest {
        security_opts: vec!["no-new-privileges".into()],
        user: Some("app".into()),
        ..request(PROBES)
    };
    let (_, out, _) = agent.run("c", &locked);
    assert!(
        out.contains("NoNewPrivs:1 Seccomp:2 Seccomp_filters:1"),
        "{out}"
    );
    assert!(
        !out.contains("mounted") && !out.contains("unshare=0"),
        "{out}"
    );

    // Privileged: no device program and no filter, so everything above works (this is what Docker allows).
    let (_, out, _) = agent.run(
        "c",
        &ContainerRequest {
            privileged: true,
            ..request(PROBES)
        },
    );
    for worked in [
        "kmsg-written",
        "null-written",
        "mounted",
        "renamed",
        "unshare=0",
        "Seccomp:0",
    ] {
        assert!(out.contains(worked), "{worked} in {out}");
    }
    // /dev/mem opens (the kernel's own strict-devmem then decides what a read gets): the refusal is gone.
    assert!(!out.contains("/dev/xm: Operation not permitted"), "{out}");

    // An exec into a default container is under both too: it is in the cgroup, and gets its own filter.
    agent.prepare("c");
    let main = agent.begin("c", &request("sleep 100")).unwrap();
    let inside = agent.exec("c", &request(PROBES)).unwrap();
    let (_, out, _) = agent.wait(&inside);
    assert!(
        out.contains("Seccomp:2 Seccomp_filters:1")
            && !out.contains("kmsg-written")
            && !out.contains("mounted"),
        "{out}"
    );
    agent.signal("c", 9, true);
    agent.wait(&main);
    agent.release("c");
    agent.shutdown();
}

#[test]
#[ignore = "needs root, cgroup v2 and a rootfs: run spikes/e0-containers/guest-boot/test-linux.sh"]
fn the_capability_sets_follow_the_user_the_guest_resolves() {
    // The plan carries the capability list; who the user is in numbers is only known here, from the image's own
    // passwd file. A named user that is not root gets the list as its bounding set alone; root gets it as
    // bounding, effective and permitted, whether named, numeric, or the default.
    let mut agent = Agent::start("capsets");
    let show = "id -u; grep -E '^Cap(Prm|Eff|Bnd)' /proc/self/status | tr -d '\\t' | tr '\\n' ' '";
    let full = "CapPrm:00000000a80425fb CapEff:00000000a80425fb CapBnd:00000000a80425fb";
    let bounding_only = "CapPrm:0000000000000000 CapEff:0000000000000000 CapBnd:00000000a80425fb";
    for (user, uid, sets) in [
        (None, "0", full),
        (Some("root"), "0", full),
        (Some("0"), "0", full),
        (Some("0:0"), "0", full),
        (Some("app"), "1000", bounding_only),
        (Some("1000"), "1000", bounding_only),
        (Some("app:root"), "1000", bounding_only),
        (Some("4242"), "4242", bounding_only),
    ] {
        let asked = ContainerRequest {
            user: user.map(str::to_owned),
            ..request(show)
        };
        let plan = agent.spec("c", &asked);
        assert_eq!(
            plan.user, None,
            "the engine did not resolve the user: it has no passwd file"
        );
        assert_eq!(plan.capabilities.len(), 14);
        let (_, out, _) = agent.run("c", &asked);
        assert_eq!(out, format!("{uid}\n{sets} "), "user {user:?}");
    }
    // When the engine does resolve the user (it could read the files), the guest uses its numbers as they are,
    // without looking at the image's files: here they say 1234, which is in no file.
    agent.prepare("c");
    let mut plan = agent.spec("c", &request(show));
    plan.user = Some(doze_runspec::ExecUser {
        uid: 1234,
        gid: 5678,
        additional_gids: vec![5678],
        home: "/nowhere".into(),
    });
    let stdio = agent.ticket();
    let start = doze_containers_proto::guest::Op::Start {
        container: "c".into(),
        plan: Some(Box::new(plan)),
        stdio: stdio.clone(),
    };
    agent.call(start).unwrap();
    assert_eq!(agent.wait(&stdio).1, format!("1234\n{bounding_only} "));
    agent.release("c");
    agent.shutdown();
}
