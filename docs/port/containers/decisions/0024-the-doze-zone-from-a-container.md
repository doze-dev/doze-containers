# 0024. A container reaches `.doze` names through the helper

Status: N2 agent, 9 Dec 2026, from the owner's names end-to-end run on his Mac (checks 5a to 5c failed).

## Context

On a Mac every `.doze` name has an address of its own in 198.19.0.0/17 (doze's `doze-names`, `pool.rs`). The block
is routed to doze's network daemon (netd), which translates each packet to the service's private port. It answers
only the Mac's own connections: `nat::translate` drops a packet whose source is not its interface's address.

Inside a container the name resolves (decision 0017: the helper asks the Mac's resolver). The connection then left
the VM through the NAT with the VM's address as its source, and netd dropped it. The container waited for its
connect to time out:

- `curl https://web.containers.doze` from a container: "Failed to connect ... after 134482 ms" (the owner's run).
- `wget http://web.containers.doze:18480`: timed out. `nc postgres.market.doze 5432` (a stack's name): failed.
- Reproduced here with engine 0.1.0: the name resolved in the container, a connect to its address timed out (no
  reset), and `host.docker.internal` at the same port answered.

So no container could reach another container's name, a stack's service, or the front door by name. S1's stack
containers read a `.doze` name as "the VM resolves it as this machine does", which held for the lookup only.

## Decision

- **The agent catches TCP to the block, as it catches TCP to the router (decision 0022).** A third rule in the
  container's `dns` chain moves TCP to 198.19.0.0/17 to the same listener on 127.0.0.11.
- **It goes to the helper at once, with its address.** There is no NAT road to try: netd drops it. A new request,
  version 2: 7 bytes, the IPv4 address, then the port. Version 1 (3 bytes, loopback) is unchanged.
- **The helper connects to that address from the Mac.** The kernel routes it to netd's interface with the
  interface's own address as its source, so netd translates it as for any program on the Mac. The frames and the
  answers are 0022's.
- **The helper dials nothing outside the block.** `parseHostRequest` refuses an address outside 198.19.0.0/17, and
  the fuzzer holds that (`fuzz_host_loopback`).
- **The block is written down twice, and tested equal to doze's.** In the agent `doze_guest::zone`, in the helper
  `hostZoneNet`/`hostZoneMask`. The engine's test `the_agents_zone_block_is_doze_names_block_on_a_mac` compares the
  agent's with `doze_names::pool::VIRTUAL`.
- **No change to netd.** A fix there (translating forwarded packets) would need state per connection and a new
  privileged helper on every Mac. This one ships with the engine.

## Consequences

- From a container, `<name>.containers.doze`, a stack's `<service>.<stack>.doze` and `https://` through the front
  door all connect, and a closed port is answered at once (netd's reset, carried back) instead of timing out.
- **Speed:** one hop through the helper and netd. Median time to the first byte, 300 requests from a container to
  nginx: by `host.docker.internal` (NAT road) 0.54 ms; by its name 1.86 ms; `https://` by its name through the front
  door 48 ms (a new TLS handshake each request). Load 3 to 4.
- **What it opens:** a container can reach what a program on the Mac can reach at a `.doze` address, which is what
  the names are for. Nothing new listens on the Mac.
- **Not covered:** UDP to the block (netd carries TCP only); a Linux host (names are off there). `--network host`
  containers and BuildKit's `RUN` steps are covered since 12 Dec (decision 0022's addendum).
- **An older helper** refuses a version 2 request (it reads 3 bytes and finds no version 1): the container's
  connection is closed at once, not hung.
- **Weight:** `doze-vmm` 235,952 B here (line 292,700 B), `initramfs.cpio` 1,555,968 B (line 1,568,180 B); no line
  moves.

## Evidence

- `spikes/e0-containers/names/names-e2e-darwin.sh` on this Mac with a set built from this change: 5a, 5b and 5c
  pass (they failed with engine 0.1.0, reproduced the same day).
- The root test `a_connection_to_the_doze_zone_is_moved_with_its_address_and_one_outside_it_is_not`
  (`linux::net::hostloop_tests`, run in the Lima VM).
- `fuzz_host_loopback`: 100,000,000 runs, every 3-byte request, and every zone request over 198.18 to 198.20's third
  octets at the edges of each fourth octet and port, no failure.
