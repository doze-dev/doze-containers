//! A filter that tells which architecture the kernel takes a process's system calls to be.
//!
//! The question it answers is the one a translated program raises: when an x86-64 program runs through
//! Rosetta, does `seccomp` see x86-64 system calls or arm64 ones? The filter refuses one chosen system call per
//! architecture with an error number of its own and allows everything else, so the error a program prints for
//! that call names the architecture the kernel saw. The VM test `rosetta` installs it (`doze-guest
//! --seccomp-witness`) around `mkdir`, which is `mkdir` (83) in x86-64's numbering and `mkdirat` (34) in arm64's.

use super::cbpf::{Insn, JEQ, LD_ABS, OFFSET_ARCH, OFFSET_NR, RET_K};
use super::{RET_ALLOW, RET_ERRNO};

/// One line of the witness: under this architecture (`AUDIT_ARCH_*`), this system call gets this error number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    /// The `AUDIT_ARCH_*` value.
    pub audit: u32,
    /// The system call's number in that architecture's numbering.
    pub number: u32,
    /// The error number it is refused with.
    pub errno: u32,
}

/// `EPROTO`, "Protocol error": what the witness answers arm64's `mkdirat`.
pub const SAW_AARCH64: u32 = 71;
/// `EMULTIHOP`, "Multihop attempted": what the witness answers x86-64's `mkdir`.
pub const SAW_X86_64: u32 = 72;

/// The marks the VM test uses: `mkdir(2)` as each of the two architectures makes it.
#[must_use]
pub fn mkdir_marks() -> [Mark; 2] {
    [
        Mark {
            audit: super::Arch::Aarch64.audit(),
            number: 34,
            errno: SAW_AARCH64,
        },
        Mark {
            audit: super::Arch::X86_64.audit(),
            number: 83,
            errno: SAW_X86_64,
        },
    ]
}

/// The filter: four instructions per mark, then "allow".
#[must_use]
pub fn filter(marks: &[Mark]) -> Vec<Insn> {
    let insn = |code, jt, jf, k| Insn { code, jt, jf, k };
    let mut program = Vec::new();
    for mark in marks {
        program.push(insn(LD_ABS, 0, 0, OFFSET_ARCH));
        // Not this architecture: over the three instructions that follow, to the next mark.
        program.push(insn(JEQ, 0, 3, mark.audit));
        program.push(insn(LD_ABS, 0, 0, OFFSET_NR));
        program.push(insn(JEQ, 0, 1, mark.number));
        program.push(insn(RET_K, 0, 0, RET_ERRNO | (mark.errno & 0xffff)));
    }
    program.push(insn(RET_K, 0, 0, RET_ALLOW));
    program
}

#[cfg(test)]
mod tests {
    use super::super::tests::{NONE, run};
    use super::super::{Arch, RET_ALLOW, RET_ERRNO};
    use super::*;

    #[test]
    fn each_architecture_gets_its_own_answer_and_everything_else_passes() {
        let program = filter(&mkdir_marks());
        let (arm, x86) = (Arch::Aarch64.audit(), Arch::X86_64.audit());
        assert_eq!(run(&program, arm, 34, &NONE), RET_ERRNO | SAW_AARCH64);
        assert_eq!(run(&program, x86, 83, &NONE), RET_ERRNO | SAW_X86_64);
        // The same numbers under the other architecture are other calls (fdatasync, pause): allowed.
        assert_eq!(run(&program, arm, 83, &NONE), RET_ALLOW);
        assert_eq!(run(&program, x86, 34, &NONE), RET_ALLOW);
        for number in [0, 1, 33, 35, 82, 84, 221, 59, 500] {
            assert_eq!(run(&program, arm, number, &NONE), RET_ALLOW);
            assert_eq!(run(&program, x86, number, &NONE), RET_ALLOW);
        }
        // A third architecture (32-bit x86) is none of the witness's business.
        assert_eq!(run(&program, 0x4000_0003, 34, &NONE), RET_ALLOW);
        assert_eq!(filter(&[]).len(), 1);
        assert_eq!(Arch::Aarch64.number("mkdirat"), Some(34));
        assert_eq!(Arch::X86_64.number("mkdir"), Some(83));
    }
}
