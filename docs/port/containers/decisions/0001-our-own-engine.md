# 0001. Our own engine: no Docker engine, containerd or runc

Status: the owner's direction (PLAN.md, 26-27 Nov 2026: an engine built in this repository, in Doze 1.0 on macOS,
Linux and Windows).

## Context

Doze needs containers that are as light as its other parts: no resident process while idle, sleep and wake under
a measured budget, and the AWS services that run containers (ECS, ECR, container-image Lambda) on top. Docker's
engine, containerd and runc are each a resident daemon or a per-container shim, and none of them knows about
Doze's sleep. Kiri (Apache-2.0) showed that a small Rust PID 1 agent with `clone3` into namespaces and a cgroup,
vsock to the host, and no runc, shim or dockerd, is enough.

## Decision

Build the engine from the OCI specifications and the platform's virtualisation APIs: a daemon
(`doze-containersd`), a guest agent that is PID 1 and the runtime (`doze-guest`), our own guest kernel, and the
Docker Engine API on its socket so the stock `docker` CLI and Compose work. Kiri is a reference for ideas only;
nothing of it is packaged, wrapped or copied.

## Consequences

- Every piece is ours to build and to test against Docker: `doze-runspec` against Moby on 256 recorded cases,
  `doze-compose` against `docker compose` on 1,032 cases, the engine against Moby in a 54-case differential.
- The wire contract of Docker's API has to be kept by hand (`doze-dockerapi`, 54 endpoints real clients used).
- No per-container process: the agent holds every container.

## Evidence

- [PLAN.md](../PLAN.md), header and section 4.
- [STATUS.md](../STATUS.md), "The crates" and "The pieces meet": the real `docker` CLI and Compose plugin run
  against the engine with no Docker engine, containerd or runc involved.
