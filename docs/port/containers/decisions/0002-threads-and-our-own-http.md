# 0002. Threads and blocking I/O, and our own HTTP/1.1 server

Status: taken while building (29 Nov 2026), for the owner to confirm.

## Context

The daemon's work is a few long-lived connections (clients, the agent, the helper), a disk, and timers. The
Docker Engine API needs one unusual thing from an HTTP server: a connection handed over whole after
`Upgrade: tcp` (attach, exec). `tokio` and `hyper` are in the workspace's lock for other crates.

## Decision

- Threads and blocking I/O, no async runtime. Every blocking call is an agent request, a disk write or a client's
  socket.
- Our own HTTP/1.1 server (`crates/doze-containers/src/docker/http.rs`), sans-IO parsing tested at every split
  point, with request bodies streamed where the API needs it (archive uploads, image loads, registry uploads).

## Consequences

- The seams (`Agent`, `Vmm`, `Fs`) stay synchronous.
- One thread or more per connection: under hundreds of clients this is more threads than an async server would
  have. In a soak of 29,384 runs (20 at a time) with 30 daemon kills: descriptors at most 136, RSS at most
  21.1 MB under load, 15.7 MB at the end.
- A thread is spawned per carried connection; a pool would save about 10 µs each (spawn and join 12.5 µs against
  2.9 µs for a hand-off). Not built.

## Evidence

- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "Decisions the owner may want to change":
  7.2 to 7.5 MB resident with the VM awake and postgres running, against the 20 MB gate.
- Same file, "Pass 2", "The soak"; "1 Dec, 04:05-05:35", "Left".
