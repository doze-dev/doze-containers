# 0017. The VM's names are resolved by the Mac, over vsock

Status: chosen by the coordinator (7 Dec 2026, option 1 of three), after the measurements below.

## Context

The first container after a wake waited 2.5 s for its first name: 9 of 9 wakes on the default bridge, and 2 of 15
builds right after a sleep failed on it. That is any container that resolves names, BuildKit included.

The VM's resolver is the router its lease names: the Mac's DNS proxy behind Virtualization.framework's NAT. Measured
on a real Mac:

- **It is not the network.** The VM's network works from the moment it has its address. A container asking 8.8.8.8
  at once after a wake is answered in 0.04 to 0.11 s.
- **It is not the timing of our first question.**
  - Holding containers until the VM's lease changed nothing: 18 of 18 still waited 2.5 s.
  - Neither did delaying the first question to 1.5 s, nor sending a throwaway question first.
  - Fresh questions every few hundred ms are first answered when sent at 2.29 to 2.34 s after boot.
- **It is not the VM's MAC or address.** Pinning them changed nothing either.

The proxy simply answers nothing for its first 2.3 s or so after each VM boot.

## Decision

- **The agent asks the Mac.** In the VM, the agent's DNS server does not send a question for the VM's resolvers to
  the NAT. It sends it over vsock (port 10243) to the helper (`doze-vmm`), which asks the Mac's resolver and sends
  back the whole answer.
  - The engine leaves a DNS view's `upstream` empty in the VM (`engine/net.rs`, `vm_resolvers`) to say "the VM's
    resolvers". Resolvers a container names itself (`--dns`) are asked as named, over the network.
  - A container on the default bridge also gets the agent's DNS server, with no names of its own. What it sends to
    port 53 of the resolvers its `resolv.conf` names comes to that server. Under Docker those questions go to the
    host's resolver directly, so what the container sees is the same.
- **The helper, not the daemon, answers.**
  - It lives exactly as long as the VM. The daemon exits when idle while containers run.
  - It is Swift, so it can call the C resolver. The engine's Rust forbids `unsafe`.
- **The resolver is libresolv's `dns_query`** (`dns.h`; `vmm/dns.swift`, linked with `-lresolv`).
  - It follows the system's DNS configuration as any Mac program does: split DNS, a VPN's domains, and
    `/etc/resolver` (a `.doze` name of the owner's running stack resolves through it).
  - It returns the whole answer as the wire has it: any record type, TTLs kept, no message built by us.
  - Against the two named by the coordinator:
    - `DNSServiceQueryRecord` (dnssd) gives records one by one, so the message would be ours to build.
    - `res_9_query` reads only the default resolver, so split DNS would be lost.
  - `getaddrinfo` loses record types and TTLs. It was not considered.
- **The wire** is one kept connection, both ways frames of a 2-byte length:
  - a question: tag, type, class, name in printable ASCII, at most 253 bytes;
  - an answer: tag, then the whole message.

  The helper answers every question it reads. One its resolver has not answered within 4 s is answered SERVFAIL,
  and the late answer is dropped. A frame that is not a question ends the connection.
- **The helper's parser of guest bytes** (`vmm/dnsquestion.swift`) is marked `// fuzz:parser fuzz_host_dns`.
  - Its fuzzer is `fuzz/fuzz_targets/fuzz_host_dns.swift`: random bodies and mutations of valid ones, every result
    checked, any trap a failure.
  - Xcode's Swift refuses `-sanitize=fuzzer` for macOS, so the fuzzer is our own loop, not libFuzzer.
  - `cargo xtask fuzz-check` now accepts a Swift parser with a Swift target.
- **Never** a public resolver as a fallback while the proxy is silent: it would bypass the Mac's DNS settings.

## Consequences

- **The first lookup after a wake is answered at once.** Measured over 40 real wakes: STATUS.md, "The VM's names".
- **Names resolve as on the Mac:**
  - `postgres.market.doze` (the owner's stack, through `/etc/resolver/doze`, read-only);
  - MX and other record types;
  - TTLs as the resolver gives them.
- **Not matched:**
  - **No name and no records look the same.** `dns_query` answers both with no records and the same reason
    (`h_errno` `NO_DATA`), and so does dnssd. Both reach the container as NOERROR with no records, not NXDOMAIN.
    For `getaddrinfo` either is "not found". A resolver that tries its search list only after NXDOMAIN (musl) stops
    sooner. Containers' `resolv.conf` has no search list in the VM.
  - **The Mac's search domains are not applied to a container's questions.** A container's `resolv.conf` decides
    its search list, as on Docker.
  - **On a Linux host nothing changes.** It has no helper and no NAT proxy, and its resolvers are the host's.
- **Weight:** `doze-vmm` 197,472 → 224,944 B. Its line moves to 246,200 B (`docs/port/containers/WEIGHT.md`). The
  daemon is unchanged. The agent grows by its client.
- **An older helper paired with a newer agent** refuses the vsock connection, and the agent falls back to the VM's
  resolvers (the NAT) for the agent's life.

## Correction, 12 Dec 2026: the answer was not marked as one

"The whole answer as the wire has it" held for everything but the header's flags. `dns_query` gives them as the
question's: `01 00`, recursion desired and nothing else (measured on macOS 27 for every name tried). musl and busybox
read such a message; `dig` warns "query response not set"; **Go's resolver drops it** and waits for another until its
5 s timeout, twice. So every Go program in a container failed to resolve through the agent: BuildKit's `load
metadata` for a registry the builder's mirror does not stand in for (`FROM public.ecr.aws/...`: "lookup
public.ecr.aws on 127.0.0.11:53: read udp ... i/o timeout", on the owner's Mac with engine 0.1.4), `crane`, and so
on. The checks above all used musl or busybox clients.

Since then the agent marks each answer from the helper as a response with recursion available, where it already puts
the client's id (`hostdns.rs`, `as_answer`; test
`the_macs_answer_reaches_the_client_marked_as_a_response_under_its_id`). The agent, not the helper: it is the one
place every answer passes on its way to a container (over UDP and TCP), and it ships in the same set as the helper.

## Evidence

- The measurements above, on this Mac with a throwaway engine:
  - `spikes/e0-containers/engine/dns-wake.sh` (N wakes; a container asking DNS from the VM's first moments);
  - the 8.8.8.8 comparison, the delays, the throwaway question, the pinned MAC.
- `fuzz_host_dns`: 200,000,000 runs, no failure.
