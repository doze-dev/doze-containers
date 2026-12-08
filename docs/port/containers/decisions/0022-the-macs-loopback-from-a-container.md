# 0022. A container reaches the Mac's loopback, through the helper

Status: coordinator, 8 Dec 2026 (the design note was sent before the build; no objection).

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
- **The helper dials the Mac's loopback.**
  - The agent opens vsock port 10244 and sends 3 bytes: version 1, then the port.
  - The helper connects to 127.0.0.1 at that port, or to `::1` when that refuses, and answers one byte: connected,
    refused, or failed.
  - The guest sends no address, and the helper dials loopback and nothing else.
  - The helper, not the daemon, does this, as for decision 0017: it lives exactly as long as the VM, and the daemon
    exits when idle while containers run.
- **After "connected", the bytes go as the dial port's frames.**
  - The format is the dial port's (`doze_containers_proto::frames`): a 4-byte length, at most 1 MiB, and an empty
    frame for the end of a direction.
  - Virtualization.framework does not pass a guest's half-close on to the Mac (decision 0011). Here it never did: a
    client that half-closed and waited for the reply got nothing for 10 s.
  - The helper's parsers of these bytes (the request, a frame's header) are fuzzed (`fuzz_host_loopback`).
- **The fallback is the NAT road, as before.**
  - It is taken when loopback refuses on both addresses, when the helper is busy (256 connections at once), or when
    there is no helper port (an older helper).
  - The agent then connects to the router's port itself and copies.
  - So a server bound only to the bridge address, or to every address, is reached as it was.
  - The vsock connection's buffer is 2 MiB (`SO_VM_SOCKETS_BUFFER_SIZE`; the kernel's default is 256 KiB).
- **The router at a container's start:** the lease's, else the last boot's (the kernel's command line), else the
  first lease, waited for up to 1 s. A container started in a boot's first 100 ms came before the lease, and had no
  rule.

## Consequences

- **Any container of this engine can reach any port on the Mac's loopback.** That includes the doze front door, the
  owner's stacks and any local admin port. Docker Desktop and OrbStack allow the same.
  - Nothing else reaches it this way.
  - No socket listens on the Mac for it, so the LAN reaches nothing new.
  - The Mac's side dials loopback only.
- **Loopback first.** If one server listens on 127.0.0.1:P and a different one on the bridge address at P, the
  loopback one answers.
- **Speed:** a server on every address is now reached by loopback, through the helper. That road is slower for bulk
  than the NAT it used before (numbers below). Requests are 0.3 to 0.4 ms slower.
- **Not covered:**
  - UDP: it goes through the NAT to the bridge address, as before. DNS is decision 0017's.
  - `--network host` containers: they are in the VM's own namespace, with no DNS server there.
  - BuildKit's `RUN` steps.
  - A connection that neither road answers: it was accepted already, so the container sees a reset, not a refusal.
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

- On this Mac with a throwaway engine: `spikes/e0-containers/engine/host-loopback.sh`. Measured at load 7 to 12,
  with other sessions building.
  - 127.0.0.1, every address, the bridge address only and `::1` were all reached from the default bridge and from a
    user network, by all three names.
  - DNS still answers. A port nothing listens on resets.
  - 100 connections at once all got 200.
  - Requests, median time to the first byte (two runs): NAT road 0.24 and 0.27 ms; loopback 0.52 and 0.67 ms; a
    server on every address 0.54 and 0.58 ms; the bridge-only fallback 0.74 and 0.78 ms.
  - One large transfer:
    - 1 GiB down: NAT 6.1 to 8.9 GB/s; loopback 436 to 772 MB/s.
    - 100 MiB up: NAT 2.7 to 5.0 GB/s; loopback 539 to 818 MB/s.
    - The vsock device carries about 1.2 GB/s in all (decision 0010's measurements).
  - Nothing of the helper or daemon listens on the Mac, on TCP or UDP.
- The root tests `linux::net::hostloop_tests`: run in the Lima VM as root, and gating CI through `guest-boot`.
- `fuzz_host_loopback`: 100,000,000 runs, every 3-byte request, and every frame length up to 1 MiB, with no failure.
