//! The cases of `cases.txt` read, their archives built, and answers written as `record-cp.py` writes Docker's.

use doze_containers_proto::guest::PathStat;
use doze_guest::tar::{self, Entry, Event, Kind, Reader};

/// The time every entry of a case's archive has.
const TAR_TIME: i64 = 1_000_000_000;
/// Times from here on are "now": not the fixture's and not an archive's.
const NOW: i64 = 1_577_836_800;

pub(super) enum Step {
    Stat(String),
    Get(String),
    Put {
        path: String,
        flags: Vec<String>,
        tar: Vec<u8>,
    },
    Show(Vec<String>),
}

pub(super) struct Case {
    pub(super) name: String,
    pub(super) on: String,
    pub(super) steps: Vec<Step>,
}

fn when(seconds: i64) -> String {
    if seconds < NOW {
        seconds.to_string()
    } else {
        "now".to_owned()
    }
}

/// One `tar` line of a case as an archive entry, with its content.
fn tar_entry(parts: &[&str]) -> (Entry, Vec<u8>) {
    let owner = |text: &str| {
        let (uid, gid) = text.split_once(':').unwrap();
        (uid.parse().unwrap(), gid.parse().unwrap())
    };
    let mode = |text: &str| u32::from_str_radix(text, 8).unwrap();
    let mut entry = Entry {
        path: parts[1].into(),
        mtime: TAR_TIME,
        ..Entry::default()
    };
    let mut content = Vec::new();
    match parts[0] {
        "symlink" | "hardlink" => {
            let hard = parts[0] == "hardlink";
            entry.kind = if hard { Kind::Hardlink } else { Kind::Symlink };
            entry.link = parts[2].into();
            entry.mode = 0o777;
            let mut rest = parts[3..].iter();
            if hard && let Some(text) = rest.next() {
                entry.mode = mode(text);
            }
            if let Some(text) = rest.next() {
                (entry.uid, entry.gid) = owner(text);
            }
        }
        kind => {
            entry.mode = mode(parts[2]);
            (entry.uid, entry.gid) = owner(parts[3]);
            match kind {
                "file" => {
                    content = format!("{}\n", parts[4]).into_bytes();
                    entry.size = content.len() as u64;
                }
                "dir" => entry.kind = Kind::Dir,
                "fifo" => entry.kind = Kind::Fifo,
                "char" => {
                    entry.kind = Kind::Char;
                    let (major, minor) = parts[4].split_once(',').unwrap();
                    entry.device = (major.parse().unwrap(), minor.parse().unwrap());
                }
                other => panic!("cases.txt: tar {other}"),
            }
        }
    }
    (entry, content)
}

pub(crate) fn build_tar(entries: &[(Entry, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (entry, content) in entries {
        out.extend_from_slice(&tar::header(entry).unwrap());
        out.extend_from_slice(content);
        out.resize(out.len() + tar::padding(content.len() as u64), 0);
    }
    out.extend_from_slice(&tar::END);
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn parse_cases(text: &str) -> Vec<Case> {
    let mut cases: Vec<Case> = Vec::new();
    let mut entries: Vec<(Entry, Vec<u8>)> = Vec::new();
    // A put's archive is complete when the next step (or case) begins.
    fn close(cases: &mut [Case], entries: &mut Vec<(Entry, Vec<u8>)>) {
        if let Some(Step::Put { tar, .. }) = cases.last_mut().and_then(|case| case.steps.last_mut())
        {
            *tar = build_tar(entries);
        }
        entries.clear();
    }
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        if word != "tar" {
            close(&mut cases, &mut entries);
        }
        match word {
            "case" => cases.push(Case {
                name: rest.to_owned(),
                on: "main".to_owned(),
                steps: Vec::new(),
            }),
            "on" => cases.last_mut().unwrap().on = rest.to_owned(),
            "stat" => cases
                .last_mut()
                .unwrap()
                .steps
                .push(Step::Stat(rest.to_owned())),
            "get" => cases
                .last_mut()
                .unwrap()
                .steps
                .push(Step::Get(rest.to_owned())),
            "show" => {
                let paths = rest.split_whitespace().map(str::to_owned).collect();
                cases.last_mut().unwrap().steps.push(Step::Show(paths));
            }
            "put" => {
                let mut parts = rest.split_whitespace().map(str::to_owned);
                let path = parts.next().unwrap();
                cases.last_mut().unwrap().steps.push(Step::Put {
                    path,
                    flags: parts.collect(),
                    tar: Vec::new(),
                });
            }
            "tar" => {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts[0] == "xattr" {
                    let value = match parts[2].strip_prefix("hex:") {
                        Some(digits) => (0..digits.len() / 2)
                            .map(|i| u8::from_str_radix(&digits[2 * i..2 * i + 2], 16).unwrap())
                            .collect(),
                        None => parts[2].as_bytes().to_vec(),
                    };
                    entries
                        .last_mut()
                        .unwrap()
                        .0
                        .xattrs
                        .push((parts[1].into(), value));
                } else {
                    entries.push(tar_entry(&parts));
                }
            }
            other => panic!("cases.txt: {other}"),
        }
    }
    close(&mut cases, &mut entries);
    cases
}

/// The entries of an archive, one line each, as `record-cp.py` writes Docker's.
pub(crate) fn listing(bytes: &[u8]) -> Vec<String> {
    let mut reader = Reader::new();
    let mut input = bytes;
    let mut lines = Vec::new();
    while let Some(event) = reader.next(&mut input).unwrap() {
        let Event::Entry(entry) = event else {
            continue;
        };
        let kind = match entry.kind {
            Kind::File => "file",
            Kind::Dir => "dir",
            Kind::Symlink => "symlink",
            Kind::Hardlink => "hardlink",
            Kind::Char => "char",
            Kind::Block => "block",
            Kind::Fifo => "fifo",
        };
        let slash = if entry.kind == Kind::Dir { "/" } else { "" };
        let mut line = format!(
            "entry {kind} {}{slash} {:o} {}:{} size={} mtime={}",
            String::from_utf8_lossy(&entry.path),
            entry.mode,
            entry.uid,
            entry.gid,
            entry.size,
            when(entry.mtime)
        );
        if matches!(entry.kind, Kind::Symlink | Kind::Hardlink) {
            line += &format!(" -> {}", String::from_utf8_lossy(&entry.link));
        }
        if matches!(entry.kind, Kind::Char | Kind::Block) {
            line += &format!(" dev={},{}", entry.device.0, entry.device.1);
        }
        let mut xattrs = entry.xattrs.clone();
        xattrs.sort();
        for (name, value) in xattrs {
            line += &format!(" xattr {}={}", String::from_utf8_lossy(&name), hex(&value));
        }
        lines.push(line);
    }
    assert!(reader.ended(), "an archive without its end marker");
    lines
}

pub(super) fn stat_line(stat: &PathStat) -> String {
    let directory = stat.mode & 0o170_000 == 0o040_000;
    let size = if directory {
        "-".to_owned()
    } else {
        stat.size.to_string()
    };
    format!(
        "stat name={} size={size} mode={} mtime={} linkTarget={}",
        stat.name,
        stat.go_mode(),
        when(stat.mtime_secs),
        stat.link_target
    )
}
