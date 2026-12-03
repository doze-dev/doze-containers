# 0011. Descriptor handover and framed stream sessions replace the copying bridges

Status: taken while building (1-3 Dec 2026), for the owner to confirm.

## Context

At first the helper bridged the agent's vsock ports to Unix sockets (`agent-control.sock`, `agent-streams.sock`)
and copied bytes both ways on two threads per connection. Two faults were found on that road:

- Virtualization.framework now and then does not pass a half-close across a vsock connection, either way. A
  published port's reply then never ended for its client (1 connection in 2,000 to 4,000), and a process's input
  never ended (`docker run -i alpine cat` hung, 1 in 2,500 to 10,000 runs; a 256 MiB `docker cp` hung once).
- Each agent request crossed two extra thread wake-ups in the helper, which is where the start's extra time after
  idle was found.

## Decision

- The helper exposes `RUN/vmm.sock` (admin) and `RUN/vsock.sock`: it makes vsock connections and passes their
  descriptors to the daemon with SCM_RIGHTS, keeps the framework's object until the daemon says it is done, and
  is on no byte path.
- The daemon's control connection (port 10240) is handed over and kept.
- A pool of connections to the agent's dial port (10242) carries both published-port sessions and process streams
  (logs, attach, exec, archives) as framed sessions: 4-byte length frames each way, each direction ended by an
  empty frame, so neither end depends on a half-close.
- The bridges and the engine's fallbacks to them are removed. The guest protocol is version 2; an engine and an
  agent must be built together, and the asset manifest records the version.
- On a Linux host, where Unix sockets keep a half-close, the agent's control and stream sockets are used directly.

## Consequences

- 0 hangs in 40,000 execs and 40,000 attached runs (four kinds), and in 300 cycles of 30 MB copies.
- Control round trip after 250 ms quiet: 395-407 µs against 437-455 µs through the bridge.
- An older agent or helper no longer works with a newer engine.
- The agent keeps its stream port (10241) in the VM for its own test harness (`guest-boot/boot.swift`) and the
  helper's optional heartbeat.

## Evidence

- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "1 Dec, 04:05-05:35", "1 Dec,
  06:30-06:45" ("The control connection is handed over"), "1 Dec, 06:50-08:10: streams without the half-close",
  "1 Dec, 08:10-10:45" (archives served straight on the frames), and "3 Dec: the test suite's hang".
