//! [`Rules`] as a classic-BPF program for `seccomp(2)`.
//!
//! The program checks the architecture, loads the system-call number, and finds it by **binary search** over the
//! number line cut into intervals that share a verdict (a run of allowed numbers is one interval), so a call
//! costs about eight comparisons however long the allow list is. A system call with conditions on its arguments
//! jumps to its own block after the tree. The kernel's limit is 4096 instructions; the default profile comes to a
//! few hundred.

use crate::seccomp::{Compare, Condition, ENOSYS, RET_ERRNO, RET_KILL, Rules};

/// One classic-BPF instruction (`struct sock_filter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Insn {
    /// The operation.
    pub code: u16,
    /// How far to jump if the comparison holds.
    pub jt: u8,
    /// How far to jump if it does not.
    pub jf: u8,
    /// The operand.
    pub k: u32,
}

/// The most instructions the kernel takes (`BPF_MAXINSNS`).
pub const MAX_INSNS: usize = 4096;

/// `BPF_LD | BPF_W | BPF_ABS`: load a 32-bit word of the record.
pub const LD_ABS: u16 = 0x20;
/// `BPF_ALU | BPF_AND | BPF_K`
pub const AND_K: u16 = 0x54;
/// `BPF_JMP | BPF_JA`
pub const JA: u16 = 0x05;
/// `BPF_JMP | BPF_JEQ | BPF_K`
pub const JEQ: u16 = 0x15;
/// `BPF_JMP | BPF_JGT | BPF_K`
pub const JGT: u16 = 0x25;
/// `BPF_JMP | BPF_JGE | BPF_K`
pub const JGE: u16 = 0x35;
/// `BPF_RET | BPF_K`
pub const RET_K: u16 = 0x06;

/// Where the system-call number is in `struct seccomp_data`.
pub const OFFSET_NR: u32 = 0;
/// Where the architecture is.
pub const OFFSET_ARCH: u32 = 4;
/// Where argument 0 starts; each is 8 bytes, low word first on both architectures.
pub const OFFSET_ARGS: u32 = 16;

impl Insn {
    const fn new(code: u16, jt: u8, jf: u8, k: u32) -> Self {
        Self { code, jt, jf, k }
    }

    /// The instruction as the kernel reads it: 8 bytes, native byte order.
    #[must_use]
    pub fn bytes(self) -> [u8; 8] {
        let (code, k) = (self.code.to_ne_bytes(), self.k.to_ne_bytes());
        let [c0, c1] = code;
        let [k0, k1, k2, k3] = k;
        [c0, c1, self.jt, self.jf, k0, k1, k2, k3]
    }
}

/// Where a system-call number leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// Straight to a return value.
    Return(u32),
    /// To the block of a system call with conditions (its index among the blocks).
    Block(usize),
}

/// An instruction of the search tree, before the blocks' places are known.
#[derive(Debug, Clone, Copy)]
enum Draft {
    Done(Insn),
    /// A jump to the start of a block.
    ToBlock(usize),
}

/// The number line as intervals: each starts at its number and runs to the next one's start.
fn intervals(rules: &Rules) -> (Vec<(u32, Target)>, Vec<u32>) {
    let mut cut: Vec<(u32, Target)> = Vec::new();
    let mut blocks = Vec::new();
    let mut push = |start: u32, target: Target| {
        if cut
            .last()
            .is_none_or(|(_, last)| *last != target || matches!(target, Target::Block(_)))
        {
            cut.push((start, target));
        }
    };
    for number in 0..=rules.highest {
        let target = match rules.calls.get(&number).map(|v| v.cases.as_slice()) {
            None => Target::Return(rules.default),
            Some([(conditions, action)]) if conditions.is_empty() => Target::Return(*action),
            Some(_) => {
                blocks.push(number);
                Target::Block(blocks.len() - 1)
            }
        };
        push(number, target);
    }
    if let Some(above) = rules.highest.checked_add(1) {
        push(above, Target::Return(RET_ERRNO | ENOSYS));
    }
    (cut, blocks)
}

/// The search over `intervals`: at each node, "is the number at or past the middle interval's start?".
fn tree(intervals: &[(u32, Target)]) -> Vec<Draft> {
    match intervals {
        [] => vec![Draft::Done(Insn::new(RET_K, 0, 0, RET_KILL))],
        [(_, Target::Return(value))] => vec![Draft::Done(Insn::new(RET_K, 0, 0, *value))],
        [(_, Target::Block(block))] => vec![Draft::ToBlock(*block)],
        _ => {
            let (left, right) = intervals.split_at(intervals.len() / 2);
            let pivot = right.first().map_or(0, |(start, _)| *start);
            let (left, right) = (tree(left), tree(right));
            let mut code = Vec::with_capacity(left.len() + right.len() + 2);
            match u8::try_from(left.len()) {
                // The left half is short enough to hop over.
                Ok(hop) => code.push(Draft::Done(Insn::new(JGE, hop, 0, pivot))),
                Err(_) => {
                    let far = u32::try_from(left.len()).unwrap_or(u32::MAX);
                    code.push(Draft::Done(Insn::new(JGE, 0, 1, pivot)));
                    code.push(Draft::Done(Insn::new(JA, 0, 0, far)));
                }
            }
            code.extend(left);
            code.extend(right);
            code
        }
    }
}

/// Which way a check sends a call that fails its condition.
#[derive(Clone, Copy, PartialEq)]
enum Fail {
    Never,
    IfTrue,
    IfFalse,
}

fn low(value: u64) -> u32 {
    u32::try_from(value & 0xffff_ffff).unwrap_or(0)
}

fn high(value: u64) -> u32 {
    u32::try_from(value >> 32).unwrap_or(0)
}

/// The checks of one condition. A call that passes falls out of the end; one that fails leaves by a `Fail` jump.
fn condition(c: &Condition) -> Vec<(Insn, Fail)> {
    let at = OFFSET_ARGS + 8 * u32::from(c.index);
    let (load_high, load_low) = (Insn::new(LD_ABS, 0, 0, at + 4), Insn::new(LD_ABS, 0, 0, at));
    let (vh, vl) = (high(c.value), low(c.value));
    let plain = |insn| (insn, Fail::Never);
    match c.op {
        Compare::Equal => vec![
            plain(load_high),
            (Insn::new(JEQ, 0, 0, vh), Fail::IfFalse),
            plain(load_low),
            (Insn::new(JEQ, 0, 0, vl), Fail::IfFalse),
        ],
        Compare::NotEqual => vec![
            plain(load_high),
            // Different high words: it is not equal, hop over the low check.
            plain(Insn::new(JEQ, 0, 2, vh)),
            plain(load_low),
            (Insn::new(JEQ, 0, 0, vl), Fail::IfTrue),
        ],
        Compare::MaskedEqual => vec![
            plain(load_high),
            plain(Insn::new(AND_K, 0, 0, vh)),
            (Insn::new(JEQ, 0, 0, high(c.value_two)), Fail::IfFalse),
            plain(load_low),
            plain(Insn::new(AND_K, 0, 0, vl)),
            (Insn::new(JEQ, 0, 0, low(c.value_two)), Fail::IfFalse),
        ],
        // High word greater: it passes, hop over the rest. Less: it fails. Equal: the low words decide.
        Compare::Greater | Compare::GreaterEqual => {
            let last = if c.op == Compare::Greater { JGT } else { JGE };
            vec![
                plain(load_high),
                plain(Insn::new(JGT, 3, 0, vh)),
                (Insn::new(JEQ, 0, 0, vh), Fail::IfFalse),
                plain(load_low),
                (Insn::new(last, 0, 0, vl), Fail::IfFalse),
            ]
        }
        // High word greater: it fails. Less: it passes, hop over the rest. Equal: the low words decide.
        Compare::Less | Compare::LessEqual => {
            let last = if c.op == Compare::Less { JGE } else { JGT };
            vec![
                plain(load_high),
                (Insn::new(JGT, 0, 0, vh), Fail::IfTrue),
                plain(Insn::new(JEQ, 0, 2, vh)),
                plain(load_low),
                (Insn::new(last, 0, 0, vl), Fail::IfTrue),
            ]
        }
    }
}

/// The block of one system call: each case's checks and its return, then the default.
fn block(cases: &[(Vec<Condition>, u32)], default: u32) -> Result<Vec<Insn>, String> {
    let mut code = Vec::new();
    for (conditions, action) in cases {
        let checks: Vec<(Insn, Fail)> = conditions.iter().flat_map(condition).collect();
        // A failed check jumps past this case's return, to the next case.
        let end = checks.len() + 1;
        for (at, (mut insn, fail)) in checks.into_iter().enumerate() {
            let hop = u8::try_from(end - at - 1)
                .map_err(|_| "a seccomp rule has too many conditions".to_owned())?;
            match fail {
                Fail::Never => {}
                Fail::IfTrue => insn.jt = hop,
                Fail::IfFalse => insn.jf = hop,
            }
            code.push(insn);
        }
        code.push(Insn::new(RET_K, 0, 0, *action));
    }
    code.push(Insn::new(RET_K, 0, 0, default));
    Ok(code)
}

/// Compiles the rules.
///
/// # Errors
/// A program over the kernel's limit of [`MAX_INSNS`] instructions, or a rule with more conditions than a short
/// jump spans.
pub fn compile(rules: &Rules) -> Result<Vec<Insn>, String> {
    let (cut, numbers) = intervals(rules);
    let mut blocks = Vec::with_capacity(numbers.len());
    for number in &numbers {
        let cases = rules
            .calls
            .get(number)
            .map_or(&[][..], |v| v.cases.as_slice());
        blocks.push(block(cases, rules.default)?);
    }
    let head = [
        Insn::new(LD_ABS, 0, 0, OFFSET_ARCH),
        Insn::new(JEQ, 1, 0, rules.arch.audit()),
        Insn::new(RET_K, 0, 0, RET_KILL),
        Insn::new(LD_ABS, 0, 0, OFFSET_NR),
    ];
    let search = tree(&cut);
    let mut starts = Vec::with_capacity(blocks.len());
    let mut next = head.len() + search.len();
    for block in &blocks {
        starts.push(next);
        next += block.len();
    }
    let mut program: Vec<Insn> = head.to_vec();
    for draft in search {
        let at = program.len();
        program.push(match draft {
            Draft::Done(insn) => insn,
            Draft::ToBlock(block) => {
                let start = starts.get(block).copied().unwrap_or(at + 1);
                let far = u32::try_from(start.saturating_sub(at + 1))
                    .map_err(|_| "a seccomp jump is too far".to_owned())?;
                Insn::new(JA, 0, 0, far)
            }
        });
    }
    program.extend(blocks.into_iter().flatten());
    if program.len() > MAX_INSNS {
        return Err(format!(
            "the seccomp filter has {} instructions; the kernel takes {MAX_INSNS}",
            program.len()
        ));
    }
    Ok(program)
}
