//! What is asked from inside a container: one shell script, as the recording's own (`net.py`), and its output
//! cut back into sections.

use std::collections::{BTreeMap, BTreeSet};

/// One thing to try to reach.
#[derive(Debug, Clone)]
pub(crate) struct Target {
    /// The recording's label for it.
    pub(crate) label: String,
    /// Where.
    pub(crate) address: String,
    /// The TCP port, or 0 for none.
    pub(crate) port: u16,
    /// Whether to try UDP as well (an NTP question to port 123, which every container answers).
    pub(crate) udp: bool,
}

/// What a container is asked.
#[derive(Debug, Default)]
pub(crate) struct Questions {
    pub(crate) sysctls: Vec<String>,
    /// Keys as the recording has them: `a:name`, `aaaa:name`, `a#2:name`, `ptr:address`.
    pub(crate) lookups: Vec<String>,
    pub(crate) targets: Vec<Target>,
}

fn arpa(address: &str) -> String {
    doze_runspec::net::to_arpa(address.parse().unwrap())
}

/// The script: sections headed `@@name`, then everything that tries to reach something at once, in the
/// background (a path that is closed costs its timeout, and there are many).
pub(crate) fn script(questions: &Questions) -> String {
    let mut lines = vec![
        "sec() { printf '\\n@@%s\\n' \"$1\"; }".to_owned(),
        "sec addr; ip addr show".to_owned(),
        "sec route; ip route show".to_owned(),
        "sec route6; ip -6 route show".to_owned(),
        "sec hosts; cat /etc/hosts".to_owned(),
        "sec resolv; cat /etc/resolv.conf".to_owned(),
        "sec hostname; cat /etc/hostname".to_owned(),
        "sec names; hostname".to_owned(),
    ];
    for key in &questions.sysctls {
        lines.push(format!(
            "sec 'sysctl:{key}'; cat /proc/sys/{} 2>&1",
            key.replace('.', "/")
        ));
    }
    // Everything that waits for an answer runs at once: a question nobody answers costs its timeout, and
    // there are many. (The recording asked one after another; nothing compared here depends on the order.)
    lines.push("mkdir -p /tmp/nm".to_owned());
    let (mut first, mut rest) = (Vec::new(), Vec::new());
    for (at, key) in questions.lookups.iter().enumerate() {
        let (kind, asked) = key.split_once(':').unwrap();
        let kind = kind.split('#').next().unwrap();
        let name = if kind == "ptr" {
            arpa(asked)
        } else {
            asked.to_owned()
        };
        // A name the recording asked for again and again (a shared alias, whose answers change order from
        // one question to the next) is asked for here in the same way: one question after another, and
        // before anything else is asking.
        let again = questions.lookups.contains(&format!("a#2:{asked}")) && kind == "a";
        let line = format!("timeout 6 nslookup -type={kind} '{name}' > /tmp/nm/dns.{at} 2>&1");
        if again {
            first.push(line);
        } else {
            rest.push(format!("{line} &"));
        }
    }
    lines.append(&mut first);
    lines.append(&mut rest);
    for (at, target) in questions.targets.iter().enumerate() {
        let to = &target.address;
        lines.push(format!(
            "( ping -c 1 -W 1 {to} >/dev/null 2>&1; echo $? > /tmp/nm/ping.{at} ) &"
        ));
        if target.port != 0 {
            lines.push(format!(
                "( nc -w 2 {to} {} </dev/null >/dev/null 2>&1; echo $? > /tmp/nm/tcp.{at} ) &",
                target.port
            ));
        }
        if target.udp {
            lines.push(format!("( timeout 2 ntpd -n -q -w -p {to} 2>&1 | grep -q 'reply from'; echo $? > /tmp/nm/udp.{at} ) &"));
        }
    }
    lines.push("wait".to_owned());
    for (at, key) in questions.lookups.iter().enumerate() {
        lines.push(format!("sec 'dns:{key}'; cat /tmp/nm/dns.{at}"));
    }
    for (at, target) in questions.targets.iter().enumerate() {
        for kind in ["ping", "tcp", "udp"] {
            lines.push(format!(
                "[ -f /tmp/nm/{kind}.{at} ] && {{ sec '{kind}:{}'; cat /tmp/nm/{kind}.{at}; }}",
                target.label
            ));
        }
    }
    lines.push("true".to_owned());
    lines.join("\n")
}

/// The sections of a script's output, by name, without the blank lines around them.
pub(crate) fn sections(output: &str) -> BTreeMap<String, String> {
    let mut found: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut current = None;
    for line in output.split('\n') {
        if let Some(name) = line.strip_prefix("@@") {
            current = Some(name.to_owned());
            found.entry(name.to_owned()).or_default();
        } else if let Some(name) = &current {
            found.get_mut(name).unwrap().push(line);
        }
    }
    found
        .into_iter()
        .map(|(name, lines)| (name, lines.join("\n").trim_matches('\n').to_owned()))
        .collect()
}

/// An interface as `ip addr show` prints it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Link {
    pub(crate) name: String,
    pub(crate) mtu: String,
    pub(crate) mac: String,
    /// (address/prefix, scope)
    pub(crate) addresses: Vec<(String, String)>,
}

pub(crate) fn links(text: &str) -> Vec<Link> {
    let mut all: Vec<Link> = Vec::new();
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let head = !line.starts_with(' ')
            && words.first().is_some_and(|w| {
                w.ends_with(':') && w.trim_end_matches(':').parse::<u32>().is_ok()
            });
        if head {
            let name = words[1]
                .trim_end_matches(':')
                .split('@')
                .next()
                .unwrap()
                .to_owned();
            let mtu = words
                .iter()
                .position(|w| *w == "mtu")
                .map(|at| words[at + 1].to_owned())
                .unwrap_or_default();
            all.push(Link {
                name,
                mtu,
                ..Link::default()
            });
            continue;
        }
        let Some(link) = all.last_mut() else { continue };
        match words.first() {
            Some(kind) if kind.starts_with("link/") && words.len() > 1 => {
                link.mac = words[1].to_owned()
            }
            Some(&("inet" | "inet6")) => {
                let scope = words
                    .iter()
                    .position(|w| *w == "scope")
                    .map(|at| words[at + 1].to_owned())
                    .unwrap_or_default();
                link.addresses.push((words[1].to_owned(), scope));
            }
            _ => {}
        }
    }
    all
}

/// What busybox nslookup printed, as `net.py` reads it: who answered, the result, and the addresses or names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Lookup {
    pub(crate) server: String,
    pub(crate) status: String,
    pub(crate) answers: BTreeSet<String>,
    pub(crate) in_order: Vec<String>,
}

pub(crate) fn lookup(text: &str) -> Lookup {
    let server = text
        .lines()
        .find_map(|l| l.strip_prefix("Server:"))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let failed = text.split("can't find ").nth(1).and_then(|rest| {
        let after = rest.split_once(": ")?.1;
        Some(
            after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect::<String>(),
        )
    });
    let body = text.split_once("\n\n").map_or("", |(_, body)| body);
    let mut in_order = Vec::new();
    for line in body.lines() {
        let address = line.strip_prefix("Address").and_then(|rest| {
            let rest = rest.trim_start_matches(|c: char| c == ' ' || c.is_ascii_digit());
            rest.strip_prefix(':')
                .map(|a| a.split_whitespace().next().unwrap_or("").to_owned())
        });
        let name = line
            .split_once("\tname = ")
            .or_else(|| line.split_once(" name = "))
            .map(|(_, n)| n.split_whitespace().next().unwrap_or("").to_owned());
        if let Some(found) = address.or(name) {
            in_order.push(found.trim_end_matches('.').to_owned());
        }
    }
    let status = match failed {
        Some(code) => code,
        None if text.contains("timed out") || text.trim().is_empty() => "timeout".to_owned(),
        None => "NOERROR".to_owned(),
    };
    Lookup {
        server,
        status,
        answers: in_order.iter().cloned().collect(),
        in_order,
    }
}
