//! A process as `/proc` describes it, read from the text of its files: what `docker top` shows.

use doze_containers_proto::guest::ProcessInfo;

/// The kernel's clock ticks per second as `/proc` counts them (`USER_HZ`): 100 on every architecture Linux
/// runs on, whatever the kernel's own timer does.
const TICKS: u64 = 100;

/// What `/proc/PID/status` says that is used here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The process's id in each process-id namespace it is in, the reader's first, its own last.
    pub ns_pids: Vec<u32>,
    /// Its effective user.
    pub uid: u32,
    /// Its effective group.
    pub gid: u32,
}

/// Reads `/proc/PID/status`. `None` if a line that is needed is not there.
#[must_use]
pub fn status(text: &str) -> Option<Status> {
    let line = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
    };
    // Uid and Gid: real, effective, saved, file system.
    let effective = |key: &str| line(key)?.split_whitespace().nth(1)?.parse::<u32>().ok();
    let ns_pids = line("NSpid")?
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<Vec<u32>, _>>()
        .ok()?;
    Some(Status {
        ns_pids,
        uid: effective("Uid")?,
        gid: effective("Gid")?,
    })
}

/// What becomes of a signal sent to a process, as far as one look can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The process may get it. Every doubt that another look would not settle is this.
    Heard,
    /// The kernel throws it away: the process never knows of it.
    Unheard,
    /// This look cannot tell; another may.
    Unsure,
}

/// The system calls that wait for a signal by hand (`rt_sigtimedwait`: `sigwait`, `sigwaitinfo`), by the numbers a
/// process of this machine's kernel makes them with: its own, and those of its 32-bit programs.
#[cfg(target_arch = "x86_64")]
const SIGWAITS: [i64; 4] = [128, 177, 421, 0x4000_0000 + 523];
#[cfg(not(target_arch = "x86_64"))]
const SIGWAITS: [i64; 3] = [137, 177, 421];

/// What a thread does now, from its `/proc/PID/task/TID/syscall`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Doing {
    /// It waits for a signal by hand, for some signal.
    Sigwait,
    /// It waits in another system call.
    Else,
    /// It runs, or waits outside any system call: the next look finds it elsewhere.
    Moving,
    /// The file could not be read, or not understood.
    Unread,
}

fn doing(syscall: Option<&str>) -> Doing {
    let Some(first) = syscall.and_then(|text| text.split_whitespace().next()) else {
        return Doing::Unread;
    };
    match (first, first.parse::<i64>()) {
        ("running", _) | (_, Ok(-1)) => Doing::Moving,
        (_, Ok(number)) if SIGWAITS.contains(&number) => Doing::Sigwait,
        (_, Ok(_)) => Doing::Else,
        _ => Doing::Unread,
    }
}

/// One look at a process: its `/proc/PID/status` before and after the `syscall` file of each of its threads was read,
/// the first thread's first. `None` for a file that could not be read.
#[derive(Debug, Clone, Copy)]
pub struct Look<'a> {
    /// The status, read first.
    pub before: &'a str,
    /// What each thread does.
    pub threads: &'a [Option<String>],
    /// The status again.
    pub after: &'a str,
}

/// Whether the kernel throws `signal` away when it is sent to that process, so that the process never knows of it.
///
/// It does if the signal is ignored, or if the process is the first of its process-id namespace (a container's is) and
/// has no handler for it: a signal's default action is not taken on such a process, whoever sends it. But not while the
/// first thread has it blocked, for then it may be about to be taken by hand (`sigwait`, `signalfd`).
///
/// Two things make that hard to see from here, and an end that is wrong about it kills a process that was never asked:
///
/// - a thread in `sigwait` reads as one that does NOT block what it waits for (the kernel keeps its true mask in
///   `real_blocked`, which no file shows). So it is asked what each thread does, and one in `sigwait`, for whatever,
///   means heard. The status is read on both sides of that, and a first thread that slept or ran in between, by its count of
///   context switches, tells nothing: it may have been in `sigwait` for the one and out of it for the other;
/// - the C library blocks every signal for the moment it takes to start a thread, so one look at a blocked signal does not
///   say that the program takes it by hand.
#[must_use]
pub fn reach(look: Look<'_>, signal: i32) -> Reach {
    let (before, after) = (mind(look.before, signal), mind(look.after, signal));
    let mut threads = look.threads.iter().map(|text| doing(text.as_deref()));
    let first = threads.next().unwrap_or(Doing::Unread);
    let (mut sigwait, mut settled) = (first == Doing::Sigwait, first == Doing::Else);
    for thread in threads {
        sigwait |= thread == Doing::Sigwait;
        settled &= thread == Doing::Else;
    }
    match (before, after) {
        _ if sigwait || first == Doing::Unread => Reach::Heard,
        (Some(before), Some(after)) if before.thrown && after.thrown => {
            if settled && !before.blocked && before == after {
                Reach::Unheard
            } else {
                Reach::Unsure
            }
        }
        _ => Reach::Heard,
    }
}

/// What a `/proc/PID/status` says of the first thread and one signal.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mind<'a> {
    /// The kernel would throw it away if it were not blocked.
    thrown: bool,
    blocked: bool,
    /// The lines that count its context switches.
    switches: [&'a str; 2],
}

/// `None`: something could not be read, or the signal is one that is always obeyed.
fn mind(status: &str, signal: i32) -> Option<Mind<'_>> {
    // SIGKILL and SIGSTOP.
    if !(1..=64).contains(&signal) || signal == 9 || signal == 19 {
        return None;
    }
    let line = |key: &str| {
        let found = status.lines().find_map(|line| line.strip_prefix(key));
        found?.strip_prefix(':').map(str::trim)
    };
    // The sets are of sixteen hexadecimal digits, the first signal in the lowest bit.
    let has = |key: &str| {
        let set = u64::from_str_radix(line(key)?, 16).ok()?;
        Some(set >> (signal - 1) & 1 == 1)
    };
    let first = line("NSpid")?.split_whitespace().last() == Some("1");
    // A tracer is shown a signal whatever becomes of it.
    let traced = line("TracerPid")? != "0";
    Some(Mind {
        thrown: !traced && (has("SigIgn")? || first && !has("SigCgt")?),
        blocked: has("SigBlk")?,
        switches: [
            line("voluntary_ctxt_switches")?,
            line("nonvoluntary_ctxt_switches")?,
        ],
    })
}

/// What `/proc/PID/stat` says that is used here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    /// The program's name, as the kernel keeps it (15 bytes at most).
    pub name: String,
    /// The state's letter.
    pub state: char,
    /// The parent's process id.
    pub ppid: u32,
    /// The controlling terminal's device number; 0 for none.
    pub tty: u32,
    /// CPU time in user and kernel mode, in ticks.
    pub ticks: u64,
    /// When it started, in ticks after the system did.
    pub started: u64,
}

/// Reads `/proc/PID/stat`. The name is between the first `(` and the LAST `)`: a program may call itself
/// anything, parentheses and spaces included.
#[must_use]
pub fn stat(text: &str) -> Option<Stat> {
    let (open, close) = (text.find('(')?, text.rfind(')')?);
    let name = text.get(open + 1..close)?.to_owned();
    let rest: Vec<&str> = text.get(close + 1..)?.split_whitespace().collect();
    // Counted from the state, which is the third field of the file: parent 4, terminal 7, user time 14,
    // system time 15, start time 22.
    let number = |index: usize| rest.get(index)?.parse::<u64>().ok();
    Some(Stat {
        name,
        state: rest.first()?.chars().next()?,
        ppid: u32::try_from(number(1)?).ok()?,
        // The field is a signed int in the kernel's format; a terminal's number is never negative.
        tty: rest.get(4)?.parse::<i64>().ok()?.try_into().unwrap_or(0),
        ticks: number(11)?.saturating_add(number(12)?),
        started: number(19)?,
    })
}

/// A controlling terminal's name as `ps` prints it, from its device number.
#[must_use]
pub fn tty(device: u32) -> Option<String> {
    if device == 0 {
        return None;
    }
    let major = device >> 8 & 0xfff;
    let minor = device & 0xff | device >> 12 & 0xf_ff00;
    Some(match (major, minor) {
        (136..=143, _) => format!("pts/{}", (major - 136) * 256 + minor),
        (4, 0..=63) => format!("tty{minor}"),
        (4, _) => format!("ttyS{}", minor - 64),
        (5, 1) => "console".to_owned(),
        (229, _) => format!("hvc{minor}"),
        _ => "?".to_owned(),
    })
}

/// A command line from `/proc/PID/cmdline` (arguments, each ended by a NUL). A process without one, a zombie
/// for example, has its name in square brackets, as `ps` prints it. Empty arguments at the very end are not
/// told apart from the padding a rewritten title leaves, and are dropped, as `ps` drops them.
#[must_use]
pub fn command(cmdline: &[u8], name: &str) -> Vec<String> {
    // A program that rewrites its title (postgres, nginx) leaves the rest of the space as NULs.
    let end = cmdline.iter().rposition(|b| *b != 0).map_or(0, |at| at + 1);
    let cmdline = cmdline.get(..end).unwrap_or_default();
    if cmdline.is_empty() {
        return vec![format!("[{name}]")];
    }
    cmdline
        .split(|b| *b == 0)
        .map(|argument| String::from_utf8_lossy(argument).into_owned())
        .collect()
}

/// When the system started, in seconds since the epoch: the `btime` line of `/proc/stat`.
#[must_use]
pub fn boot_time(proc_stat: &str) -> Option<u64> {
    proc_stat
        .lines()
        .find_map(|line| line.strip_prefix("btime ")?.trim().parse().ok())
}

/// One process of a container, from the text of its three files. `None` for a process the container cannot
/// see: one that is in its cgroup and not in its process-id namespace, which is the agent's own helper that
/// waits for a process started with `exec`.
#[must_use]
pub fn info(pid: u32, files: (&str, &str, &[u8]), boot_time: u64) -> Option<ProcessInfo> {
    let (status_text, stat_text, cmdline) = files;
    let status = status(status_text)?;
    let stat = stat(stat_text)?;
    // The reader's namespace is first; the container's is the one right below it.
    let container_pid = *status.ns_pids.get(1)?;
    Some(ProcessInfo {
        pid,
        container_pid,
        ppid: stat.ppid,
        uid: status.uid,
        gid: status.gid,
        state: stat.state.to_string(),
        tty: tty(stat.tty),
        cpu_usec: stat.ticks.saturating_mul(1_000_000 / TICKS),
        start_unix_secs: boot_time.saturating_add(stat.started / TICKS),
        command: command(cmdline, &stat.name),
        stdio: None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const STATUS: &str = "Name:\tpostgres\nUmask:\t0077\nState:\tS (sleeping)\nTgid:\t4242\nNgid:\t0\nPid:\t4242\nPPid:\t4200\nTracerPid:\t0\nUid:\t0\t999\t999\t999\nGid:\t0\t998\t998\t998\nFDSize:\t64\nGroups:\t999 \nNStgid:\t4242\t27\nNSpid:\t4242\t27\nNSpgid:\t4242\t27\nNSsid:\t4200\t1\nVmPeak:\t  218000 kB\n";
    const STAT: &str = "4242 (post) gres: (x) y) S 4200 4242 4200 34816 4242 4194560 1295 0 0 0 250 50 0 0 20 0 1 0 12345 223444992 6843 18446744073709551615 1 1 0 0 0 0 0 4096 16386 0 0 0 17 1 0 0 0 0 0 0 0 0 0 0 0 0 0";

    #[test]
    fn a_process_is_read_from_its_files() {
        let got = info(
            4242,
            (STATUS, STAT, b"postgres\0-c\0max connections=5\0"),
            1_700_000_000,
        )
        .unwrap();
        assert_eq!(
            got,
            ProcessInfo {
                pid: 4242,
                container_pid: 27,
                ppid: 4200,
                uid: 999,
                gid: 998,
                state: "S".into(),
                tty: Some("pts/0".into()),
                cpu_usec: 3_000_000,
                start_unix_secs: 1_700_000_123,
                command: vec!["postgres".into(), "-c".into(), "max connections=5".into()],
                stdio: None,
            }
        );
        // The name may hold anything: it ends at the last parenthesis.
        assert_eq!(stat(STAT).unwrap().name, "post) gres: (x) y");
    }

    #[test]
    fn a_process_the_container_cannot_see_is_left_out() {
        // The agent's helper for an exec: in the cgroup, in the agent's own process-id namespace only.
        let alone = STATUS.replace("NSpid:\t4242\t27", "NSpid:\t4242");
        assert!(info(4242, (&alone, STAT, b""), 0).is_none());
        // A process in a namespace the container made itself is numbered as the container numbers it.
        let nested = STATUS.replace("NSpid:\t4242\t27", "NSpid:\t4242\t27\t1");
        assert_eq!(
            info(4242, (&nested, STAT, b""), 0).unwrap().container_pid,
            27
        );
        // Files that are not what they should be (the process ended while they were read).
        assert!(info(1, ("", STAT, b""), 0).is_none());
        assert!(info(1, (STATUS, "", b""), 0).is_none());
        assert!(info(1, (STATUS, "1 (x) S 1", b""), 0).is_none());
    }

    const TERM: u64 = 1 << 14;

    fn status_of(ns: &str, (blocked, ignored, caught): (u64, u64, u64), slept: u32) -> String {
        format!(
            "Name:\tbun\nTracerPid:\t0\nNSpid:\t{ns}\nSigPnd:\t0000000000000000\nSigBlk:\t{blocked:016x}\n\
             SigIgn:\t{ignored:016x}\nSigCgt:\t{caught:016x}\nvoluntary_ctxt_switches:\t{slept}\n\
             nonvoluntary_ctxt_switches:\t3\n"
        )
    }

    /// A look at a process that does not change meanwhile, whose threads do these.
    fn seen(status: &str, threads: &[&str], signal: i32) -> Reach {
        let threads: Vec<_> = threads
            .iter()
            .map(|t| (*t != "gone").then(|| (*t).to_owned()))
            .collect();
        let look = Look {
            before: status,
            threads: &threads,
            after: status,
        };
        reach(look, signal)
    }

    /// In a wait for something that is no signal, on every architecture: `read` (63, 0 on x86_64).
    const READS: &str = "63 0x3 0xffff 0x100 0x0 0x0 0x0 0xffffe 0xffff8\n";

    /// Every (set, first or not) for SIGTERM: what the kernel does with it, written out.
    #[test]
    fn a_signal_is_unheard_when_the_kernel_throws_it_away() {
        use Reach::{Heard, Unheard, Unsure};
        let table = [
            // The first process of a container (its last id is 1), and another one.
            ((0, 0, 0), Unheard, Heard),
            ((0, 0, TERM), Heard, Heard),
            ((0, TERM, 0), Unheard, Unheard),
            ((TERM, 0, 0), Unsure, Heard),
            ((TERM, 0, TERM), Heard, Heard),
            ((TERM, TERM, 0), Unsure, Unsure),
            ((!TERM, 0, !TERM), Unheard, Heard),
        ];
        for (sets, first, other) in table {
            let of = |ns| seen(&status_of(ns, sets, 7), &[READS], 15);
            assert_eq!(of("4242\t1"), first, "{sets:x?}");
            assert_eq!(of("4242\t27"), other, "{sets:x?}");
            assert_eq!(of("4242"), other, "in the agent's own namespace");
        }
        let deaf = status_of("4242\t1", (0, 0, 0), 7);
        for (signal, is) in [
            (1, Unheard),
            (64, Unheard),
            (9, Heard),
            (19, Heard),
            (0, Heard),
            (-1, Heard),
            (65, Heard),
            (i32::MIN, Heard),
        ] {
            assert_eq!(seen(&deaf, &[READS], signal), is, "{signal}");
        }
    }

    /// A thread in `sigwait` reads as if it did not block what it waits for: init, tini and dumb-init, and every program
    /// behind them, were killed unasked.
    #[test]
    fn a_process_that_may_wait_for_the_signal_by_hand_hears_it() {
        use Reach::{Heard, Unheard, Unsure};
        let deaf = status_of("4242\t1", (0, 0, 0), 7);
        for number in SIGWAITS {
            let waits = format!("{number} 0xffff 0x0 0x0 0x8 0x0 0x0 0xffffe 0xffff8\n");
            assert_eq!(seen(&deaf, &[&waits], 15), Heard, "{number}");
            assert_eq!(seen(&deaf, &[READS, READS, &waits], 15), Heard, "{number}");
        }
        for (threads, is) in [
            (&[READS, READS][..], Unheard),
            (&["running\n"], Unsure),
            (&["-1 0xffffe 0xffff8\n"], Unsure),
            (&[READS, "running\n"], Unsure),
            // A thread that ended meanwhile.
            (&[READS, "gone"], Unsure),
            (&["gone"], Heard),
            (&["gone", READS], Heard),
            (&["what 0x0\n"], Heard),
            (&[""], Heard),
            (&[], Heard),
        ] {
            assert_eq!(seen(&deaf, threads, 15), is, "{threads:?}");
        }
    }

    #[test]
    fn a_process_that_changed_during_the_look_or_cannot_be_read_is_not_unheard() {
        use Reach::{Heard, Unsure};
        let deaf = status_of("4242\t1", (0, 0, 0), 7);
        let both = |before: &str, after: &str| {
            let threads = [Some(READS.to_owned())];
            let look = Look {
                before,
                threads: &threads,
                after,
            };
            reach(look, 15)
        };
        // Out of `sigwait` and in `read` by the time that was asked: its first status says nothing.
        assert_eq!(both(&deaf, &status_of("4242\t1", (0, 0, 0), 8)), Unsure);
        assert_eq!(both(&deaf, &status_of("4242\t1", (TERM, 0, 0), 7)), Unsure);
        assert_eq!(both(&deaf, &status_of("4242\t1", (0, 0, TERM), 7)), Heard);
        assert_eq!(both(&deaf, ""), Heard);
        for (key, value) in [
            ("TracerPid:\t0", "TracerPid:\t77"),
            ("TracerPid:\t0\n", ""),
            ("NSpid:\t4242\t1\n", ""),
            ("SigBlk:\t0", "SigBlk:\tx"),
            ("SigIgn:", "Other:"),
            ("SigCgt:", "Other:"),
            ("nonvoluntary_ctxt_switches:", "Other:"),
        ] {
            let text = deaf.replace(key, value);
            assert_ne!(text, deaf);
            assert_eq!(both(&text, &text), Heard, "without {key:?}");
        }
    }

    #[test]
    fn command_lines_terminals_and_the_boot_time() {
        assert_eq!(command(b"", "kworker/0:1"), ["[kworker/0:1]"]);
        assert_eq!(command(b"sh\0", "sh"), ["sh"]);
        assert_eq!(command(b"sh\0-c\0\0", "sh"), ["sh", "-c"]);
        assert_eq!(command(b"sh\0\0-c\0", "sh"), ["sh", "", "-c"]);
        assert_eq!(
            command(b"postgres: checkpointer \0\0\0\0\0\0\0", "postgres"),
            ["postgres: checkpointer "]
        );
        assert_eq!(command(b"\0\0\0", "gone"), ["[gone]"]);
        assert_eq!(
            command(b"nginx: master process nginx", "nginx"),
            ["nginx: master process nginx"]
        );
        assert_eq!(tty(0), None);
        assert_eq!(tty(34816).unwrap(), "pts/0");
        assert_eq!(tty(34819).unwrap(), "pts/3");
        assert_eq!(tty(136 << 8 | 1 << 20 | 4).unwrap(), "pts/260");
        assert_eq!(tty(4 << 8 | 1).unwrap(), "tty1");
        assert_eq!(tty(4 << 8 | 64).unwrap(), "ttyS0");
        assert_eq!(tty(5 << 8 | 1).unwrap(), "console");
        assert_eq!(tty(229 << 8).unwrap(), "hvc0");
        assert_eq!(tty(1 << 8 | 3).unwrap(), "?");
        assert_eq!(
            boot_time("cpu  1 2 3\nbtime 1764374400\nprocesses 5\n"),
            Some(1_764_374_400)
        );
        assert_eq!(boot_time("cpu 1\n"), None);
    }
}
