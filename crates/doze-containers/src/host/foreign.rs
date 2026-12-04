//! Another program's firewall that drops forwarded traffic, and the engine's way through it.
//!
//! Every base chain on the forward hook sees each forwarded packet, and an accept in one table is not final: a
//! drop in another wins. Docker sets iptables' `FORWARD` policy to drop the first time it starts (and leaves it
//! so when it stops); ufw has it by default. The engine's containers would then reach nothing outside. Docker's
//! documented place for other programs' rules is its `DOCKER-USER` chain; without Docker, the top of `FORWARD`.
//! Two rules, with the host's own `iptables` (so iptables-nft and iptables-legacy hosts alike keep tables their
//! tools understand), for every engine bridge at once (`dz+` is `dzc0` and every `dz-...`): what leaves an engine
//! bridge, and replies coming back to one. Nothing new is let into a container: the engine's own forward chain
//! judges that, as before.

use std::process::Command;

/// The rules, as `iptables` arguments after the chain.
pub const RULES: [&[&str]; 3] = [
    &["-i", "dz+", "-j", "ACCEPT"],
    // A published port the kernel translated into a container (the agent's `doze_containers_ports` table).
    &[
        "-o",
        "dz+",
        "-m",
        "conntrack",
        "--ctstate",
        "DNAT",
        "-j",
        "ACCEPT",
    ],
    &[
        "-o",
        "dz+",
        "-m",
        "conntrack",
        "--ctstate",
        "RELATED,ESTABLISHED",
        "-j",
        "ACCEPT",
    ],
];

fn iptables(args: &[&str]) -> Option<(bool, String)> {
    let out = Command::new("iptables")
        .arg("-w")
        .args(args)
        .output()
        .ok()?;
    Some((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    ))
}

/// Whether a `FORWARD` listing (`iptables -S FORWARD`) drops what it does not know: its policy, or a last
/// rule that drops or rejects everything.
#[must_use]
pub fn drops(listing: &str) -> bool {
    let policy = listing.lines().any(|l| l.trim() == "-P FORWARD DROP");
    let last = listing
        .lines()
        .rfind(|l| l.starts_with("-A FORWARD"))
        .unwrap_or_default();
    policy || last == "-A FORWARD -j DROP" || last.starts_with("-A FORWARD -j REJECT")
}

/// The chain the rules go in, if any must: `DOCKER-USER` when Docker made it, else `FORWARD` when it drops;
/// `None` when nothing drops or there is no `iptables`.
#[must_use]
pub fn chain() -> Option<&'static str> {
    let (ok, listing) = iptables(&["-S", "FORWARD"])?;
    if !ok || !drops(&listing) {
        return None;
    }
    if listing.contains("-j DOCKER-USER") {
        Some("DOCKER-USER")
    } else {
        Some("FORWARD")
    }
}

/// Puts the rules in where they are needed and not there yet. Says what it did, for the daemon's log.
#[must_use]
pub fn let_through() -> Option<String> {
    let chain = chain()?;
    let mut added = 0;
    for rule in RULES.iter().rev() {
        let check: Vec<&str> = [&["-C", chain][..], rule].concat();
        if iptables(&check).is_some_and(|(present, _)| !present) {
            let insert: Vec<&str> = [&["-I", chain, "1"][..], rule].concat();
            if iptables(&insert).is_some_and(|(ok, _)| ok) {
                added += 1;
            }
        }
    }
    (added > 0).then(|| {
        format!(
            "iptables' FORWARD drops what it does not know (Docker or ufw): {added} rule(s) added to {chain} for the engine's bridges (dz+)"
        )
    })
}

/// Takes the rules out again, from both places: the engine is stopping for good.
pub fn withdraw() {
    for chain in ["DOCKER-USER", "FORWARD"] {
        for rule in RULES {
            let delete: Vec<&str> = [&["-D", chain][..], rule].concat();
            while iptables(&delete).is_some_and(|(ok, _)| ok) {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_forward_chain_that_drops_is_told_by_its_policy_or_its_last_rule() {
        let docker = "-P FORWARD DROP\n-A FORWARD -j DOCKER-USER\n-A FORWARD -j DOCKER-FORWARD\n";
        assert!(super::drops(docker));
        assert!(!super::drops("-P FORWARD ACCEPT\n"));
        assert!(super::drops(
            "-P FORWARD ACCEPT\n-A FORWARD -i lo -j ACCEPT\n-A FORWARD -j DROP\n"
        ));
        assert!(super::drops(
            "-P FORWARD ACCEPT\n-A FORWARD -j REJECT --reject-with icmp-host-prohibited\n"
        ));
    }
}
