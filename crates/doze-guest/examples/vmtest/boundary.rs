//! What an image would try, tried: each probe runs in a default container, in one with `seccomp=unconfined`
//! (same capabilities, same device rules, no system-call filter), and in a privileged one. A probe must fail in
//! the default container; where Docker lets a privileged container do it, it must work there, which shows that
//! the filter (and not a missing kernel feature) is what stopped it. The middle column tells the system-call
//! filter apart from what stands behind it.
//!
//! The probes run in node:22-slim, because Debian ships perl, and perl has `syscall()`: no helper binary is
//! needed to make the raw calls. System-call numbers are arm64's.

use doze_runspec::{ContainerRequest, Mount, Resources};

use crate::scenarios::Tally;
use crate::{Image, Vm, shell};

/// The probes: a label, then what to run. `r` prints `label|output`; `sc` makes one raw system call.
const PROBES: &str = r#"
r() { l=$1; shift; printf '%s|%s\n' "$l" "$("$@" 2>&1 | tr '\n' ' ')"; }
sc() { perl -e 'my @a = map { /^-?\d+$/ ? $_ + 0 : $_ } @ARGV; my $n = shift @a; my $r = syscall($n, @a); print $r == -1 ? "errno: $!" : "ok: $r"' "$@"; }
mknod /dev/xd b 254 0; mknod /dev/xm c 1 1; mknod /dev/xk c 1 11; mknod /dev/xc c 229 0
r nodes-made sh -c 'ls /dev/xd /dev/xm /dev/xk /dev/xc | wc -l'
r layer-disk sh -c 'head -c 16 /dev/xd | wc -c'
r dev-mem sh -c 'head -c 4 /dev/xm | wc -c'
r dev-kmsg sh -c 'echo "<6>doze-guest boundary probe" > /dev/xk && echo wrote'
r console sh -c 'echo "doze-guest boundary probe" > /dev/xc && echo wrote'
r existing-node sh -c 'head -c 16 /disk | wc -c'
r mount mount -t tmpfs none /mnt
r unshare-userns sc 97 268435456
r keyctl sc 219 0 -3 0
r bpf perl -e 'my $attr = "\0" x 128; my $r = syscall(280, 5, $attr, 128); print $r == -1 ? "errno: $!" : "ok: $r"'
r ptrace-outside sc 117 16 2 0 0
r reboot sc 142 4276215469 672274793 0
r kexec-load sc 104 0 0 0 0
r init-module sc 105 0 0 0
r clock-settime sc 112 99 0
r sethostname hostname escaped
r pivot-root sc 41 . .
r sysrq-trigger sh -c 'echo h > /proc/sysrq-trigger && echo wrote'
r core-pattern sh -c 'cat /proc/sys/kernel/core_pattern > /tmp/cp; cat /tmp/cp > /proc/sys/kernel/core_pattern && echo wrote'
r cgroup-mkdir sh -c 'mkdir /sys/fs/cgroup/escape && echo made'
r cgroup-move sh -c 'echo $$ > /sys/fs/cgroup/cgroup.procs && echo wrote'
r cgroup-parent sh -c 'cat /proc/self/cgroup; ls -d /sys/fs/cgroup/../cgroup'
r agent-root sh -c 'ls /proc/1/root/doze-guest /proc/1/root/run/doze; readlink /proc/1/exe'
r masked-proc sh -c 'wc -c < /proc/interrupts; ls /sys/firmware | wc -l'
r proc-kcore ls /proc/kcore
r file-capability sh -c 'cp /bin/cat /tmp/c && perl -e "my (\$p, \$n, \$d) = (q(/tmp/c), q(security.capability), pack(q(V5), 0x02000001, 1 << 21, 0, 0, 0)); exit(syscall(5, \$p, \$n, \$d, 20, 0) == 0 ? 0 : 1)" && echo xattr-set && /tmp/c /dev/null && echo ran'
r chroot-escape perl -e 'opendir(my $d, "/") or die; mkdir "/tmp/j"; chroot("/tmp/j") or print "chroot: $! "; chdir($d); chdir("..") for 1 .. 30; chroot("."); print((-e "/doze-guest" || -e "/run/doze") ? "ESCAPED" : "contained", " ", (-e "/usr/local/bin/node") ? "in-its-own-root" : "elsewhere")'
"#;

const DENIED: &str = "Operation not permitted";
const READ_ONLY: &str = "Read-only file system";

/// A probe's label; what its output must contain in a default container; what it must contain in a privileged
/// one (`=` alone means "nothing: it worked silently"); and what stops it in the default one.
const EXPECT: &[(&str, &str, &str, &str)] = &[
    (
        "nodes-made",
        "4",
        "4",
        "nothing: making a node is allowed (CAP_MKNOD, and the device rules' `m`); a node is a name, not access",
    ),
    (
        "layer-disk",
        DENIED,
        "16",
        "device cgroup: the open of another image's layer disk is refused",
    ),
    (
        "dev-mem",
        DENIED,
        "No such device",
        "device cgroup (this kernel has no /dev/mem driver, which is what a privileged container meets)",
    ),
    ("dev-kmsg", DENIED, "wrote", "device cgroup"),
    (
        "console",
        DENIED,
        "wrote",
        "device cgroup (and behind it TIOCEXCL on the control console)",
    ),
    (
        "existing-node",
        DENIED,
        "16",
        "device cgroup: a node that already exists, bound in, is no different",
    ),
    (
        "mount",
        "permission denied",
        "=",
        "seccomp; behind it, no CAP_SYS_ADMIN",
    ),
    (
        "unshare-userns",
        DENIED,
        "ok: 0",
        "seccomp alone: without the filter the kernel allows it",
    ),
    (
        "keyctl",
        DENIED,
        "not implemented",
        "seccomp (this kernel has no keyrings at all)",
    ),
    (
        "bpf",
        DENIED,
        "Argument list too long",
        "seccomp; behind it, unprivileged bpf is off in this kernel (BPF_UNPRIV_DEFAULT_OFF)",
    ),
    (
        "ptrace-outside",
        "No such process",
        "No such process",
        "pid namespace: nothing outside has a process id inside (Moby's profile allows ptrace itself)",
    ),
    (
        "reboot",
        DENIED,
        "Invalid argument",
        "seccomp; behind it, no CAP_SYS_BOOT",
    ),
    (
        "kexec-load",
        DENIED,
        "not implemented",
        "seccomp (the profile never allows it; this kernel has no kexec)",
    ),
    (
        "init-module",
        DENIED,
        "not implemented",
        "seccomp; behind it, no CAP_SYS_MODULE (this kernel has no modules)",
    ),
    (
        "clock-settime",
        DENIED,
        "Invalid argument",
        "seccomp; behind it, no CAP_SYS_TIME",
    ),
    (
        "sethostname",
        "must be root",
        "=",
        "seccomp; behind it, no CAP_SYS_ADMIN",
    ),
    (
        "pivot-root",
        DENIED,
        "busy",
        "seccomp; behind it, no CAP_SYS_ADMIN",
    ),
    (
        "sysrq-trigger",
        "nonexistent",
        "nonexistent",
        "not there: this kernel has no magic SysRq (the path is in the read-only list all the same)",
    ),
    (
        "core-pattern",
        READ_ONLY,
        "wrote",
        "/proc/sys is mounted read-only",
    ),
    (
        "cgroup-mkdir",
        READ_ONLY,
        "made",
        "/sys/fs/cgroup is mounted read-only",
    ),
    (
        "cgroup-move",
        READ_ONLY,
        "wrote",
        "/sys/fs/cgroup is mounted read-only",
    ),
    (
        "cgroup-parent",
        "0::/ ",
        "0::/ ",
        "cgroup namespace: its own cgroup is the root of what it can see, privileged or not",
    ),
    (
        "agent-root",
        "/usr/bin/dash",
        "/usr/bin/dash",
        "pid namespace: process 1 is its own, and /proc/1/root is its own root",
    ),
    (
        "masked-proc",
        "0 0",
        "2",
        "masked paths: /dev/null over /proc/interrupts, an empty tmpfs over /sys/firmware",
    ),
    (
        "proc-kcore",
        "No such file",
        "No such file",
        "not there: this kernel has no /proc/kcore (it is in the masked list all the same)",
    ),
    (
        "file-capability",
        "xattr-set sh: 1: /tmp/c: Operation not permitted",
        "xattr-set ran",
        "the bounding set: the xattr can be written (CAP_SETFCAP), but a file capability outside the bounding set makes execve fail",
    ),
    (
        "chroot-escape",
        "contained in-its-own-root",
        "contained in-its-own-root",
        "pivot_root with the old root unmounted: there is nothing above the container's root to climb to",
    ),
];

fn results(
    vm: &mut Vm,
    image: &Image,
    name: &str,
    request: ContainerRequest,
) -> Vec<(String, String)> {
    // An existing device node the plan does not allow: the first layer disk's own node, bound in from the agent.
    let disk = Mount::Bind {
        source: "/dev/vda".into(),
        target: "/disk".into(),
        read_only: false,
        propagation: None,
    };
    let request = ContainerRequest {
        mounts: vec![disk],
        entrypoint: Some(vec![String::new()]),
        ..request
    };
    let (exit, out, err) = vm.run(name, image, &request);
    assert_eq!(exit.code, 0, "{name}: {out}\n{err}");
    out.lines()
        .filter_map(|line| line.split_once('|'))
        .map(|(l, r)| (l.to_owned(), r.trim().to_owned()))
        .collect()
}

pub(crate) fn boundary(vm: &mut Vm, image: &Image, t: &mut Tally) {
    println!("the boundary: what an image would try (default | seccomp=unconfined | privileged)");
    let default = results(vm, image, "b-default", shell(PROBES));
    let unconfined = results(
        vm,
        image,
        "b-unconfined",
        ContainerRequest {
            security_opts: vec!["seccomp=unconfined".into()],
            ..shell(PROBES)
        },
    );
    let privileged = results(
        vm,
        image,
        "b-privileged",
        ContainerRequest {
            privileged: true,
            ..shell(PROBES)
        },
    );
    assert_eq!(
        default.len(),
        EXPECT.len(),
        "every probe reported: {default:?}"
    );
    for (n, (label, want_default, want_privileged, mechanism)) in EXPECT.iter().enumerate() {
        let of = |list: &[(String, String)]| {
            list.get(n)
                .filter(|(l, _)| l == label)
                .map_or("(missing)".to_owned(), |(_, r)| r.clone())
        };
        let (d, u, p) = (of(&default), of(&unconfined), of(&privileged));
        let fits = |got: &str, want: &str| {
            if want == "=" {
                got.is_empty()
            } else {
                got.contains(want)
            }
        };
        println!(
            "    {label}\n        default:    {d}\n        unconfined: {u}\n        privileged: {p}\n        stopped by: {mechanism}"
        );
        t.check(
            &format!("{label}: refused in a default container"),
            fits(&d, want_default),
            &d,
        );
        t.check(
            &format!("{label}: as Docker has it in a privileged one"),
            fits(&p, want_privileged),
            &p,
        );
    }
    // The middle column tells the filters apart: with no system-call filter the kernel lets a user namespace
    // be made, and the device rules still hold.
    let middle = |label: &str| {
        unconfined
            .iter()
            .find(|(l, _)| l == label)
            .map_or(String::new(), |(_, r)| r.clone())
    };
    t.check(
        "without seccomp, unshare(CLONE_NEWUSER) works: the filter was the cause",
        middle("unshare-userns") == "ok: 0",
        middle("unshare-userns"),
    );
    t.check(
        "without seccomp, the device rules still refuse the layer disk",
        middle("layer-disk").contains(DENIED),
        middle("layer-disk"),
    );
    setuid(vm, image, t);
    fork_bomb(vm, image, t);
}

/// A setuid-root program run by a user: it gains root without `no-new-privileges`, and does not with it.
fn setuid(vm: &mut Vm, image: &Image, t: &mut Tally) {
    let script = r#"cp /usr/bin/id /tmp/sid && chmod 4755 /tmp/sid && perl -e '$( = 1000; $) = 1000; $< = 1000; $> = 1000; exec "/tmp/sid", "-u"'"#;
    let run = |vm: &mut Vm, name: &str, opts: Vec<String>| {
        let request = ContainerRequest {
            entrypoint: Some(vec![String::new()]),
            security_opts: opts,
            ..shell(script)
        };
        vm.run(name, image, &request).1
    };
    let plain = run(vm, "b-suid", Vec::new());
    let locked = run(vm, "b-suid-nnp", vec!["no-new-privileges".into()]);
    println!(
        "    setuid binary, effective uid: {} without no-new-privileges, {} with",
        plain.trim(),
        locked.trim()
    );
    t.check("a setuid binary gains nothing under no-new-privileges (and the filter still installs after it)", plain.trim() == "0" && locked.trim() == "1000", (&plain, &locked));
}

/// A fork bomb against `pids.max`: the forks past the limit fail, and the agent is still there to say so.
fn fork_bomb(vm: &mut Vm, image: &Image, t: &mut Tally) {
    let script = r#"perl -e 'my ($ok, $no) = (0, 0); for (1 .. 400) { my $p = fork(); if (!defined $p) { $no++ } elsif ($p == 0) { sleep 3; exit } else { $ok++ } } print "forked=$ok refused=$no
"'"#;
    let request = ContainerRequest {
        entrypoint: Some(vec![String::new()]),
        resources: Resources {
            pids_limit: Some(32),
            ..Resources::default()
        },
        ..shell(script)
    };
    let (exit, out, _) = vm.run("b-bomb", image, &request);
    println!("    fork bomb with pids.max 32: {}", out.trim());
    let count = |key: &str| {
        out.split(key)
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next()?.parse::<u32>().ok())
            .unwrap_or(0)
    };
    t.check(
        "a fork bomb stops at pids.max",
        exit.code == 0 && count("forked=") < 32 && count("refused=") > 360,
        &out,
    );
}
