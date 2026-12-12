# 0025. A `.doze` name on the Mac's loopback is the router in a container

Status: proposed by the reachability note (doze `docs/port/names/reachability.md`, row 2.3, build-order step 2),
12 Dec 2026; built as it proposes.

## Context

When doze's names are on and the Mac is set up, every `.doze` name has an address of its own in 198.19.0.0/17.
Decision 0024 carries a container's TCP connection there. When names are on but the Mac is not set up for that
(doze's `Addressing::Shared`: netd is not serving), every name resolves to **127.0.0.1**, the Mac's loopback, where
doze's front door then listens.

The container asks the Mac's resolver (decision 0017), so it gets the same 127.0.0.1. Inside a container that is the
container itself. A stack's container given `db.shop.doze:5432` connected to its own loopback and was refused.
The core leaves `.doze` names alone when it renders a reference for a container (`container_vm::from_vm`), so it
cannot help: only the engine sees both the name and the answer.

## Decision

- **The agent answers such a name with the router.** That is the Mac as the VM sees it, the address
  `host.docker.internal` names. A container's TCP connection to the router is carried to the Mac's loopback by
  decision 0022's road: the VM's NAT first, then the helper's dial to 127.0.0.1. So `db.shop.doze:5432` reaches the
  front door's 127.0.0.1:5432, as a program on the Mac does.
- **Where:** on the answers from the helper (`linux/net/hostdns.rs`), the one place every answer from the Mac
  passes. The rewrite is `doze_guest::zonedns::loopback_to_router`.
  - It applies only when the question's name is in the zone (`doze`, any case).
  - It changes only A records in the answer section whose address is in 127.0.0.0/8, CNAME chains included.
  - The TTL and everything else stay the Mac's.
  - A message that does not parse is passed on as it is. The parser is fuzzed (`fuzz_zonedns`: 2,611,091 runs, no failure).
- **Only where the road exists.** The router is given only to a DNS server whose container got 0022's host listener
  and its rule. Without them (an older kernel's nftables refusing the rule), the answer stays the Mac's.
- **Only `.doze` names, only IPv4.**
  - A public name that resolves to 127.0.0.1 (`localtest.me`), or a developer's own `/etc/resolver` domain, keeps
    meaning "this machine" to the container, as under Docker.
  - An answer of `::1` has no IPv6 router to stand for it. doze's resolver answers AAAA with no records anyway.

## Consequences

- **Covered:** stack containers, a developer's `docker run`, and container Lambdas of doze-cloud reach `.doze` names
  under `Shared` as they do under `Own`, over TCP, with no change in the core.
- **The bridge first** (decision 0022). Say a server on the Mac listens on every address, or on the bridge address,
  at the same port as the front door's 127.0.0.1 listener. Then that server answers instead. Under `Shared` doze's
  ports are distinct by rule, so this is a clash a developer made, as with `host.docker.internal`.
- **Not covered:**
  - **UDP** to the router goes by the NAT to the bridge address, never to the Mac's loopback. That is reachability
    step 8.
  - **`--network host` containers and BuildKit's RUN steps** have no host listener: reachability step 4.
  - **A Linux host:** it has no helper, and containers there get no `.doze` names.
- **Cost:** a walk over each answer from the Mac whose question is in the zone; none for any other name beyond
  reading the question. No thread, socket or state is added.
- **Weight:** `initramfs.cpio` grows by about 1 KB, under its line.

## Evidence

- Unit tests in `zonedns.rs`: a `.doze` loopback answer becomes the router and nothing else changes; any case and
  through a CNAME; public names, addresses outside loopback and AAAA are left alone; every truncation and a pointer
  loop change nothing.
- `a_doze_name_on_the_macs_loopback_reaches_the_container_as_the_router` (`hostdns.rs`): the Mac's bytes through
  the reader, with and without the road.
- The road itself is 0022's, proven on a real Mac on 8 Dec.
- On a real Mac in `Shared` (R-2.3 in the reachability note): to be run by the owner. A throwaway home cannot make
  the Mac's resolver answer a `.doze` name with 127.0.0.1 without writing `/etc/resolver`.
