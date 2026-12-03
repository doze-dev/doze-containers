# 0012. The Linux host mode: no VM, and its networks and ports

Status: no VM on Linux is the plan's (PLAN.md 4.3, "native on Linux"). The choices below were taken while
building (1-3 Dec 2026), for the owner to confirm (STATUS.md, "Linux host", "Decisions taken here, for the owner").

## Context

On Linux the host's kernel can run containers itself. Windows (WSL 2) is to use the same engine in a distribution
of our own, so 6.6-class kernels and missing netfilter modules matter. Docker or Podman may be on the same host.

## Decision

- `doze-containersd` runs as root and starts `doze-guest --host` as its child, behind the same `Vmm` trait as the
  macOS helper (`hostagent.rs`). The agent's mounts live in a mount namespace of its own. "Sleep" is the agent
  shutting down; an idle daemon stops the agent with it. Restart policies start with the agent, not at boot.
- Layers are mounted file-backed where the kernel can, else through loop devices, decided by a probe at start;
  layer mounts are kept 10 minutes after their last container.
- Networks on 10.208.0.0/12 and 10.224.0.0/12 (`dzc0`, `dz-<id>`), off Docker's and Podman's ranges.
- Published IPv4 ports by the kernel's translation in a table of our own (`ip doze_containers_ports`;
  `route_localnet` on our bridges only, loopback to containers dropped). The daemon's relay carries IPv6, sleeping
  containers and kernels without `nft_fib_ipv4`.
- When another program's forward policy drops, three rules go in Docker's `DOCKER-USER` (or `FORWARD`) with the
  host's `iptables`, for our bridges only.

## Consequences

- Cold start 55-76 ms against Kiri's 122-149 ms; requests/s through a port 54-63k against Kiri's 14.5-17.7k with 8
  client processes.
- The engine's processes use about 3 MB PSS more than Kiri's.
- Containers are not SELinux-labelled; the install labels our binaries `bin_t` on SELinux hosts.
- Not run: a real x86-64 host, WSL itself.

## Evidence

- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "Linux host (1 Dec)" and the three
  sessions after it.
- [crates/doze-guest/notes/HISTORY.md](../../../../crates/doze-guest/notes/HISTORY.md), "2026-12-01: on a real
  Linux host (`--host`)".
- [spikes/e0-containers/linux/README.md](../../../../spikes/e0-containers/linux/README.md);
  [linux-7.0-final](../../../../spikes/e0-containers/h2h/results/linux-7.0-final/REPORT.md) and
  [linux-6.8](../../../../spikes/e0-containers/h2h/results/linux-6.8/REPORT.md) reports.
