# 0019. A sleeping container's UDP port stays held, wakes it, and delivers the datagram that woke it

Status: taken while building (8 Dec 2026), for the owner to confirm.

## Context

A published port is held by the engine while its container sleeps, so that the first use wakes it (decision 0014,
ARCHITECTURE.md "Sleep, wake and memory"). For TCP the first connection waits in the agent until the program
listens. UDP has no connection and no handshake: a datagram is sent, and if nothing is bound to the port the
container's kernel answers "port unreachable" and the datagram is gone. A program that has just been started by a
wake takes some time to bind (a DNS server reading its zones, a game server loading a map, a syslog receiver
reading its configuration). Measured on this Mac (8 Dec) with a server that binds 1 s after its start: before
this change the datagram that woke the container was never answered (10 s waited, twice: IPv4 and IPv6), so the
client's own timeout and retry decided (DNS: 5 s by default in glibc and musl).

There were three choices: not hold UDP ports while asleep (the container would not wake for UDP at all; the port
would be closed and a client get "unreachable" from the Mac), hold them and wake but drop the waking datagram
(what was built), or hold them, wake, and deliver the waking datagram once the program has bound its port.

## Decision

- A sleeping container's published UDP ports stay held on the host, both families, and a datagram to one wakes it
  (the wake's cause is `published port N/udp`), as a connection does for TCP.
- The datagram that woke it, and every one from that client after it, is held and sent once the container's
  process has a socket bound to the port: the agent looks in the container's own network namespace
  (`/proc/<pid>/net/udp` and `udp6`) after 2 ms, then 4, 8, up to 100 ms between looks, for at most 30 s
  (`doze-guest/src/linux/net/dialudp.rs`, `wait_bound`), the same bound and pacing as the TCP wait. A program that
  never binds that port gets the datagrams at the bound, as a running container would.
- A container that is running is not waited for: its datagrams go at once (as with Moby's proxy).
- Datagrams from other clients that arrive during the wake wait in the host socket's buffer (macOS: 786,896 bytes,
  `net.inet.udp.recvspace`); what does not fit is dropped, as UDP drops.

## Consequences

- The first answer after a wake costs the wake plus the program's own start: 1,113 ms for the 1 s server (IPv4
  and IPv6 alike), 1,294 ms with the VM asleep too; a server that binds at once answers in about what a TCP wake
  costs (45 ms on this Mac with the VM awake).
- This is a wait, not a retry: nothing is sent twice, and decision 0014's rule stands with one more case of its
  exception.
- A client session keeps the container awake while datagrams pass and for 60 s after the last (the engine's side;
  the agent's own idle bound is 90 s, Moby's proxy forgets a client after 90 s too).
- Not built: reading another process's sockets (a container whose UDP server runs in a different network
  namespace than its first process); a datagram larger than the host's socket receive buffer.

## Evidence

- `spikes/e0-containers/parity/ports.sh` (`SLEEP=1`, and `DZC` for the VM asleep too): 25 of 25 on this Mac with
  the change; with the previous agent the two "first datagram is answered" checks fail.
- `doze-guest/src/agent_tests/dial.rs` (a UDP dial with a wait becomes a wait for the bound port) and
  `linux/net/dialudp.rs`'s tests of the table's reading.

## Amended 23 Dec 2026 (0027)

The bound is what is left of the time the container has to become ready (120 s from its start unless it says another), and a
datagram to one that was started and not woken is held the same way.
