//! Who holds a port of this machine, where the system says so without privilege: `lsof` (macOS, and a Linux
//! that has it) or `ss` (Linux). Asked only after a bind has failed with "address in use". An unprivileged
//! `lsof` sees the user's own processes; a holder that is somebody else's (or root's) is simply not named.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A process that listens on a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    /// Its process id.
    pub pid: u32,
    /// Its command's name, as the system shows it.
    pub name: String,
}

/// How long either tool may take before it is given up on.
const PATIENCE: Duration = Duration::from_secs(2);

/// The process that holds `port`, if the system names one.
#[must_use]
pub fn holder_of(port: u16, udp: bool) -> Option<Holder> {
    let lsof: Vec<String> = if udp {
        vec![
            "-nP".into(),
            "-b".into(),
            "-w".into(),
            format!("-iUDP:{port}"),
            "-Fpc".into(),
        ]
    } else {
        vec![
            "-nP".into(),
            "-b".into(),
            "-w".into(),
            format!("-iTCP:{port}"),
            "-sTCP:LISTEN".into(),
            "-Fpc".into(),
        ]
    };
    let ss = [
        "-H".to_owned(),
        if udp { "-lunp" } else { "-ltnp" }.to_owned(),
        "sport".to_owned(),
        "=".to_owned(),
        format!(":{port}"),
    ];
    output("lsof", &lsof)
        .and_then(|out| parse_lsof(&out))
        .or_else(|| output("ss", &ss).and_then(|out| parse_ss(&out)))
}

/// A tool's standard output, if it is there, ran and ended in time. Its output is a few lines: it fits the pipe,
/// so it is read after the tool has ended.
fn output(program: &str, args: &[String]) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let until = Instant::now() + PATIENCE;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut text = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut text).ok()?;
    Some(text)
}

/// `lsof -Fpc`: a `p<pid>` line, then a `c<command>` line, then that process's descriptors; the first process.
pub(super) fn parse_lsof(out: &str) -> Option<Holder> {
    let mut lines = out.lines();
    let pid = lines.find_map(|l| l.strip_prefix('p')?.parse().ok())?;
    let name = lines
        .take_while(|l| !l.starts_with('p'))
        .find_map(|l| l.strip_prefix('c'))?;
    Some(Holder {
        pid,
        name: name.to_owned(),
    })
}

/// `ss -H -ltnp`: `... users:(("name",pid=812,fd=6))` on the first line that names one (it names none for a
/// process the caller may not see).
pub(super) fn parse_ss(out: &str) -> Option<Holder> {
    out.lines().find_map(|line| {
        let users = line.split_once("users:((\"")?.1;
        let (name, rest) = users.split_once('"')?;
        let pid = rest.split_once("pid=")?.1;
        let digits = pid.split(|c: char| !c.is_ascii_digit()).next()?;
        Some(Holder {
            pid: digits.parse().ok()?,
            name: name.to_owned(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{Holder, parse_lsof, parse_ss};

    fn holder(pid: u32, name: &str) -> Option<Holder> {
        Some(Holder {
            pid,
            name: name.to_owned(),
        })
    }

    /// As macOS 27's `lsof -nP -b -w -iTCP:7700 -sTCP:LISTEN -Fpc` printed them.
    #[test]
    fn lsof_names_the_first_process() {
        assert_eq!(
            parse_lsof("p812\ncmeilisearch\nf6\n"),
            holder(812, "meilisearch")
        );
        assert_eq!(
            parse_lsof("p1116\ncControlCenter\nf9\nf10\np16174\nc2.1.336\nf22\n"),
            holder(1116, "ControlCenter")
        );
        assert_eq!(parse_lsof(""), None, "nobody it may see holds the port");
        assert_eq!(
            parse_lsof("p812\nf6\n"),
            None,
            "a process with no name line"
        );
        assert_eq!(
            parse_lsof("p812\nf6\np9\ncother\n"),
            None,
            "never another's name"
        );
        assert_eq!(parse_lsof("lsof: no such option\n"), None);
    }

    /// As Ubuntu 24.04's `ss -H -ltnp sport = :7700` printed them.
    #[test]
    fn ss_names_the_process_when_it_may_see_it() {
        let seen = "LISTEN 0      4096       127.0.0.1:7700 0.0.0.0:* users:((\"meilisearch\",pid=812,fd=17))\n";
        assert_eq!(parse_ss(seen), holder(812, "meilisearch"));
        let unseen = "LISTEN 0      4096         0.0.0.0:22    0.0.0.0:*                                     \n";
        assert_eq!(parse_ss(unseen), None);
        assert_eq!(parse_ss(""), None);
        let second = format!("{unseen}{seen}");
        assert_eq!(parse_ss(&second), holder(812, "meilisearch"));
    }
}
