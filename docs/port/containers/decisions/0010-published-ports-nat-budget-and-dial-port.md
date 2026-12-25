# 0010. Published ports on macOS: the NAT road under a budget, the rest by dial-port sessions

Status: taken while building (1 Dec 2026), for the owner to confirm (STATUS.md: "the NAT budget of published ports
stays").

## Context

The daemon listens on the Mac for each published port and must carry each connection into the VM. Three roads
were measured. A relay through the helper's copying bridge and the agent's `dial` ran at 202 MB/s and 679
requests/s. Connecting to the VM's own address, where the agent's DNAT publishes the port, runs at 6-8 GB/s, but
each connection is a state in the Mac's packet filter: after about 10,000 connections in a few seconds new ones
failed for ~30 s (later runs: failures from 2,000 to 7,400, clearing in 0-6.4 s, as other flows share the table).
A vsock connection per request carries at most about 1.2 GB/s in all.

## Decision

- **NAT** for a connection the container has alone, within a token bucket of 512 at once then 32 a second,
  paused 10 s after two NAT connections in a row get no answer. At most about 1,500 NAT states are held.
- **Dial-port sessions** for everything else: kept vsock connections to the agent's port 10242, each carrying a
  `PortDial` line and then frames, one session after another (decision 0011).
- A connection that wakes a container goes as a dial-port session with `wait_ms` 30 s (since 0027, what is left of its
  time to become ready).

## Consequences

- No collapse: 50,000 connections at 8,995 to 9,996 requests/s, no stall; Kiri 9,185 median in the same minutes.
- Bulk stays fast: 1 GiB at about 8.5 GB/s median by NAT.
- The budget's 32 a second is Kiri's figure, for a 90 s hold; here the hold measured about 30 s. Raising it would
  change only lone connections past 32 a second, which go by the dial port at the same rate.

## Evidence

- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "The published-port relay", "1 Dec,
  04:05-05:35: published ports no longer collapse", and "1 Dec, 12:15-12:35", "The NAT budget".
- [final-1201 report](../../../../spikes/e0-containers/h2h/results/final-1201/REPORT.md), section 4: 9,785 against
  9,140 requests/s.
