//! Docker's default system-call filter, compiled from Moby's own profile to classic BPF.
//!
//! `seccomp/default.json` is Moby's profile, vendored unmodified (`seccomp/NOTICE.md` says from where). At each
//! start the child works out which of its rules apply to this container, exactly as Moby's `setupSeccomp` does
//! (a rule may be included or excluded by the container's bounding capabilities, the architecture, and the
//! kernel's version), and compiles the result with [`cbpf::compile`]. Everything here is pure: the same code runs
//! in the unit tests on any system, against a small interpreter, for both architectures.
//!
//! What a system call gets:
//!
//! - **allowed** if a rule that applies allows it, with the rule's conditions on its arguments if it has any
//!   (`clone` without namespace flags, `personality` with five values, `socket` except `AF_VSOCK`);
//! - **`EPERM`** (the profile's default) otherwise, or the errno a rule names (`clone3` gets `ENOSYS`, so that libc
//!   falls back to `clone`, whose flags can be inspected);
//! - **`ENOSYS`** if its number is above every number the profile names on this architecture: a system call
//!   newer than the profile, which a program should take as "not there" and not as "forbidden", as runc does;
//! - the process is **killed** if the call comes in under another architecture's numbering.

pub mod cbpf;
pub mod sysnr_aarch64;
pub mod sysnr_x86_64;
pub mod witness;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_any;

use std::collections::BTreeMap;

use serde::Deserialize;

/// Moby's default profile, as vendored.
pub const DEFAULT_PROFILE: &str = include_str!("../../seccomp/default.json");

/// `SECCOMP_RET_ALLOW`
pub const RET_ALLOW: u32 = 0x7fff_0000;
/// `SECCOMP_RET_KILL_PROCESS`
pub const RET_KILL: u32 = 0x8000_0000;
/// `SECCOMP_RET_ERRNO`, to be or-ed with the errno.
pub const RET_ERRNO: u32 = 0x0005_0000;
/// `ENOSYS`
pub const ENOSYS: u32 = 38;

/// An architecture the filter can be made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    /// 64-bit Arm.
    Aarch64,
    /// 64-bit x86.
    X86_64,
}

impl Arch {
    /// The architecture this binary was built for, if it is one of the two.
    #[must_use]
    pub fn host() -> Option<Self> {
        if cfg!(target_arch = "aarch64") {
            Some(Self::Aarch64)
        } else if cfg!(target_arch = "x86_64") {
            Some(Self::X86_64)
        } else {
            None
        }
    }

    /// The architecture a kernel calls itself by (`uname -m`), if it is one of the two.
    ///
    /// The filter must be made for the KERNEL's architecture, not this binary's: a filter sees a system call
    /// as the kernel numbers it. Under a translator (Rosetta in a Linux VM on a Mac) an x86-64 agent on an
    /// arm64 kernel starts arm64 programs, and x86-64 programs whose calls the kernel sees as arm64 calls too.
    #[must_use]
    pub fn of_machine(machine: &str) -> Option<Self> {
        match machine {
            "aarch64" | "arm64" => Some(Self::Aarch64),
            "x86_64" | "amd64" => Some(Self::X86_64),
            _ => None,
        }
    }

    /// The kernel's `AUDIT_ARCH_*` number, which every system call's record carries.
    #[must_use]
    pub fn audit(self) -> u32 {
        match self {
            Self::Aarch64 => 0xC000_00B7,
            Self::X86_64 => 0xC000_003E,
        }
    }

    /// The name Moby's profile uses for it in `includes.arches`.
    #[must_use]
    pub fn moby_name(self) -> &'static str {
        match self {
            Self::Aarch64 => "arm64",
            Self::X86_64 => "amd64",
        }
    }

    /// Its system calls by name.
    #[must_use]
    pub fn table(self) -> &'static [(&'static str, u32)] {
        match self {
            Self::Aarch64 => sysnr_aarch64::AARCH64,
            Self::X86_64 => sysnr_x86_64::X86_64,
        }
    }

    /// The number of a system call, if this architecture has it.
    #[must_use]
    pub fn number(self, name: &str) -> Option<u32> {
        self.table()
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, number)| *number)
    }
}

/// What decides which rules of the profile apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    /// The architecture.
    pub arch: Arch,
    /// The container's bounding capabilities, by name (`CAP_SYS_ADMIN`).
    pub capabilities: Vec<String>,
    /// The kernel's version: major and minor.
    pub kernel: (u32, u32),
}

/// How an argument is compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compare {
    /// Equal to the value.
    Equal,
    /// Not equal to the value.
    NotEqual,
    /// Greater than the value.
    Greater,
    /// Greater than or equal to the value.
    GreaterEqual,
    /// Less than the value.
    Less,
    /// Less than or equal to the value.
    LessEqual,
    /// Equal to `value_two` once and-ed with the value.
    MaskedEqual,
}

/// One condition on one argument of a system call. All 64 bits are compared, unsigned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Condition {
    /// Which argument, 0 to 5.
    pub index: u8,
    /// How.
    pub op: Compare,
    /// The value (the mask, for [`Compare::MaskedEqual`]).
    pub value: u64,
    /// The second value, for [`Compare::MaskedEqual`].
    pub value_two: u64,
}

impl Condition {
    /// Whether an argument satisfies it.
    #[must_use]
    pub fn holds(&self, argument: u64) -> bool {
        match self.op {
            Compare::Equal => argument == self.value,
            Compare::NotEqual => argument != self.value,
            Compare::Greater => argument > self.value,
            Compare::GreaterEqual => argument >= self.value,
            Compare::Less => argument < self.value,
            Compare::LessEqual => argument <= self.value,
            Compare::MaskedEqual => argument & self.value == self.value_two,
        }
    }
}

/// What the filter does with one system call: the first of `cases` whose conditions all hold gives its return
/// value; if none does, the default.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Verdicts {
    /// Conditions (all must hold; none means always) and the `SECCOMP_RET_*` value.
    pub cases: Vec<(Vec<Condition>, u32)>,
}

/// The profile as it applies to one container: what the compiler compiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    /// The architecture.
    pub arch: Arch,
    /// The return value for a system call no rule names.
    pub default: u32,
    /// The highest system-call number the profile names on this architecture; anything above gets `ENOSYS`.
    pub highest: u32,
    /// The system calls with rules, by number.
    pub calls: BTreeMap<u32, Verdicts>,
}

impl Rules {
    /// What the rules say about one call, worked out the slow, obvious way. The compiled filter must agree with
    /// this for every call; the tests check that it does.
    #[must_use]
    pub fn verdict(&self, number: u32, arguments: &[u64; 6]) -> u32 {
        if number > self.highest {
            return RET_ERRNO | ENOSYS;
        }
        let Some(verdicts) = self.calls.get(&number) else {
            return self.default;
        };
        let holds = |c: &Condition| {
            arguments
                .get(usize::from(c.index))
                .is_some_and(|a| c.holds(*a))
        };
        let case = verdicts
            .cases
            .iter()
            .find(|(conditions, _)| conditions.iter().all(holds));
        case.map_or(self.default, |(_, action)| *action)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    default_action: String,
    #[serde(default)]
    default_errno_ret: Option<u32>,
    syscalls: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    names: Vec<String>,
    action: String,
    #[serde(default)]
    errno_ret: Option<u32>,
    #[serde(default)]
    args: Option<Vec<Arg>>,
    #[serde(default)]
    includes: Option<Filter>,
    #[serde(default)]
    excludes: Option<Filter>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Arg {
    index: u8,
    value: u64,
    #[serde(default)]
    value_two: u64,
    op: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Filter {
    #[serde(default)]
    caps: Option<Vec<String>>,
    #[serde(default)]
    arches: Option<Vec<String>>,
    #[serde(default)]
    min_kernel: Option<String>,
}

fn action(name: &str, errno: Option<u32>) -> Result<u32, String> {
    match name {
        "SCMP_ACT_ALLOW" => Ok(RET_ALLOW),
        "SCMP_ACT_ERRNO" => Ok(RET_ERRNO | (errno.unwrap_or(1) & 0xffff)),
        "SCMP_ACT_KILL" | "SCMP_ACT_KILL_PROCESS" => Ok(RET_KILL),
        other => Err(format!(
            "the seccomp profile has an action this agent does not know: {other}"
        )),
    }
}

fn compare(op: &str) -> Result<Compare, String> {
    Ok(match op {
        "SCMP_CMP_EQ" => Compare::Equal,
        "SCMP_CMP_NE" => Compare::NotEqual,
        "SCMP_CMP_GT" => Compare::Greater,
        "SCMP_CMP_GE" => Compare::GreaterEqual,
        "SCMP_CMP_LT" => Compare::Less,
        "SCMP_CMP_LE" => Compare::LessEqual,
        "SCMP_CMP_MASKED_EQ" => Compare::MaskedEqual,
        other => {
            return Err(format!(
                "the seccomp profile has a comparison this agent does not know: {other}"
            ));
        }
    })
}

/// `"4.8"` as (4, 8).
fn version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split('.').map(|part| part.parse::<u32>().ok());
    Some((parts.next()??, parts.next().flatten().unwrap_or(0)))
}

/// The kernel's version from `uname -r` (`6.18.58`, `6.8.0-117-generic`).
#[must_use]
pub fn kernel_version(release: &str) -> (u32, u32) {
    let digits = |part: &str| {
        part.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap_or(0)
    };
    let mut parts = release.split('.');
    (
        parts.next().map_or(0, digits),
        parts.next().map_or(0, digits),
    )
}

/// Moby's `setupSeccomp`: whether one entry of the profile applies in this context.
fn applies(entry: &Entry, context: &Context) -> bool {
    let has = |cap: &String| context.capabilities.contains(cap);
    let arch = |list: &Vec<String>| list.iter().any(|a| a == context.arch.moby_name());
    let at_least = |min: &String| version(min).is_some_and(|min| context.kernel >= min);
    if let Some(excludes) = &entry.excludes {
        let out = excludes.arches.as_ref().is_some_and(arch)
            || excludes
                .caps
                .as_ref()
                .is_some_and(|caps| caps.iter().any(has))
            || excludes.min_kernel.as_ref().is_some_and(at_least);
        if out {
            return false;
        }
    }
    let Some(includes) = &entry.includes else {
        return true;
    };
    includes
        .arches
        .as_ref()
        .is_none_or(|list| list.is_empty() || arch(list))
        && includes
            .caps
            .as_ref()
            .is_none_or(|caps| caps.iter().all(has))
        && includes.min_kernel.as_ref().is_none_or(at_least)
}

/// Reads a profile in Moby's format and keeps what applies in `context`.
///
/// A system call with an unconditional rule gets that rule alone (an unconditional allow wins over any other):
/// conditions beside it could not change the outcome.
///
/// # Errors
/// Not a profile, or one with an action, comparison or argument index this agent does not know. Nothing is
/// guessed: a profile that cannot be compiled exactly is refused.
pub fn rules(profile: &str, context: &Context) -> Result<Rules, String> {
    let profile: Profile = serde_json::from_str(profile)
        .map_err(|e| format!("the seccomp profile does not parse: {e}"))?;
    let default = action(&profile.default_action, profile.default_errno_ret)?;
    let mut calls: BTreeMap<u32, Verdicts> = BTreeMap::new();
    let mut highest = 0;
    for entry in &profile.syscalls {
        let numbers = entry
            .names
            .iter()
            .filter_map(|name| context.arch.number(name));
        let numbers: Vec<u32> = numbers.collect();
        highest = numbers.iter().copied().fold(highest, u32::max);
        if !applies(entry, context) {
            continue;
        }
        let verdict = action(&entry.action, entry.errno_ret)?;
        let mut conditions = Vec::new();
        for arg in entry.args.iter().flatten() {
            if arg.index > 5 {
                return Err(format!(
                    "the seccomp profile names argument {} of a system call",
                    arg.index
                ));
            }
            conditions.push(Condition {
                index: arg.index,
                op: compare(&arg.op)?,
                value: arg.value,
                value_two: arg.value_two,
            });
        }
        for number in numbers {
            calls
                .entry(number)
                .or_default()
                .cases
                .push((conditions.clone(), verdict));
        }
    }
    for verdicts in calls.values_mut() {
        let always = |wanted: Option<u32>| {
            let found = verdicts
                .cases
                .iter()
                .find(|(c, action)| c.is_empty() && wanted.is_none_or(|w| w == *action));
            found.map(|(_, action)| *action)
        };
        if let Some(action) = always(Some(RET_ALLOW)).or_else(|| always(None)) {
            verdicts.cases = vec![(Vec::new(), action)];
        }
    }
    Ok(Rules {
        arch: context.arch,
        default,
        highest,
        calls,
    })
}

/// The filter for a container, ready for `seccomp(2)`: Moby's default profile as it applies in `context`.
///
/// # Errors
/// As [`rules`] and [`cbpf::compile`].
pub fn default_filter(context: &Context) -> Result<Vec<cbpf::Insn>, String> {
    cbpf::compile(&rules(DEFAULT_PROFILE, context)?)
}
