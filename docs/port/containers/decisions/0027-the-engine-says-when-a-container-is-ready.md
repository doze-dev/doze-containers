# 0027. The engine says when a container is ready, and holds its connections until then

Status: taken while building (23 Dec 2026), for the owner to confirm.

## Context

A published port's listener on the Mac accepts from the moment its container is made, so a connection to it says nothing
about the program inside. doze's stack daemon probed that listener and called a database ready before it listened. The
engine held a connection for 30 s from the start, whatever the container needed: a first start slower than that gave
its clients a closed connection. A command could not be the probe at all, and three places (the daemon, the engine,
Docker's health) each had their own idea of ready.

## Decision

- The engine probes from inside the VM and owns the answer (`starting`, `ready`, `not-ready` and why). Clients read
  it from the view and its events, or wait with `container.ready`; none probes a published port.
- The default is every published TCP port listening, as the agent reads it from the container's own socket tables. It
  connects to nothing, so no server logs a probe.
- An image's `HEALTHCHECK` is the default probe of a doze stack's container only. An ad-hoc container's is written for
  Docker, which holds nothing back for it, so there it is used when `dev.doze.ready=health` asks.
- Probes run only while a container starts. A late container is looked at again when somebody connects.
- A connection waits for its own port, so a container with several serves each as it opens. Where a probe is named, it
  waits for the probe too: Postgres listens a moment before it takes a query and answers meanwhile that it is starting up.
- The default bound is 120 s: well past a first `initdb` or `mariadb-install-db` on a small VM, and still an end.

## Consequences

- A plain container that publishes a port it never listens on reads `not-ready` after 120 s, and a connection made at
  its start waits that long, where it was closed after 30 s.
- The default does not know that Postgres is still recovering when its port opens: a client that connects in that
  moment reads `the database system is starting up`. A Postgres container should name
  `exec:pg_isready -h 127.0.0.1`. Without `-h` it passes on the socket of the server `initdb` runs for itself.
- An `exec` that never ends is counted a miss after 10 s and left running: the agent cannot end an exec alone.

## Evidence

- `doze-containers-policy/src/ready.rs`: every phase fed everything, feeding twice, the pauses and the bound.
- `doze-containers/src/tests/ready.rs`: held clients, the bound, each probe, a sleeping VM, a crash, a takeover, a
  Linux host's kernel, and probes counted after each outcome.
- A real Mac, ten starts each on a fresh volume with the VM off (M-series, load 3 to 6): see ARCHITECTURE.md, "Measured".
