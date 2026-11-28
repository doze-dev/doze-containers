//! The compiled filter against a small interpreter of the opcodes it uses: a table of calls an image might make,
//! and, for any call at all, agreement with [`Rules::verdict`].

use super::cbpf::{AND_K, Insn, JA, JEQ, JGE, JGT, LD_ABS, MAX_INSNS, RET_K};
use super::*;

pub(super) const EPERM: u32 = RET_ERRNO | 1;
const NOSYS: u32 = RET_ERRNO | ENOSYS;

/// Runs a filter over one system call's record, as the kernel would. Panics on an opcode the compiler should
/// never emit, a jump out of the program, or a program that does not return.
pub(super) fn run(program: &[Insn], arch: u32, number: u32, arguments: &[u64; 6]) -> u32 {
    let mut record = Vec::with_capacity(64);
    record.extend(number.to_le_bytes());
    record.extend(arch.to_le_bytes());
    record.extend(0u64.to_le_bytes());
    for argument in arguments {
        record.extend(argument.to_le_bytes());
    }
    let (mut pc, mut a) = (0usize, 0u32);
    for _ in 0..program.len() + 1 {
        let insn = program[pc];
        let jump = |taken: bool| pc + 1 + usize::from(if taken { insn.jt } else { insn.jf });
        pc = match insn.code {
            LD_ABS => {
                let at = insn.k as usize;
                a = u32::from_le_bytes(record[at..at + 4].try_into().unwrap());
                pc + 1
            }
            AND_K => {
                a &= insn.k;
                pc + 1
            }
            JA => pc + 1 + insn.k as usize,
            JEQ => jump(a == insn.k),
            JGT => jump(a > insn.k),
            JGE => jump(a >= insn.k),
            RET_K => return insn.k,
            other => panic!("opcode {other:#x} at {pc}"),
        };
    }
    panic!("the filter did not return");
}

pub(super) fn context(arch: Arch, capabilities: &[&str]) -> Context {
    Context {
        arch,
        capabilities: capabilities.iter().map(|c| (*c).to_owned()).collect(),
        kernel: (6, 18),
    }
}

/// Docker's default capabilities, by name.
const DEFAULT_CAPS: [&str; 14] = [
    "CAP_CHOWN",
    "CAP_DAC_OVERRIDE",
    "CAP_FSETID",
    "CAP_FOWNER",
    "CAP_MKNOD",
    "CAP_NET_RAW",
    "CAP_SETGID",
    "CAP_SETUID",
    "CAP_SETFCAP",
    "CAP_SETPCAP",
    "CAP_NET_BIND_SERVICE",
    "CAP_SYS_CHROOT",
    "CAP_KILL",
    "CAP_AUDIT_WRITE",
];

pub(super) fn verdict(arch: Arch, capabilities: &[&str], name: &str, arguments: [u64; 6]) -> u32 {
    let program = default_filter(&context(arch, capabilities)).unwrap();
    let number = arch
        .number(name)
        .unwrap_or_else(|| panic!("{name} is not a system call of {arch:?}"));
    run(&program, arch.audit(), number, &arguments)
}

pub(super) const NONE: [u64; 6] = [0; 6];
pub(super) const CLONE_NEWUSER: u64 = 0x1000_0000;
pub(super) const CLONE_NEWNS: u64 = 0x0002_0000;

#[test]
fn what_an_ordinary_program_needs_is_allowed_on_both_architectures() {
    for arch in [Arch::Aarch64, Arch::X86_64] {
        for name in [
            "read",
            "write",
            "openat",
            "close",
            "mmap",
            "munmap",
            "brk",
            "execve",
            "exit_group",
            "futex",
            "wait4",
            "pipe2",
            "socket",
            "connect",
            "bind",
            "listen",
            "accept4",
            "epoll_pwait",
            "getpid",
            "kill",
            "chdir",
            "fchown",
            "setuid",
            "setgid",
            "setgroups",
            "setresuid",
            "setresgid",
            "capset",
            "capget",
            "prctl",
            "rt_sigprocmask",
            "rt_sigtimedwait",
            "rt_sigaction",
            "ioctl",
            "mknodat",
            "chroot",
            "statx",
            "shmget",
            "semget",
            "sched_setaffinity",
            "getrandom",
            "memfd_create",
            "seccomp",
            "landlock_create_ruleset",
        ] {
            assert_eq!(
                verdict(arch, &DEFAULT_CAPS, name, NONE),
                RET_ALLOW,
                "{name} on {arch:?}"
            );
        }
    }
    // Only x86-64 has these; arm64 never had `open` or `fork`.
    for name in ["open", "fork", "arch_prctl", "stat"] {
        assert_eq!(
            verdict(Arch::X86_64, &DEFAULT_CAPS, name, NONE),
            RET_ALLOW,
            "{name}"
        );
        assert_eq!(Arch::Aarch64.number(name), None, "{name}");
    }
}

#[test]
fn what_needs_a_capability_is_refused_without_it_and_allowed_with_it() {
    let table = [
        ("mount", "CAP_SYS_ADMIN"),
        ("umount2", "CAP_SYS_ADMIN"),
        ("unshare", "CAP_SYS_ADMIN"),
        ("setns", "CAP_SYS_ADMIN"),
        ("sethostname", "CAP_SYS_ADMIN"),
        ("fsopen", "CAP_SYS_ADMIN"),
        ("move_mount", "CAP_SYS_ADMIN"),
        ("bpf", "CAP_SYS_ADMIN"),
        ("bpf", "CAP_BPF"),
        ("perf_event_open", "CAP_PERFMON"),
        ("reboot", "CAP_SYS_BOOT"),
        ("init_module", "CAP_SYS_MODULE"),
        ("finit_module", "CAP_SYS_MODULE"),
        ("delete_module", "CAP_SYS_MODULE"),
        ("clock_settime", "CAP_SYS_TIME"),
        ("settimeofday", "CAP_SYS_TIME"),
        ("acct", "CAP_SYS_PACCT"),
        ("syslog", "CAP_SYSLOG"),
        ("open_by_handle_at", "CAP_DAC_READ_SEARCH"),
        ("kcmp", "CAP_SYS_PTRACE"),
        ("mbind", "CAP_SYS_NICE"),
        ("vhangup", "CAP_SYS_TTY_CONFIG"),
    ];
    for arch in [Arch::Aarch64, Arch::X86_64] {
        for (name, cap) in table {
            assert_eq!(
                verdict(arch, &DEFAULT_CAPS, name, NONE),
                EPERM,
                "{name} without {cap} on {arch:?}"
            );
            let mut with = DEFAULT_CAPS.to_vec();
            with.push(cap);
            assert_eq!(
                verdict(arch, &with, name, NONE),
                RET_ALLOW,
                "{name} with {cap} on {arch:?}"
            );
        }
    }
}

#[test]
fn what_the_profile_never_names_and_what_a_default_capability_or_the_kernel_decides() {
    for arch in [Arch::Aarch64, Arch::X86_64] {
        // No capability opens these: the profile never names them.
        for name in [
            "pivot_root",
            "io_uring_setup",
            "kexec_load",
            "keyctl",
            "add_key",
            "request_key",
            "userfaultfd",
            "swapon",
            "lookup_dcookie",
            "quotactl",
            "mount_setattr",
            "open_tree",
        ] {
            let all: Vec<&str> = DEFAULT_CAPS
                .iter()
                .copied()
                .chain(["CAP_SYS_ADMIN", "CAP_SYS_BOOT", "CAP_SYS_MODULE"])
                .collect();
            let expect = |caps: &[&str]| {
                rules(DEFAULT_PROFILE, &context(arch, caps))
                    .unwrap()
                    .verdict(arch.number(name).unwrap(), &NONE)
            };
            assert_eq!(
                verdict(arch, &DEFAULT_CAPS, name, NONE),
                EPERM,
                "{name} on {arch:?}"
            );
            assert_eq!(
                verdict(arch, &all, name, NONE),
                expect(&all),
                "{name} with every capability on {arch:?}"
            );
        }
        // chroot is allowed because CAP_SYS_CHROOT is a default capability, and goes when it is dropped.
        assert_eq!(verdict(arch, &[], "chroot", NONE), EPERM);
        // ptrace is allowed since kernel 4.8 (Moby's own rule): the pid namespace is what keeps it in.
        assert_eq!(verdict(arch, &DEFAULT_CAPS, "ptrace", NONE), RET_ALLOW);
        let old = Context {
            kernel: (4, 4),
            ..context(arch, &DEFAULT_CAPS)
        };
        let old_filter = default_filter(&old).unwrap();
        assert_eq!(
            run(
                &old_filter,
                arch.audit(),
                arch.number("ptrace").unwrap(),
                &NONE
            ),
            EPERM
        );
    }
}

#[test]
fn conditions_on_arguments_are_compared_in_all_64_bits() {
    for arch in [Arch::Aarch64, Arch::X86_64] {
        let call =
            |name: &str, first: u64| verdict(arch, &DEFAULT_CAPS, name, [first, 0, 0, 0, 0, 0]);
        // clone: a new thread or process, yes; a new namespace, no.
        assert_eq!(call("clone", 0x11), RET_ALLOW, "fork");
        assert_eq!(call("clone", 0x003d_0f00), RET_ALLOW, "pthread_create");
        for namespace in [
            CLONE_NEWUSER,
            CLONE_NEWNS,
            0x4000_0000,
            0x2000_0000,
            0x0800_0000,
            0x0400_0000,
            0x0200_0000,
        ] {
            assert_eq!(
                call("clone", 0x11 | namespace),
                EPERM,
                "clone with {namespace:#x}"
            );
        }
        assert_eq!(
            verdict(
                arch,
                &["CAP_SYS_ADMIN"],
                "clone",
                [CLONE_NEWUSER, 0, 0, 0, 0, 0]
            ),
            RET_ALLOW
        );
        // clone3 hides its flags in memory, so it is "not there" and libc falls back to clone.
        assert_eq!(call("clone3", 0), NOSYS);
        assert_eq!(verdict(arch, &["CAP_SYS_ADMIN"], "clone3", NONE), RET_ALLOW);
        // personality: five values and no other, whatever the high word says.
        for value in [0, 8, 0x20000, 0x20008, 0xffff_ffff] {
            assert_eq!(
                call("personality", value),
                RET_ALLOW,
                "personality {value:#x}"
            );
        }
        for value in [
            1,
            0x0040_0000,
            0x1_0000_0000,
            0xffff_ffff_ffff_ffff,
            0x1_0000_0008,
        ] {
            assert_eq!(call("personality", value), EPERM, "personality {value:#x}");
        }
        // socket: every family but AF_VSOCK (40).
        for family in [0, 1, 2, 10, 16, 17, 37, 39, 41, 44, 0x1_0000_0000 + 41] {
            assert_eq!(call("socket", family), RET_ALLOW, "socket family {family}");
        }
        // AF_ALG (38) and AF_VSOCK (40) are the two families the profile leaves out.
        assert_eq!(call("socket", 38), EPERM, "AF_ALG");
        assert_eq!(call("socket", 40), EPERM, "AF_VSOCK");
        assert_eq!(
            call("socket", 0x1_0000_0000 + 2),
            RET_ALLOW,
            "past 32 bits is greater than 40"
        );
    }
}

#[test]
fn unknown_numbers_and_other_architectures() {
    for arch in [Arch::Aarch64, Arch::X86_64] {
        let program = default_filter(&context(arch, &DEFAULT_CAPS)).unwrap();
        let highest = rules(DEFAULT_PROFILE, &context(arch, &DEFAULT_CAPS))
            .unwrap()
            .highest;
        assert!(highest > 400, "{highest}");
        // Above everything the profile names: not there. Within it and unnamed: forbidden.
        for number in [highest + 1, highest + 100, 0x4000_0000, u32::MAX] {
            assert_eq!(
                run(&program, arch.audit(), number, &NONE),
                NOSYS,
                "{number} on {arch:?}"
            );
        }
        assert_eq!(
            run(&program, arch.audit(), highest, &NONE),
            rules(DEFAULT_PROFILE, &context(arch, &DEFAULT_CAPS))
                .unwrap()
                .verdict(highest, &NONE)
        );
        // The same number under another architecture's flag: the process is killed, whatever the number.
        for other in [0xC000_00B7, 0xC000_003E, 0x4000_0003, 0x4000_0028, 0] {
            if other != arch.audit() {
                assert_eq!(run(&program, other, 0, &NONE), RET_KILL);
                assert_eq!(run(&program, other, 63, &NONE), RET_KILL);
            }
        }
    }
}

#[test]
fn the_filter_is_small_and_the_search_is_short() {
    for arch in [Arch::Aarch64, Arch::X86_64] {
        let every: Vec<&str> = (0..41)
            .filter_map(|n| doze_runspec::Capability::all().get(n).map(|c| c.name()))
            .collect();
        for caps in [&[][..], &DEFAULT_CAPS[..], &every[..]] {
            let program = default_filter(&context(arch, caps)).unwrap();
            assert!(
                program.len() < 400 && program.len() < MAX_INSNS,
                "{} instructions for {arch:?}",
                program.len()
            );
            // No instruction jumps out of the program, and the last one returns.
            for (at, insn) in program.iter().enumerate() {
                let far = match insn.code {
                    JA => insn.k as usize,
                    JEQ | JGT | JGE => usize::from(insn.jt.max(insn.jf)),
                    _ => 0,
                };
                assert!(
                    at + 1 + far < program.len() || insn.code == RET_K,
                    "instruction {at} of {arch:?}"
                );
            }
            assert_eq!(program.last().unwrap().code, RET_K);
        }
        println!(
            "{arch:?}: {} instructions with the default capabilities",
            default_filter(&context(arch, &DEFAULT_CAPS)).unwrap().len()
        );
    }
}
