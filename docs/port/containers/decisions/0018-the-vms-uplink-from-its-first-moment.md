# 0018. The VM's uplink from its first moment: a kept Ethernet address and the last lease on the command line

Status: taken while building (8 Dec 2026), at the coordinator's request ("a go-live blocker"); for the owner to
confirm.

## Context

The first container after every wake could not reach the internet: `apk update` in the first container after a
VM boot said "Permission denied" for both of Alpine's repositories on 6 of 6 boots (`--warm-secs 5`), and the
second container worked. Measured on this Mac with a throwaway engine:

- **The container starts before the VM has a way out.** A container's process runs about 0.10 s after the VM
  starts (the cached lease lets the engine go on at once, decision D20). The VM's own interface got its address
  and default route from the Mac's DHCP server only at 0.23 to 0.33 s: the Mac's side answers nothing for its
  first 130 to 260 ms. Until then the container's first connection out failed at once (`connect` gave POLLERR
  within 0.5 ms; apk reports that as "Permission denied"), or, for a client that waits, its SYN was lost and sent
  again a second later.
- **It is not DNS, the clock or the root file system.** Names are answered at once over vsock (decision 0017),
  the guest's clock matched the Mac's to the second, and the same container's second `apk add` a moment later
  worked.
- **The Mac gave the VM a new IP address at every boot** (192.168.64.32, then .34, .35, ...): the helper let the
  framework pick a new random Ethernet address each time.
- **With the interface given an address and a route at once, nothing is lost.** An experiment in the VM's own
  namespace at 0.10 s: with an address, a default route and the neighbour probe every 20 ms, a connection begun
  at 0.10 s was made at 0.18 to 0.20 s (the SYN waits in the kernel's queue for the router's hardware address,
  which is asked for every 20 ms until the Mac answers).

Two ways were tried for real:

| | first container reaches the internet | `docker run --rm alpine true` from a VM asleep, median |
|---|---|---|
| before | 0 of 6 | 208 ms |
| the engine holds a container's process until the VM has its lease | 25 of 25 | 382 ms (+174) |
| the VM has the last lease from its first moment (this decision) | 148 of 154 (5 runs) | 213 to 217 ms |

## Decision

- **The VM keeps one Ethernet address** for its data disk, kept beside the disk (`DATA/vm/mac`), so the Mac's
  DHCP server gives it the same IP address boot after boot (`vmm.swift`).
- **The engine names the last lease to the next boot**: `doze-vmm --uplink ADDRESS/PREFIX,ROUTER` from
  `state/uplink.json`, which the helper passes to the kernel as `doze.uplink=` (digits, dots, a slash and a comma
  only). Not passed when the helper has just made a new Ethernet address: the lease named would be another
  address's.
- **The agent puts it on the interface at once** (`doze-guest/src/linux/uplink/hint.rs`), before DHCP, with the
  neighbour probe every 20 ms for up to 2 s; DHCP then runs as before, and the kernel's own probing (every second,
  three times) comes back when the lease arrives. A lease that differs replaces the hint, and the old default
  route is taken away with it.
- **The engine does not hold a container for the lease.** The wait cost 174 ms on every cold start of a container
  with a network, which would put the cold start behind Kiri's (291 ms; the owner's rule: never below Kiri).

## Consequences

- A container started 0.10 s after a boot reaches the internet; its first packets wait in the VM's kernel for
  the Mac's side to answer, not in the engine, and the cold start is unchanged.
- **When the Mac gives a different address than the last** (the first boot with a new Ethernet address, which is
  not hinted; or the Mac's DHCP server reassigning the address), connections made in the first ~0.2 s under the
  hinted address are cut when the lease replaces it, and the program sees its own timeout. Measured once, on
  purpose (a stale hint from before the Ethernet address was kept): apk waited 60 s. The helper now passes no
  hint with a new Ethernet address.
- The Mac's DHCP server keeps a lease per Ethernet address (`/var/db/dhcpd_leases`, an hour): one VM now holds
  one lease instead of a new one per boot.
- A Linux host is not concerned: its containers use the host's network, which is up.

## Evidence

- `spikes/e0-containers/engine/first-out.sh N`: N boots, each the first container's `apk update` and a timed
  cold start after the next sleep. Five runs with the change: 22 of 24 (one more boot under a stale hint, before
  the helper passed none with a new Ethernet address), 29 of 30, 28 of 30, 9 of 10, 60 of 60; cold start median
  217 and 213 ms against 208 ms before. The 6 left are one repository of two answering "temporary error (try
  again later)" after 7 to 8 s, the other fetched; the connection was begun at 0.10 s like every other. Not
  found: the cause (a trace caught one, with nothing but the `connect`).
  The same hour, 100 runs in a VM kept awake: 91 of 100 (9 fetches stalled until a 60 s bound), so what is left is
  not the boot's.
- `doze-guest/src/linux/uplink/hint.rs`'s tests of the command-line word.
