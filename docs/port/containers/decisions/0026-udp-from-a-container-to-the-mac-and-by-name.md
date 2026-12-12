# 0026. UDP from a container reaches the Mac and `.doze` names, and a container's UDP ports are reached by name

Status: reachability step 8 (doze `docs/port/names/reachability.md`, section 5), 13 Dec 2026. Built as the note
proposes, except how the agent learns where a datagram was going: the note's mechanism does not hold (below).

## Context

Decisions 0022 and 0024 carry a container's TCP to the Mac's loopback and to the doze zone's block (198.19.0.0/17).
UDP had neither road:

- UDP to the router (`host.docker.internal`) went through the VM's NAT to the Mac's bridge address, so a server on the
  Mac's 127.0.0.1 (a dev server's statsd or syslog port, a stack's UDP service under `Shared`) was never reached.
- UDP to a `.doze` address left the VM with the VM's source, and doze's network daemon (netd) drops a packet that is
  not the Mac's own. The container's client waited for an answer that never came.
- From the Mac, a container's own UDP port was not reached by name (decision 0023: "UDP by name").

doze's side of UDP is reachability steps 5 to 7 (in core): `/udp` port keys and `Lease::listen_udp` (in sdk-v0.14.0,
which this engine takes), netd's UDP translation (doze#340/#342), and the stack daemon's UDP relay.

## Decision

- **The rules.** The agent's `dns` chain in a container's namespace gets UDP twins of the TCP rules: UDP to the
  router (its port 53 stays the DNS server's: that rule comes first) and UDP to 198.19.0.0/17 go to a UDP socket of
  the agent on 127.0.0.11. Only in a container's own namespace: the VM's namespace (`--network host`, BuildKit's `RUN`
  steps) keeps UDP as it was, because the agent's own unmarked UDP to the router (DHCP renewals) must not be moved.
- **Where each datagram was going: the connection's mark.** The note proposed `IP_RECVORIGDSTADDR`. It does not hold
  for a nat-rewritten datagram: the kernel fills that message from the packet's header, which the rule has rewritten,
  so it says 127.0.0.11 and the listener's port (root test
  `ip_recvorigdstaddr_gives_the_rewritten_destination_not_the_original`, Linux 6.8 in the Lima VM: it said
  `127.0.0.11:48791` for a datagram sent to `198.19.83.116:9000`). So the rule itself keeps the destination:
  - before its DNAT it loads the destination's last two octets and port into two registers, shifts them into one 32-bit
    word (`p1 p2 c d`; `p1 p2 0x80 0` for the router) and sets the connection's mark to it (`ct mark set`);
  - a filter chain at the same hook copies the connection's mark onto every datagram to 127.0.0.11 (`meta mark set ct
    mark`): the nat chain runs for a connection's first packet only;
  - the listener reads each datagram's mark (`SO_RCVMARK`, a control message of `recvmsg`).
  Every expression is in nf_tables' core (payload, bitwise, ct, meta, immediate, nat), so the guest kernel needs no new
  option. The word is built by a shift that works on 32-bit words in the host's order: right on little-endian
  machines, which every machine the agent runs on is.
- **Sessions in the agent** (`linux/net/hostloop_udp.rs`, the pure half `udproad.rs`). One per container socket and
  destination. A session's thread opens vsock port 10244 to the helper with **request version 3**:
  `[3, 17, a, b, c, d, port_hi, port_lo]`. 0.0.0.0 is the Mac's loopback (127.0.0.1, then ::1), any other address
  must be in the block. The answers are versions 1 and 2's. After "connected" each datagram goes with a two-byte
  big-endian length (`datagram.rs`, the framing of a published UDP port's `dial`), at most 65,507 bytes, both ways. The
  listener's thread never waits on a session: a queue of 64 datagrams, and past it the datagram is dropped, as UDP
  drops. A session ends after 90 s with no datagram either way. At most 1,024 sessions per container (the quietest
  goes) and 1,024 in the agent (past that, dropped), 0022's bound.
- **The helper** (`vmm/hostloopudp.swift`). For version 3 it opens a UDP socket on the Mac connected to the address,
  answers, and relays. To 198.19.x.y the datagram leaves through netd with the Mac's own source, as for TCP. An
  `ECONNREFUSED` on that socket (netd's, or the kernel's, ICMP port unreachable) goes to the agent as an empty
  datagram; a loopback session first moves to ::1 once and sends the datagram again. Versions 1 and 2 are unchanged.
- **The refusal reaches the container.** On an empty datagram the agent sends an ICMP port unreachable from 127.0.0.11
  to the container's socket through a raw socket in its namespace, naming the datagram as rewritten. The kernel's
  address translation turns it into one from the real destination, so a connected client fails at once with
  "connection refused" (root test `a_refusal_reaches_the_containers_client_as_connection_refused`).
- **An older helper** ends a version 3 request without an answer. The agent reads that as "not carried": the
  session's datagrams are dropped until it has been quiet for 90 s (so a client that keeps sending does not make a
  connection to the helper for each one), and the agent says so once in its log. It does not crash or spin (root test
  `with_no_helper_to_carry_it_a_session_ends_cleanly_and_is_not_asked_again`: 200 datagrams, one request).
- **By name to a container's own UDP port, from the Mac** (`engine/names/udp.rs`). Each port the container exposes or
  publishes as `/udp` is a UDP socket of the engine on the doze network's gateway, registered as `<port>/udp` for its
  name (doze-names `Lease::listen_udp`), and carried as a published UDP port is (`engine/udp.rs`: a session per client,
  the agent's `dial` with `"protocol":"udp"`, which wakes a sleeping container). A published UDP port on every address
  is registered as `<port>/udp` to itself, as TCP's are.

**Rejected alternative: let UDP go by the VM's NAT and have netd accept the bridge's sources** (the note's). A
datagram from a container to 198.19.x.y already reaches netd's tunnel with source 192.168.64.x. netd could swap
addresses and write the answer back to the bridge, and it would keep the container's source address. It depends on the
Mac forwarding between `bridge100` and the tunnel, which vmnet's private NAT rules decide and nothing documents, and it
widens netd from "the Mac's own packets" to "any VM's". The helper path matches TCP's (0024) and needs neither.

**Rejected alternative: TPROXY** (the note's fallback). The guest kernel has no `NFT_TPROXY`, `NF_TPROXY_IPV4` or
policy routing (`IP_MULTIPLE_TABLES`), and TPROXY works only at prerouting: a container's own datagrams would have to
be marked, routed to `lo` by a rule of their own and caught on the way back in. Four kernel options, a kernel rebuild
and policy routing in every container's namespace, against two rules of core expressions.

## Consequences

- From a container: UDP to `host.docker.internal:<port>` reaches a server on the Mac's 127.0.0.1 (or ::1), and UDP to
  `<name>.<stack>.doze` or `<name>.containers.doze` reaches what the name serves, once doze's netd carries UDP. A port
  nothing listens on fails at once.
- From the Mac: `<name>.containers.doze:<port>/udp` reaches a container's exposed or published UDP port, once netd
  carries UDP.
- **The bridge is no longer first for UDP.** UDP to the router goes to the Mac's loopback, where TCP tries the bridge
  address first (0022). A server on every address answers either way; one bound to the bridge address only is no
  longer reached by UDP. There is no handshake to tell that a NAT road worked.
- **Not covered:**
  - Source addresses are not kept: the container sees the address it sent to, the Mac's service sees the helper.
  - Multicast (mDNS) is not carried.
  - Containers on Linux get no names (the reachability note's 9.3), and a Linux host has no helper.
  - `--network host` containers and BuildKit's `RUN` steps: their UDP goes as before (above).
  - One container socket sending to two destinations by this road at once: the kernel cannot give both connections the
    same rewritten address, so the second destination's datagrams are dropped while the first's connection lives in
    conntrack (30 s quiet; 120 s for a stream). A socket per destination, which most clients use, is not affected.
  - An empty datagram from the Mac's service reads as a refusal: the framing has no other word for it.
- **What it opens:** a container can send UDP to any port of the Mac's loopback and any `.doze` address, as it could
  connect by TCP. Nothing new listens on the Mac for the container side. The engine's name sockets listen on the
  gateway only, as its TCP ones do.
- **Cost at idle:** one thread per container, waiting in `poll` with no timeout while it has no session (every 500 ms
  while it has one, to sweep them), and two more per live session.
- **Weight:** `doze-vmm` 236,728 → 258,040 B built here (`__text` 93,592 → 98,444 B), under its line of 292,700 B.
  `initramfs.cpio` 1,588,224 → 1,603,072 B; its line moves to 1,608,000 B (WEIGHT.md).

## Evidence

- Root tests in the Lima VM (`linux::net::hostloop_udp::tests`, Linux 6.8): the proof that `IP_RECVORIGDSTADDR`
  gives the rewritten destination; the mark of each datagram to the router and to the block, a connection's later
  datagram included, and the answers heard by connected clients from the addresses they sent to; the port unreachable;
  the session with no helper. The TCP root tests still pass.
- Unit tests: the request, the mark both ways, the control messages (and arbitrary bytes), the ICMP message and its
  checksums, the table's bound, idle end and refusal (`udproad_tests.rs`); the rules (`dns/sockets.rs`); a name's
  UDP ports and their registration (`engine/names_tests.rs`).
- `fuzz_host_loopback` with the version 3 request and the datagram header: 100,000,000 runs, every UDP protocol byte
  at the block's edges, every datagram header, no failure.
- On a real Mac: names-e2e checks 9a to 9e (the reachability note's test table), to be run by the owner.
