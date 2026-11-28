//! The device controller of cgroup v2: an eBPF program, written out by hand from the plan's device rules.
//!
//! cgroup v2 has no `devices.allow` file. The kernel asks a program of type `BPF_PROG_TYPE_CGROUP_DEVICE`,
//! attached to the cgroup, about every open and every `mknod` of a device node by a process in it: the program
//! gets the device's type, its numbers and the access wanted, and returns 1 to allow or 0 to refuse (`EPERM`).
//! [`program`] writes that program: one short block per [`DeviceRule`], tried in order, the first that matches
//! allows, and the end refuses. This is the shape runc's own generator emits. It is pure, so the decisions are
//! tested on any system with [`run`], a small interpreter of the eight opcodes used.

use doze_runspec::{DeviceKind, DeviceRule};

/// One eBPF instruction (`struct bpf_insn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Insn {
    /// The operation.
    pub code: u8,
    /// The destination register.
    pub dst: u8,
    /// The source register.
    pub src: u8,
    /// A jump or memory offset.
    pub off: i16,
    /// The immediate operand.
    pub imm: i32,
}

impl Insn {
    /// The instruction as the kernel reads it: 8 bytes, native byte order.
    #[must_use]
    pub fn bytes(self) -> [u8; 8] {
        let [o0, o1] = self.off.to_ne_bytes();
        let [i0, i1, i2, i3] = self.imm.to_ne_bytes();
        [
            self.code,
            (self.src << 4) | (self.dst & 0x0f),
            o0,
            o1,
            i0,
            i1,
            i2,
            i3,
        ]
    }
}

/// `BPF_LDX | BPF_MEM | BPF_W`: `dst = *(u32 *)(src + off)`
pub const LDX_W: u8 = 0x61;
/// `BPF_ALU | BPF_MOV | BPF_X`: `dst = src`, 32 bits
pub const MOV_X: u8 = 0xbc;
/// `BPF_ALU | BPF_MOV | BPF_K`: `dst = imm`, 32 bits
pub const MOV_K: u8 = 0xb4;
/// `BPF_ALU | BPF_AND | BPF_K`
pub const AND_K: u8 = 0x54;
/// `BPF_ALU | BPF_RSH | BPF_K`
pub const RSH_K: u8 = 0x74;
/// `BPF_JMP | BPF_JNE | BPF_K`: skip `off` instructions if `dst != imm`
pub const JNE_K: u8 = 0x55;
/// `BPF_JMP | BPF_EXIT`
pub const EXIT: u8 = 0x95;

/// `BPF_DEVCG_DEV_BLOCK`
pub const DEV_BLOCK: u32 = 1;
/// `BPF_DEVCG_DEV_CHAR`
pub const DEV_CHAR: u32 = 2;
/// `BPF_DEVCG_ACC_MKNOD`
pub const ACC_MKNOD: u32 = 1;
/// `BPF_DEVCG_ACC_READ`
pub const ACC_READ: u32 = 2;
/// `BPF_DEVCG_ACC_WRITE`
pub const ACC_WRITE: u32 = 4;

const fn insn(code: u8, dst: u8, src: u8, off: i16, imm: i32) -> Insn {
    Insn {
        code,
        dst,
        src,
        off,
        imm,
    }
}

fn signed(value: u32) -> i32 {
    i32::from_ne_bytes(value.to_ne_bytes())
}

/// The access bits a rule allows.
#[must_use]
pub fn access(rule: &DeviceRule) -> u32 {
    let bit = |on: bool, bit: u32| if on { bit } else { 0 };
    bit(rule.mknod, ACC_MKNOD) | bit(rule.read, ACC_READ) | bit(rule.write, ACC_WRITE)
}

/// One rule: every check that fails jumps past the rule's "allow".
fn rule_block(rule: &DeviceRule) -> Vec<Insn> {
    let kind = match rule.kind {
        DeviceKind::Block => DEV_BLOCK,
        DeviceKind::Char => DEV_CHAR,
    };
    // Registers: r2 the type, r3 the access wanted, r4 the major, r5 the minor; r1 is free after the loads.
    let mut checks = vec![insn(JNE_K, 2, 0, 0, signed(kind))];
    let refused = !access(rule) & (ACC_MKNOD | ACC_READ | ACC_WRITE);
    if refused != 0 {
        // Any wanted access the rule does not give: no match.
        checks.push(insn(MOV_X, 1, 3, 0, 0));
        checks.push(insn(AND_K, 1, 0, 0, signed(refused)));
        checks.push(insn(JNE_K, 1, 0, 0, 0));
    }
    if let Some(major) = rule.major {
        checks.push(insn(JNE_K, 4, 0, 0, signed(major)));
    }
    if let Some(minor) = rule.minor {
        checks.push(insn(JNE_K, 5, 0, 0, signed(minor)));
    }
    // The two instructions of "allow" follow the checks; a failed check lands after them.
    let end = checks.len() + 2;
    let mut block: Vec<Insn> = Vec::with_capacity(end);
    for (at, mut check) in checks.into_iter().enumerate() {
        if check.code == JNE_K {
            check.off = i16::try_from(end - at - 1).unwrap_or(i16::MAX);
        }
        block.push(check);
    }
    block.push(insn(MOV_K, 0, 0, 0, 1));
    block.push(insn(EXIT, 0, 0, 0, 0));
    block
}

/// The program for a list of rules: allow what a rule allows, refuse the rest. With no rules it refuses every
/// device (a caller that wants no filter attaches none).
#[must_use]
pub fn program(rules: &[DeviceRule]) -> Vec<Insn> {
    let mut code = vec![
        // struct bpf_cgroup_dev_ctx { u32 access_type; u32 major; u32 minor; }: the type is the low 16 bits of
        // the first word and the access the high 16.
        insn(LDX_W, 2, 1, 0, 0),
        insn(AND_K, 2, 0, 0, 0xffff),
        insn(LDX_W, 3, 1, 0, 0),
        insn(RSH_K, 3, 0, 0, 16),
        insn(LDX_W, 4, 1, 4, 0),
        insn(LDX_W, 5, 1, 8, 0),
    ];
    code.extend(rules.iter().flat_map(rule_block));
    code.push(insn(MOV_K, 0, 0, 0, 0));
    code.push(insn(EXIT, 0, 0, 0, 0));
    code
}

/// The program as bytes for `bpf(2)`.
#[must_use]
pub fn bytes(program: &[Insn]) -> Vec<u8> {
    program.iter().flat_map(|insn| insn.bytes()).collect()
}

/// Runs a program of the opcodes above over one question, as the kernel would: `Some(true)` allows,
/// `Some(false)` refuses, and `None` means the program is not one [`program`] could have written (an unknown
/// opcode, a jump out of it, no exit).
#[must_use]
pub fn run(program: &[Insn], kind: u32, major: u32, minor: u32, wanted: u32) -> Option<bool> {
    let context = [(wanted << 16) | kind, major, minor];
    let mut registers = [0u32; 6];
    let mut pc = 0usize;
    for _ in 0..=program.len() {
        let insn = program.get(pc)?;
        let (dst, src) = (usize::from(insn.dst), usize::from(insn.src));
        let imm = u32::from_ne_bytes(insn.imm.to_ne_bytes());
        let mut next = pc + 1;
        match insn.code {
            LDX_W if src == 1 => {
                let word = usize::try_from(insn.off).ok()? / 4;
                *registers.get_mut(dst)? = *context.get(word)?;
            }
            MOV_X => *registers.get_mut(dst)? = *registers.get(src)?,
            MOV_K => *registers.get_mut(dst)? = imm,
            AND_K => *registers.get_mut(dst)? &= imm,
            RSH_K => *registers.get_mut(dst)? >>= imm,
            JNE_K => {
                if *registers.get(dst)? != imm {
                    next += usize::try_from(insn.off).ok()?;
                }
            }
            EXIT => return registers.first().map(|r0| *r0 == 1),
            _ => return None,
        }
        pc = next;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use doze_runspec::{ContainerRequest, Facts, Host, RunPlan};

    fn default_rules() -> Vec<DeviceRule> {
        let image = doze_oci::ImageConfig::parse(br#"{"config":{"Cmd":["sh"]}}"#).unwrap();
        RunPlan::new(
            &image,
            &ContainerRequest::default(),
            &Host::default(),
            Facts::default(),
        )
        .unwrap()
        .devices
    }

    const RW: u32 = ACC_READ | ACC_WRITE;

    #[test]
    fn the_default_rules_decide_as_runc_would() {
        let program = program(&default_rules());
        // (type, major, minor, access wanted) -> allowed
        let table = [
            // The standard nodes: everything.
            (DEV_CHAR, 1, 3, RW, true),             // /dev/null
            (DEV_CHAR, 1, 5, ACC_READ, true),       // /dev/zero
            (DEV_CHAR, 1, 7, ACC_WRITE, true),      // /dev/full
            (DEV_CHAR, 1, 8, ACC_READ, true),       // /dev/random
            (DEV_CHAR, 1, 9, RW | ACC_MKNOD, true), // /dev/urandom
            (DEV_CHAR, 5, 0, RW, true),             // /dev/tty
            (DEV_CHAR, 5, 1, RW, true),             // /dev/console
            (DEV_CHAR, 5, 2, RW, true),             // /dev/ptmx
            (DEV_CHAR, 136, 0, RW, true),           // /dev/pts/0
            (DEV_CHAR, 136, 4095, RW, true),        // any pseudo-terminal
            // Any node may be made; making is not opening.
            (DEV_BLOCK, 254, 0, ACC_MKNOD, true), // a layer disk's node
            (DEV_CHAR, 1, 1, ACC_MKNOD, true),    // /dev/mem's node
            (DEV_CHAR, 229, 1, ACC_MKNOD, true),  // the control console's node
            // And nothing else may be opened.
            (DEV_BLOCK, 254, 0, ACC_READ, false), // another image's layer disk
            (DEV_BLOCK, 254, 16, RW, false),
            (DEV_BLOCK, 254, 0, ACC_READ | ACC_MKNOD, false),
            (DEV_CHAR, 1, 1, ACC_READ, false),    // /dev/mem
            (DEV_CHAR, 1, 2, ACC_READ, false),    // /dev/kmem
            (DEV_CHAR, 1, 4, RW, false),          // /dev/port
            (DEV_CHAR, 1, 11, ACC_WRITE, false),  // /dev/kmsg
            (DEV_CHAR, 229, 0, ACC_WRITE, false), // hvc0
            (DEV_CHAR, 229, 1, RW, false),        // hvc1: the control console
            (DEV_CHAR, 10, 229, RW, false),       // /dev/fuse
            (DEV_CHAR, 10, 200, RW, false),       // /dev/net/tun
            (DEV_CHAR, 4, 0, RW, false),          // a virtual console
            (DEV_CHAR, 137, 0, RW, false),        // next to the pts major
            (DEV_CHAR, 5, 3, RW, false),
            (DEV_BLOCK, 1, 3, RW, false), // /dev/null's numbers as a block device
            (DEV_BLOCK, 136, 0, ACC_READ, false),
            (3, 1, 3, RW, false), // a type that does not exist
            (0, 1, 3, RW, false),
        ];
        for (kind, major, minor, wanted, allowed) in table {
            assert_eq!(
                run(&program, kind, major, minor, wanted),
                Some(allowed),
                "type {kind} {major}:{minor} access {wanted}"
            );
        }
    }

    /// The obvious meaning of the rules, to hold the program against.
    fn expected(rules: &[DeviceRule], kind: u32, major: u32, minor: u32, wanted: u32) -> bool {
        rules.iter().any(|rule| {
            let rule_kind = if rule.kind == DeviceKind::Block {
                DEV_BLOCK
            } else {
                DEV_CHAR
            };
            rule_kind == kind
                && wanted & !access(rule) == 0
                && rule.major.is_none_or(|m| m == major)
                && rule.minor.is_none_or(|m| m == minor)
        })
    }

    #[test]
    fn every_question_about_the_default_rules_and_about_odd_ones() {
        let odd = vec![
            DeviceRule {
                kind: DeviceKind::Block,
                major: Some(8),
                minor: None,
                read: true,
                write: false,
                mknod: false,
            },
            DeviceRule {
                kind: DeviceKind::Char,
                major: None,
                minor: Some(7),
                read: false,
                write: true,
                mknod: true,
            },
            DeviceRule {
                kind: DeviceKind::Char,
                major: Some(u32::MAX),
                minor: Some(0x8000_0000),
                read: true,
                write: true,
                mknod: true,
            },
        ];
        for rules in [default_rules(), odd, Vec::new()] {
            let program = program(&rules);
            for kind in 0..4 {
                for major in [0, 1, 5, 8, 10, 136, 137, 229, 254, u32::MAX] {
                    for minor in [0, 1, 2, 3, 5, 7, 8, 9, 16, 200, 0x8000_0000] {
                        for wanted in 0..8 {
                            let got = run(&program, kind, major, minor, wanted);
                            assert_eq!(
                                got,
                                Some(expected(&rules, kind, major, minor, wanted)),
                                "type {kind} {major}:{minor} access {wanted}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_program_decodes_to_one_block_per_rule() {
        let rules = default_rules();
        let program = program(&rules);
        // The header; two mknod-only rules of 6; eight nodes of 5; the pts major of 4; the refusal.
        assert_eq!(program.len(), 6 + 2 * 6 + 8 * 5 + 4 + 2);
        assert_eq!(
            program.iter().filter(|i| i.code == EXIT).count(),
            rules.len() + 1
        );
        // Every jump lands inside the program, on the instruction after an exit (the next rule or the refusal).
        for (at, insn) in program.iter().enumerate().filter(|(_, i)| i.code == JNE_K) {
            let target = at + 1 + usize::try_from(insn.off).unwrap();
            assert!(target < program.len(), "jump at {at}");
            assert_eq!(
                program[target - 1].code,
                EXIT,
                "jump at {at} lands at the start of a block"
            );
        }
        // The last rule, `c 136:* rwm`, as instructions; and the bytes the kernel gets for one of them.
        let n = program.len();
        assert_eq!(
            &program[n - 6..n - 2],
            &[
                insn(JNE_K, 2, 0, 3, 2),
                insn(JNE_K, 4, 0, 2, 136),
                insn(MOV_K, 0, 0, 0, 1),
                insn(EXIT, 0, 0, 0, 0)
            ]
        );
        assert_eq!(
            insn(JNE_K, 4, 0, 2, 136).bytes(),
            [0x55, 0x04, 2, 0, 136, 0, 0, 0]
        );
        assert_eq!(
            insn(LDX_W, 4, 1, 4, 0).bytes(),
            [0x61, 0x14, 4, 0, 0, 0, 0, 0]
        );
        assert_eq!(bytes(&program).len(), 8 * n);
        // A damaged program is not mistaken for a decision.
        let mut broken = program.clone();
        broken.truncate(n - 1);
        assert_eq!(run(&broken, DEV_CHAR, 99, 99, ACC_READ), None);
    }
}
