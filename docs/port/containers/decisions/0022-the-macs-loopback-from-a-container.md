# 0022. A container reaches the Mac's loopback, through the helper

Status: coordinator, 8 Dec 2026. The design note went first, with no objection. After the first measurements the
coordinator asked for the NAT road to come first, so that servers on every address keep their speed.

## Context

Found by the S1 agent on a real engine, 8 Dec. Inside a container, `host.docker.internal` is the VM's router, the
Mac's bridge address (192.168.64.1). A connection to `host.docker.internal:<port>` therefore reached only a server
listening on that address or on every address, never one on the Mac's 127.0.0.1. Docker Desktop and OrbStack carry
such a connection to the Mac's loopback. Docker Desktop documents `host.docker.internal` ("the internal IP address
of your host") and `gateway.docker.internal` ("the gateway IP of the Docker VM"):
docs.docker.com/desktop/features/networking/networking-how-tos/, "Connect a container to a service on the host".
OrbStack says "any servers running on Mac will be accessible" (docs.orbstack.dev/docker/host-networking).

Servers bound to 127.0.0.1 include:

- doze's front door when names are off;
- most dev servers (vite, rails, a `bun` or `node` server on `localhost`).

## Decision

- **The names stay the router.**
  - `host.docker.internal`, `gateway.docker.internal`, `host.containers.internal` (Podman's) and `host-gateway` are
    the router in every container's hosts file, unless the container names one itself (`--add-host`).
  - No new address is reserved, so nothing can collide with one.
- **The agent catches TCP to the router, in the container's own namespace.**
  - The container's DNS server already has its sockets and a nat `dns` chain there (127.0.0.11:53).
  - It gets a third socket, a TCP listener on 127.0.0.11, and a rule after the DNS rules that moves TCP to the
    router there. TCP to the router's port 53 is accepted first, as it was.
  - The DNS server's TCP thread polls that listener too. Each accepted connection gets a thread.
  - The kernel says where the connection was going (`SO_ORIGINAL_DST`). Anything not addressed to the router is closed.
  - At most 1,024 connections at once. Past that a connection is closed at once.
- **The NAT road first, as before.**
  - The agent connects to the router's port itself, through the VM's NAT, and copies.
  - A server on the bridge address or on every address (most dev servers, which bind 0.0.0.0) answers that way.
    That is the fast road: 3 to 8 GB/s for one transfer through the agent, against well under 1 GB/s by vsock.
  - A closed port answers that connect with a reset in about 0.1 ms. A Mac whose firewall drops instead is waited
    for 500 ms.
- **Then the helper dials the Mac's loopback.**
  - This happens only when the NAT connect failed.
  - The agent opens vsock port 10244 and sends 3 bytes: version 1, then the port.
  - The helper connects to 127.0.0.1 at that port, or to `::1` when that refuses, and answers one byte: connected,
    refused, or failed.
  - The guest sends no address, and the helper dials loopback and nothing else. (Since 9 Dec a second request,
    version 2, names an address in the `.doze` block, and the helper dials that block too: decision 0024.)
  - The helper, not the daemon, does this, as for decision 0017: it lives exactly as long as the VM, and the daemon
    exits when idle while containers run.
- **After "connected", the bytes go as the dial port's frames.**
  - The format is the dial port's (`doze_containers_proto::frames`): a 4-byte length, at most 1 MiB, and an empty
    frame for the end of a direction.
  - Virtualization.framework does not pass a guest's half-close on to the Mac (decision 0011). Here it never did: a
    client that half-closed and waited for the reply got nothing for 10 s.
  - The helper's parsers of these bytes (the request, a frame's header) are fuzzed (`fuzz_host_loopback`).
- The vsock connection's buffer is 2 MiB (`SO_VM_SOCKETS_BUFFER_SIZE`; the kernel's default is 256 KiB).
- **When both fail** (loopback refuses on both addresses, the helper is busy at 256 connections, or there is no
  helper port in an older helper), the container's connection is closed.
- **The router at a container's start:** the lease's, else the last boot's (the kernel's command line), else the
  first lease, waited for up to 1 s. A container started in a boot's first 100 ms came before the lease, and had no
  rule.

## Consequences

- **Any container of this engine can reach any port on the Mac's loopback.** That includes the doze front door, the
  owner's stacks and any local admin port. Docker Desktop and OrbStack allow the same.
  - Nothing else reaches it this way.
  - No socket listens on the Mac for it, so the LAN reaches nothing new.
  - The Mac's side dials loopback only.
- **The bridge first.** Say one server listens on 127.0.0.1:P and a different one on the bridge address (or on every
  address) at P. The bridge one answers, though Docker Desktop would pick the loopback one.
- **Speed:**
  - A server on every address or on the bridge address keeps the NAT road. Every connection now passes through the
    agent's copy, though. That costs about 0.1 ms to the first byte, and bulk goes 3 to 8 GB/s. A direct NAT
    connection measured 5 to 11 GB/s in the same runs.
  - A loopback-only server pays one refused connect (about 0.1 ms) and then the helper's road: about 0.7 ms to the
    first byte, and 0.4 to 0.8 GB/s.
- **Not covered:**
  - UDP: it goes through the NAT to the bridge address, as before. DNS is decision 0017's.
  - `--network host` containers and BuildKit's `RUN` steps: covered since 12 Dec (the addendum below).
  - A connection that neither road answers: it was accepted already, so the container sees a reset, not a refusal.
  - Past 1,024 connections to the Mac at once, the rest are closed. Before this, connections to the router did not
    pass through the agent.
- **A Linux host is unchanged.** `host.docker.internal` is the default bridge's gateway, as under Docker Engine with
  `--add-host host.docker.internal:host-gateway`. A server on the host's 127.0.0.1 is not reached, as under Docker
  on Linux.
- **Idle cost:** nothing runs until a connection.
  - Per container: one more listening socket, polled by the DNS server's thread that was already there.
  - In the helper: one more listener on the VM's socket device.
  - Measured over 180 s: STATUS.md, "The Mac's loopback from a container".
- **Weight:**
  - `doze-vmm`: 244,480 → 269,200 B by CI (227,104 → 234,960 B on this Mac; `__text` +7,292 B). Its line moves
    246,200 → 292,700 B (`WEIGHT.md`).
  - `initramfs.cpio` 1,552,384 B, under its line of 1,568,180 B.

## Evidence

- On this Mac with a throwaway engine: `spikes/e0-containers/engine/host-loopback.sh`, with the NAT road first.
  Measured at load 5 to 10, with other sessions building.
  - 127.0.0.1, every address, the bridge address only and `::1` were all reached from the default bridge and from a
    user network, by all three names.
  - DNS still answers. A port nothing listens on resets.
  - A 64 MiB body arrives whole, and a half-close is passed on both roads.
  - Requests, median time to the first byte (300 in a row, two runs):
    - the direct NAT road (a `--network host` container, as every container went before): 0.25 and 0.21 ms;
    - a server on every address: 0.36 and 0.31 ms;
    - a server on the bridge address only: 0.35 and 0.31 ms;
    - a server on loopback only (a refused NAT connect, then the helper): 0.69 and 0.60 ms;
    - the refused NAT connect alone: 0.11 and 0.09 ms.
  - One large transfer, three times each, two runs:
    - 1 GiB down: direct NAT 5.3 to 11.1 GB/s; a server on every address 3.1 to 8.0 GB/s; bridge only 4.5 to 6.0
      GB/s; loopback only 411 to 704 MB/s.
    - 100 MiB up: direct NAT 3.5 to 5.7 GB/s; a server on every address 3.5 to 5.8 GB/s; loopback only 479 to 823
      MB/s.
    - The vsock device carries about 1.2 GB/s in all (decision 0010's measurements).
  - Nothing of the helper or daemon listens on the Mac, on TCP or UDP.
  - The first order (loopback first, then NAT) measured a server on every address at 0.54 and 0.58 ms to the first
    byte and 0.4 to 0.8 GB/s. Hence the change.
- The root tests `linux::net::hostloop_tests`: run in the Lima VM as root, and gating CI through `guest-boot`.
- `fuzz_host_loopback`: 100,000,000 runs, every 3-byte request, and every frame length up to 1 MiB, with no failure.

## Addendum, 12 Dec 2026: `RUN` steps and `--network host`

Both had public DNS servers (BuildKit drops a loopback resolver from a step's `resolv.conf` and puts Google's in;
the run plan gave a host-network container the same), no name for the Mac, and no host rules, so they reached only
the Mac's bridge address and no `.doze` name. Now, in the VM:

- Every container's DNS server answers the Mac's names (`host.docker.internal`, `gateway.docker.internal`,
  `host.containers.internal`) with the router, and the router's port 53, UDP and TCP, is moved to that server as
  127.0.0.11:53 is (it used to go to the Mac's NAT resolver, which knows no container and drops nothing new).
- The builder's `buildkitd.toml` names the router as its resolver, so `RUN` steps ask the builder's DNS server; the
  builder's namespace has had the host rules all along.
- A `--network host` container gets the router as resolver and the Mac's names in its files. The first one has the
  agent start a DNS server and the same rules in the VM's own namespace (nftables table `doze-host`). The agent's own
  sockets there are marked (`SO_MARK`) and the table's first rule passes marked packets, so the NAT road's connects
  and the server's forwards are not caught by the rules they serve. The VM's kernel has no `socket` or cgroup match,
  so a mark is the one way to tell the agent's packets apart.
- Rejected: `--add-host` style entries injected into each Solve (BuildKit's `add-hosts`). It covers the names but
  not `.doze` names or any other resolver work, and rewrites every build request.
- Not covered: UDP, and a Linux host (unchanged).
