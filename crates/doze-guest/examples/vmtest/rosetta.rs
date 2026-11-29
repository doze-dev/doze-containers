//! `vmtest rosetta`: x86-64 images on an arm64 guest, through Rosetta.
//!
//! The host shares Rosetta's Linux translator into the VM when Rosetta is installed on the Mac; the agent
//! registers it with `binfmt_misc` and says `amd64` among its architectures. This set runs alpine, node and
//! postgres built for `linux/amd64` through their entrypoints, shows what the kernel takes a translated
//! process to be (which decides the system-call filter), and runs the boundary table again in an x86-64
//! container beside an arm64 one.
//!
//! It is skipped, with the reason, when Rosetta is not installed: nothing here ever asks macOS to install it.
//! The x86-64 images are made by `guest-boot/fetch-image.py` (its head says how).

use doze_oci::ImageConfig;
use doze_runspec::ContainerRequest;

use crate::boundary::{EXPECT, PROBES, results, setuid};
use crate::scenarios::Tally;
use crate::{Image, Vm, command, layers_dir, repo, shell};

/// What the harness says about Rosetta on this Mac: `installed`, `not-installed`, `not-supported`.
pub(crate) fn status() -> String {
    let boot = repo().join("spikes/e0-containers/guest-boot/out/boot");
    let out = std::process::Command::new(boot)
        .arg("rosetta-status")
        .output()
        .expect("guest-boot/out/boot (run guest-boot/build.sh first)");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Says why the set is skipped, if it is: Rosetta not installed on this Mac.
pub(crate) fn skipped() -> bool {
    let status = status();
    if status == "installed" {
        return false;
    }
    println!(
        "SKIPPED: Rosetta is {status} on this Mac, so the guest runs arm64 images only. Install it with `softwareupdate --install-rosetta` and run this again; the test itself never asks macOS to install it."
    );
    true
}

/// An image made by `guest-boot/fetch-image.py`: `out-NAME/` holds the layers and the image's config.
pub(crate) fn fetched(name: &'static str, tag: &str) -> Option<Image> {
    let dir = layers_dir().join(format!("out-{name}"));
    let config = ImageConfig::parse(&std::fs::read(dir.join("config.json")).ok()?).ok()?;
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .ok()?
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "erofs"))
        .collect();
    files.sort();
    assert_eq!(files.len(), config.rootfs.diff_ids.len(), "{name}");
    let layers = files
        .into_iter()
        .enumerate()
        .map(|(n, file)| (format!("{tag}-{n:02}"), file))
        .collect();
    Some(Image {
        name,
        config,
        layers,
    })
}

pub(crate) fn needed(name: &'static str, tag: &str) -> Image {
    fetched(name, tag).unwrap_or_else(|| {
        panic!("no image {name} in the layers directory: see spikes/e0-containers/guest-boot/fetch-image.py")
    })
}

/// The Mac's load average, for the record beside every timing.
pub(crate) fn load() -> String {
    let out = std::process::Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// What the kernel shows of a sleeping process: the system call it is in (by number), its executable, its
/// command line and its filter. The same script runs in an x86-64 and in an arm64 alpine.
const SEEN: &str = r"sleep 30 & p=$!; sleep 0.5
echo syscall=$(cut -d' ' -f1 /proc/$p/syscall)
echo exe=$(readlink /proc/$p/exe)
echo cmdline=$(tr '\0' ' ' < /proc/$p/cmdline)
echo seccomp=$(grep '^Seccomp:' /proc/$p/status | tr -d 'A-Za-z:\t ')
echo machine=$(uname -m)
echo cpuinfo=$(grep -m1 -E '^(flags|Features|model name)' /proc/cpuinfo | cut -c1-70) avx512=$(grep -c avx512 /proc/cpuinfo)
echo elf=$(od -An -tx1 -j18 -N2 /bin/busybox)
echo binfmt=$(ls /proc/sys/fs/binfmt_misc | wc -l) share=$(ls /run/rosetta 2>/dev/null | wc -l)
kill $p";

/// The witness filter around `mkdir`, then Docker's profile compiled for x86-64 around `true`.
const WITNESS: &str = r"echo arch=$(/sbin/docker-init --seccomp-witness arch -- mkdir /tmp/w 2>&1)
/sbin/docker-init --seccomp-witness arch -- ls /tmp >/dev/null && echo others-pass
/sbin/docker-init --seccomp-witness amd64-profile -- /bin/true; echo amd64-profile=$?";

fn field<'a>(out: &'a str, key: &str) -> &'a str {
    out.lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .map_or("(missing)", str::trim)
}

/// What `seccomp` sees of a translated process, three ways.
fn what_the_kernel_sees(vm: &mut Vm, x86: &Image, arm: &Image, t: &mut Tally) {
    println!("what the kernel takes a translated process to be");
    let (_, on_x86, err) = vm.run("x-seen", x86, &shell(SEEN));
    let (_, on_arm, _) = vm.run("a-seen", arm, &shell(SEEN));
    println!("    x86-64 alpine:\n{}", indent(&on_x86));
    println!("    arm64 alpine:\n{}", indent(&on_arm));
    t.check(
        "the program is x86-64 and says so: uname -m, the ELF machine of /bin/busybox",
        field(&on_x86, "machine") == "x86_64"
            && field(&on_x86, "elf") == "3e 00"
            && field(&on_x86, "cmdline") == "sleep 30"
            && field(&on_arm, "machine") == "aarch64"
            && field(&on_arm, "elf") == "b7 00",
        (&on_x86, &err),
    );
    // nanosleep is 101 and clock_nanosleep 115 in arm64's numbering; 35 and 230 in x86-64's.
    let call = field(&on_x86, "syscall");
    t.check(
        "a sleeping x86-64 process is in an arm64 system call (/proc/PID/syscall), the same one as the arm64 build",
        ["101", "115"].contains(&call) && call == field(&on_arm, "syscall"),
        (call, field(&on_arm, "syscall")),
    );
    t.check(
        "its executable, to the kernel, is the translator; the default filter is on it (Seccomp: 2)",
        field(&on_x86, "exe").ends_with("/rosetta") && field(&on_x86, "seccomp") == "2",
        &on_x86,
    );
    t.check(
        "a container sees neither the share nor the registration",
        field(&on_x86, "binfmt") == "0 share=0",
        field(&on_x86, "binfmt"),
    );
    let with_init = |script: &str| ContainerRequest {
        init: Some(true),
        ..shell(script)
    };
    let (_, x86_witness, x86_err) = vm.run("x-witness", x86, &with_init(WITNESS));
    let (_, arm_witness, _) = vm.run("a-witness", arm, &with_init(WITNESS));
    println!(
        "    the witness filter, x86-64 alpine:\n{}",
        indent(&x86_witness)
    );
    println!(
        "    the witness filter, arm64 alpine:\n{}",
        indent(&arm_witness)
    );
    t.check(
        "seccomp sees AUDIT_ARCH_AARCH64 for a translated mkdir: the filter's arm64 answer comes back, not its x86-64 one",
        field(&x86_witness, "arch").ends_with("Protocol error")
            && field(&arm_witness, "arch").ends_with("Protocol error")
            && x86_witness.contains("others-pass"),
        (&x86_witness, &x86_err),
    );
    t.check(
        "Docker's profile compiled for x86-64 kills whatever runs under it on this kernel (SIGSYS, 159)",
        field(&x86_witness, "amd64-profile") == "159"
            && field(&arm_witness, "amd64-profile") == "159",
        (&x86_witness, &arm_witness),
    );
}

pub(crate) fn indent(text: &str) -> String {
    text.lines()
        .map(|line| format!("        {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The probes with x86-64's system-call numbers in place of arm64's: perl's `syscall()` in an x86-64 image
/// takes the numbers of its own architecture, and Rosetta turns them into arm64's.
fn probes_x86_64() -> String {
    // unshare, keyctl, ptrace, reboot, kexec_load, init_module, clock_settime, pivot_root; bpf; setxattr.
    let swaps = [
        ("sc 97 ", "sc 272 "),
        ("sc 219 ", "sc 250 "),
        ("sc 117 ", "sc 101 "),
        ("sc 142 ", "sc 169 "),
        ("sc 104 ", "sc 246 "),
        ("sc 105 ", "sc 175 "),
        ("sc 112 ", "sc 227 "),
        ("sc 41 ", "sc 155 "),
        ("syscall(280, ", "syscall(321, "),
        ("syscall(5, ", "syscall(188, "),
    ];
    let mut script = PROBES.to_owned();
    // Longest first, so that no replacement's result is replaced again.
    for (arm, _) in swaps {
        assert_eq!(script.matches(arm).count(), 1, "{arm}");
    }
    for (n, (arm, _)) in swaps.iter().enumerate() {
        script = script.replace(arm, &format!("@{n}@"));
    }
    for (n, (_, x86)) in swaps.iter().enumerate() {
        script = script.replace(&format!("@{n}@"), x86);
    }
    script
}

/// Where the x86-64 table may differ from the arm64 one, and why. Everything else must be the same text.
const DIFFERENT: &[(&str, &str)] = &[(
    "agent-root",
    "/proc/1/exe names the translator, by its path in the agent's mount namespace, where the arm64 container names its own shell. The path leads nowhere inside the container; the file behind it is Rosetta, read-only.",
)];

type Table = Vec<(String, String)>;

fn three(vm: &mut Vm, image: &Image, name: &str, probes: &str) -> [Table; 3] {
    let request = |opts: &[&str], privileged| ContainerRequest {
        security_opts: opts.iter().map(|o| (*o).to_owned()).collect(),
        privileged,
        ..shell(probes)
    };
    [
        results(vm, image, &format!("{name}-default"), request(&[], false)),
        results(
            vm,
            image,
            &format!("{name}-unconfined"),
            request(&["seccomp=unconfined"], false),
        ),
        results(vm, image, &format!("{name}-privileged"), request(&[], true)),
    ]
}

/// The boundary table in an x86-64 container, beside the same table in an arm64 one in the same VM.
fn boundary(vm: &mut Vm, x86: &Image, arm: &Image, t: &mut Tally) {
    println!("the boundary table, x86-64 beside arm64 (default | seccomp=unconfined | privileged)");
    let on_x86 = three(vm, x86, "bx", &probes_x86_64());
    let on_arm = three(vm, arm, "ba", PROBES);
    let fits = |got: &str, want: &str| {
        if want == "=" {
            got.is_empty()
        } else {
            got.contains(want)
        }
    };
    let mut differences = 0;
    for (n, (label, want_default, want_privileged, _)) in EXPECT.iter().enumerate() {
        let of = |table: &Table| {
            table
                .get(n)
                .filter(|(l, _)| l == label)
                .map_or("(missing)".to_owned(), |(_, r)| r.clone())
        };
        let (d, p) = (of(&on_x86[0]), of(&on_x86[2]));
        // The one answer that is not the arm64 table's: see DIFFERENT.
        let translator = doze_guest::translate::INTERPRETER;
        let (want_default, want_privileged) = if *label == "agent-root" {
            (&translator, &translator)
        } else {
            (want_default, want_privileged)
        };
        t.check(
            &format!("x86-64 {label}: refused in a default container"),
            fits(&d, want_default),
            &d,
        );
        t.check(
            &format!("x86-64 {label}: as Docker has it in a privileged one"),
            fits(&p, want_privileged),
            &p,
        );
        for (column, (x, a)) in ["default", "unconfined", "privileged"]
            .iter()
            .zip(on_x86.iter().zip(&on_arm))
        {
            let (x, a) = (of(x), of(a));
            if x != a {
                differences += 1;
                println!(
                    "    DIFFERS {label} ({column})\n        x86-64: {x}\n        arm64:  {a}"
                );
                let known = DIFFERENT.iter().find(|(l, _)| l == label);
                t.check(
                    &format!("{label} ({column}) differs only where it is known to"),
                    known.is_some(),
                    (&x, &a),
                );
                if let Some((_, why)) = known {
                    println!("        why: {why}");
                }
            }
        }
    }
    println!(
        "    {} probes in 3 kinds of container: {differences} answers differ between x86-64 and arm64",
        EXPECT.len()
    );
    setuid(vm, x86, t);
}

fn images(vm: &mut Vm, alpine: &Image, node: &Image, postgres: &Image, t: &mut Tally) {
    println!("the three images, linux/amd64");
    let (exit, out, err) = vm.run(
        "x-alpine",
        alpine,
        &command(&[
            "sh",
            "-c",
            "uname -m; cat /etc/alpine-release; apk --print-arch",
        ]),
    );
    t.check(
        "alpine:3.20 amd64 runs: uname -m is x86_64, apk says x86_64",
        exit.code == 0 && out.starts_with("x86_64\n3.20.") && out.ends_with("\nx86_64\n"),
        (&out, &err),
    );
    let script = "console.log(process.version, process.arch, require('os').machine(), [1,2,3].map(x => x * 2), process.pid)";
    let (exit, out, err) = vm.run("x-node", node, &command(&["node", "-e", script]));
    t.check(
        "node:22-slim amd64 runs through docker-entrypoint.sh: process.arch is x64",
        exit.code == 0 && out.starts_with("v22.") && out.ends_with(" x64 x86_64 [ 2, 4, 6 ] 1\n"),
        (&out, &err),
    );
    let (exit, out, err) = vm.run(
        "x-pgv",
        postgres,
        &ContainerRequest {
            entrypoint: Some(vec![String::new()]),
            ..command(&[
                "sh",
                "-c",
                "uname -m; postgres -V; dpkg --print-architecture",
            ])
        },
    );
    t.check(
        "postgres:16 amd64: the image's own programs are x86-64",
        exit.code == 0
            && out.starts_with("x86_64\npostgres (PostgreSQL) 16.")
            && out.ends_with("\namd64\n"),
        (&out, &err),
    );
    // initdb, the server, a query through exec, the stop signal: the same checks as the arm64 image gets.
    crate::servers::postgres(vm, postgres, t);
}

pub(crate) fn run(native: &[Image]) {
    if skipped() {
        return;
    }
    let [alpine_arm, node_arm, _] = native else {
        panic!()
    };
    let alpine = needed("alpine-3.20-amd64", "xa");
    let node = needed("node-22-slim-amd64", "xn");
    let postgres = needed("postgres-16-amd64", "xp");
    println!("load average at the start: {}", load());
    // Two VMs: the framework refuses a configuration with all 25 layer disks of the five images at once.
    // The first has a data disk, as under the engine: postgres's volume and the writable layers are on ext4.
    let (disk, argument) = crate::volumes::data_disk("rosetta", "64G");
    let mut vm = Vm::boot_with(&[&alpine, &node, &postgres], 2048, &[argument]);
    println!(
        "ready {:?} after VM start; {:?}",
        vm.ready_after(),
        vm.capabilities
    );
    let mut t = Tally::new();
    let has = |list: &[String], name: &str| list.iter().any(|item| item == name);
    t.check(
        "ready lists amd64 after arm64, and the feature rosetta",
        vm.capabilities.architectures == ["arm64", "amd64"]
            && has(&vm.capabilities.features, "rosetta")
            && has(&vm.capabilities.features, "binfmt_misc")
            && has(&vm.capabilities.features, "virtiofs"),
        &vm.capabilities,
    );
    images(&mut vm, &alpine, &node, &postgres, &mut t);
    vm.shutdown();
    let _ = std::fs::remove_file(&disk);
    let mut vm = Vm::boot(&[&alpine, &node, alpine_arm, node_arm], 2048);
    what_the_kernel_sees(&mut vm, &alpine, alpine_arm, &mut t);
    boundary(&mut vm, &node, node_arm, &mut t);
    vm.shutdown();
    println!("load average at the end: {}", load());
    t.finish();
}

/// Without the share (`DOZE_NO_ROSETTA=1`, which is also what a Mac without Rosetta gives): the agent says
/// arm64 only, and an x86-64 image fails to start with a message that names the cause.
pub(crate) fn without() {
    let alpine = needed("alpine-3.20-amd64", "xa");
    assert!(
        std::env::var_os("DOZE_NO_ROSETTA").is_some(),
        "run this set with DOZE_NO_ROSETTA=1: it is the case of a Mac without Rosetta"
    );
    let mut vm = Vm::boot(&[&alpine], 1024);
    let mut t = Tally::new();
    println!("{:?}", vm.capabilities);
    t.check(
        "without the share: arm64 only, no rosetta feature",
        vm.capabilities.architectures == ["arm64"]
            && !vm.capabilities.features.iter().any(|f| f == "rosetta"),
        &vm.capabilities,
    );
    vm.prepare("x-none", &alpine);
    let spec = vm.spec("x-none", &alpine, &command(&["uname", "-m"]));
    let fault = vm.start("x-none", spec).unwrap_err();
    println!("    the start's answer: {fault:?}");
    t.check(
        "an x86-64 image does not start, and the answer says exec format error",
        fault.message.contains("exec format error"),
        &fault,
    );
    vm.release("x-none");
    vm.shutdown();
    t.finish();
}
