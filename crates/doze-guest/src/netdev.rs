//! A container's network bytes, from `/proc/<pid>/net/dev`: the kernel's counters of every interface in the
//! namespace that process is in, as the container sees them (its `eth0` receives what it is sent). The loopback is
//! left out: traffic a container has with itself is not traffic on its network.

/// Bytes received and sent over every interface but the loopback, summed: `None` when there is no such interface
/// (a container with no network but its own loopback), or the text is not the kernel's table.
#[must_use]
pub fn totals(text: &str) -> Option<(u64, u64)> {
    let mut seen = false;
    let (mut rx, mut tx) = (0u64, 0u64);
    // Two header lines, then `  name: rx_bytes rx_packets ... (8 receive columns) tx_bytes ...`.
    for line in text.lines().skip(2) {
        let Some((name, counters)) = line.split_once(':') else {
            continue;
        };
        if name.trim() == "lo" {
            continue;
        }
        let columns: Vec<&str> = counters.split_whitespace().collect();
        let (Some(r), Some(t)) = (columns.first(), columns.get(8)) else {
            return None;
        };
        rx = rx.saturating_add(r.parse().ok()?);
        tx = tx.saturating_add(t.parse().ok()?);
        seen = true;
    }
    seen.then_some((rx, tx))
}

#[cfg(test)]
mod tests {
    use super::totals;

    /// As a container's `/proc/<pid>/net/dev` read in the VM (Linux 6.12), with two networks.
    const TWO: &str = "Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo:     480       6    0    0    0     0          0         0      480       6    0    0    0     0       0          0
  eth0:  918273     640    0    0    0     0          0         0    20481     211    0    0    0     0       0          0
  eth1:    1000      10    0    0    0     0          0         0       24       1    0    0    0     0       0          0
";

    #[test]
    fn every_interface_but_the_loopback_is_summed() {
        assert_eq!(totals(TWO), Some((919_273, 20_505)));
    }

    #[test]
    fn only_a_loopback_is_no_network() {
        let lo = TWO.lines().take(3).collect::<Vec<_>>().join("\n");
        assert_eq!(totals(&lo), None);
    }

    #[test]
    fn what_is_not_the_table_is_nothing() {
        assert_eq!(totals(""), None);
        assert_eq!(totals("a\nb\n  eth0: 1 2 3\n"), None);
        assert_eq!(totals("a\nb\n  eth0: x 0 0 0 0 0 0 0 9\n"), None);
    }
}
