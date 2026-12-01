//! Every comparison the compiler can emit, by hand and for any arguments; and for any call at all, the default
//! profile's filter against [`Rules::verdict`].

use proptest::prelude::*;

use super::cbpf::compile;
use super::tests::{CLONE_NEWNS, CLONE_NEWUSER, EPERM, NONE, context, run, verdict};
use super::*;

#[test]
fn what_the_agents_own_child_and_init_still_call_is_allowed() {
    // Without no_new_privs the filter goes in before the user and capabilities are set (it takes CAP_SYS_ADMIN
    // to install one otherwise), so everything the child does after that must pass it. So must the init.
    for arch in [Arch::Aarch64, Arch::X86_64] {
        for name in [
            "prctl",
            "setgroups",
            "setresgid",
            "setresuid",
            "capset",
            "capget",
            "chdir",
            "rt_sigprocmask",
            "execve",
            "write",
            "exit_group",
            "umask",
            "fchown",
            "rt_sigtimedwait",
            "wait4",
            "kill",
            "clone",
            "getcwd",
            "newfstatat",
        ] {
            assert_eq!(
                verdict(arch, &[], name, [0x11, 0, 0, 0, 0, 0]),
                RET_ALLOW,
                "{name} on {arch:?}"
            );
        }
    }
}

#[test]
fn a_profile_that_cannot_be_compiled_exactly_is_refused() {
    let ctx = context(Arch::Aarch64, &[]);
    let bad_action = r#"{"defaultAction":"SCMP_ACT_ERRNO","syscalls":[{"names":["read"],"action":"SCMP_ACT_TRACE"}]}"#;
    assert!(
        rules(bad_action, &ctx)
            .unwrap_err()
            .contains("SCMP_ACT_TRACE")
    );
    let bad_op = r#"{"defaultAction":"SCMP_ACT_ERRNO","syscalls":[{"names":["read"],"action":"SCMP_ACT_ALLOW","args":[{"index":0,"value":1,"op":"SCMP_CMP_XX"}]}]}"#;
    assert!(rules(bad_op, &ctx).unwrap_err().contains("SCMP_CMP_XX"));
    let bad_index = r#"{"defaultAction":"SCMP_ACT_ERRNO","syscalls":[{"names":["read"],"action":"SCMP_ACT_ALLOW","args":[{"index":6,"value":1,"op":"SCMP_CMP_EQ"}]}]}"#;
    assert!(rules(bad_index, &ctx).unwrap_err().contains("argument 6"));
    assert!(rules("{", &ctx).is_err());
    assert_eq!(kernel_version("6.18.58"), (6, 18));
    assert_eq!(kernel_version("6.8.0-117-generic"), (6, 8));
    assert_eq!(kernel_version("5.15-rc1+"), (5, 15));
}

/// A profile that uses every comparison, several conditions in a rule, and several rules for one call.
const EVERY_OP: &str = r#"{"defaultAction":"SCMP_ACT_ERRNO","defaultErrnoRet":1,"syscalls":[
 {"names":["read"],"action":"SCMP_ACT_ALLOW","args":[{"index":0,"value":4294967296,"op":"SCMP_CMP_GE"},{"index":5,"value":7,"op":"SCMP_CMP_NE"}]},
 {"names":["read"],"action":"SCMP_ACT_ERRNO","errnoRet":13,"args":[{"index":1,"value":4294967301,"op":"SCMP_CMP_LE"}]},
 {"names":["write"],"action":"SCMP_ACT_ALLOW","args":[{"index":2,"value":8589934592,"op":"SCMP_CMP_GT"}]},
 {"names":["write"],"action":"SCMP_ACT_ALLOW","args":[{"index":3,"value":12884901888,"op":"SCMP_CMP_LT"},{"index":4,"value":18446744069414584335,"valueTwo":4294967298,"op":"SCMP_CMP_MASKED_EQ"}]},
 {"names":["close"],"action":"SCMP_ACT_ALLOW","args":[{"index":0,"value":4294967301,"op":"SCMP_CMP_EQ"}]},
 {"names":["openat"],"action":"SCMP_ACT_ALLOW"}]}"#;

/// Values around the 32-bit boundary and the constants of [`EVERY_OP`], where a 64-bit comparison done as two
/// 32-bit ones goes wrong if it is wrong.
fn edgy() -> impl Strategy<Value = u64> {
    let near = prop_oneof![
        Just(0u64),
        Just(7),
        Just(1 << 32),
        Just((1 << 32) + 5),
        Just(2 << 32),
        Just(3 << 32),
        Just((1 << 32) + 2),
        Just(u64::MAX)
    ];
    prop_oneof![
        3 => (near, -2i64..=2).prop_map(|(base, delta)| base.wrapping_add_signed(delta)),
        1 => any::<u64>(),
        1 => any::<u32>().prop_map(u64::from),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3000))]

    #[test]
    fn the_filter_agrees_with_the_rules_for_any_call(
        x86 in any::<bool>(),
        caps in proptest::sample::subsequence(vec!["CAP_SYS_ADMIN", "CAP_SYS_PTRACE", "CAP_SYS_BOOT", "CAP_SYS_TIME", "CAP_SYS_CHROOT", "CAP_BPF", "CAP_SYS_MODULE"], 0..7),
        number in prop_oneof![4 => 0u32..480, 1 => any::<u32>()],
        arguments in proptest::array::uniform6(edgy()),
        clone_flags in prop_oneof![Just(0x11u64), Just(CLONE_NEWUSER), Just(CLONE_NEWNS | 0x11), any::<u64>()],
    ) {
        let arch = if x86 { Arch::X86_64 } else { Arch::Aarch64 };
        let ctx = context(arch, &caps);
        let rules = rules(DEFAULT_PROFILE, &ctx).unwrap();
        let program = compile(&rules).unwrap();
        prop_assert_eq!(run(&program, arch.audit(), number, &arguments), rules.verdict(number, &arguments));
        // The calls with conditions, hit on purpose.
        for name in ["clone", "personality", "socket"] {
            let nr = arch.number(name).unwrap();
            let mut args = arguments;
            args[0] = if name == "clone" { clone_flags } else { arguments[0] };
            prop_assert_eq!(run(&program, arch.audit(), nr, &args), rules.verdict(nr, &args), "{}", name);
        }
    }

    #[test]
    fn every_comparison_agrees_with_the_rules(arguments in proptest::array::uniform6(edgy()), which in 0usize..5) {
        let ctx = context(Arch::Aarch64, &[]);
        let rules = rules(EVERY_OP, &ctx).unwrap();
        let program = compile(&rules).unwrap();
        let name = ["read", "write", "close", "openat", "mount"][which];
        let nr = Arch::Aarch64.number(name).unwrap();
        prop_assert_eq!(run(&program, Arch::Aarch64.audit(), nr, &arguments), rules.verdict(nr, &arguments), "{}", name);
    }
}

#[test]
fn every_comparison_by_hand() {
    let ctx = context(Arch::Aarch64, &[]);
    let program = compile(&rules(EVERY_OP, &ctx).unwrap()).unwrap();
    let call = |name: &str, args: [u64; 6]| {
        run(
            &program,
            Arch::Aarch64.audit(),
            Arch::Aarch64.number(name).unwrap(),
            &args,
        )
    };
    let big = 1u64 << 32;
    assert_eq!(
        call("read", [big, 99, 0, 0, 0, 0]),
        RET_ALLOW,
        "GE holds and NE holds"
    );
    assert_eq!(
        call("read", [big - 1, big + 5, 0, 0, 0, 0]),
        RET_ERRNO | 13,
        "GE fails, the second rule's LE holds"
    );
    assert_eq!(
        call("read", [big, big + 6, 0, 0, 0, 7]),
        EPERM,
        "NE fails and LE fails"
    );
    assert_eq!(
        call("write", [0, 0, 2 * big + 1, 0, 0, 0]),
        RET_ALLOW,
        "GT by the low word"
    );
    assert_eq!(
        call("write", [0, 0, 2 * big, 3 * big - 1, big + 2 + 0xf0, 0]),
        RET_ALLOW,
        "LT and the mask"
    );
    assert_eq!(
        call("write", [0, 0, 2 * big, 3 * big, big + 2, 0]),
        EPERM,
        "LT fails at equality"
    );
    assert_eq!(
        call("write", [0, 0, 2 * big, 0, big + 3, 0]),
        EPERM,
        "the mask fails"
    );
    assert_eq!(call("close", [big + 5, 0, 0, 0, 0, 0]), RET_ALLOW);
    assert_eq!(
        call("close", [5, 0, 0, 0, 0, 0]),
        EPERM,
        "equal in the low word only"
    );
    assert_eq!(call("openat", NONE), RET_ALLOW);
    assert_eq!(call("mount", NONE), EPERM);
}

/// The filter's architecture is the kernel's own name for itself, whatever this binary was built for: an x86-64
/// agent under Rosetta on an arm64 kernel must make arm64 filters (or every container it starts is killed).
#[test]
fn the_filters_architecture_comes_from_the_kernels_name() {
    use super::Arch;
    assert_eq!(Arch::of_machine("aarch64"), Some(Arch::Aarch64));
    assert_eq!(Arch::of_machine("arm64"), Some(Arch::Aarch64));
    assert_eq!(Arch::of_machine("x86_64"), Some(Arch::X86_64));
    assert_eq!(Arch::of_machine("riscv64"), None);
}
