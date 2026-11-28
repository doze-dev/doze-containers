# Doze Containers: spikes still to do, and what is not yet decided

Status: 2026-11-28. Companion to [PLAN.md](PLAN.md), [UX.md](UX.md) and [EXPERIMENTS.md](EXPERIMENTS.md). Written after the owner said the
goal is to be a **primary source for containers locally**, so the standard is "nothing a Docker Desktop, OrbStack, Colima or Podman user
hits is a surprise to us". This lists what has been measured, what has not, which unknowns could change the direction, and the
decisions that are still open. Effort marks (S up to 2 days, M 3 to 7, L more than a week) are guesses.

## 1. Where we are

**Measured (macOS only, one machine):** wake time with the VM awake, after idle and cold; the post-idle penalty and where it is not; pause,
resume, snapshot restore; memory as physical footprint; bind mounts against volumes; published ports; a 6.5 MB hand-built kernel boots and
runs a real server. All of it is Kiri 0.2.2, Colima and native modules. **Nothing at all** on Linux or Windows.

**Clear:** the shape. A thin engine daemon with sockets held by the system, a guest agent in a small VM (host kernel on Linux), the real
docker, Compose and buildx against a Docker-API shim, containers and stacks as equal peers, mixed stacks by reference, everything on all
three platforms and the AWS container services in 1.0 (PLAN sections 3, 4, 9 and 10).

**Not clear:** the six decisions in section 4, and the unknowns in section 3 that could move them.

## 1.1 Results so far (2026-11-28)

| Spike | Status | Where |
|---|---|---|
| **S1** issue mining | **done** | [spikes/S1-issue-mining.md](spikes/S1-issue-mining.md): about 2,000 issues from 16 repositories, merged into 20 new requirements (G27 to G46) |
| **S2** API traffic capture | **done for the docker CLI, Compose, buildx and Testcontainers for Python** | [spikes/S2-api-capture.md](spikes/S2-api-capture.md): 54 endpoints, two hijack protocols (`tcp`, and `h2c` for BuildKit), the Ryuk socket-mount failure |
| **S13** x86 on Apple silicon | **first result:** Rosetta works in a Virtualization.framework guest; start-up about 7 ms over native, about 2.2 times slower on a CPU-bound shell loop; needs `binfmt_misc` and virtio-fs in the kernel | [spikes/S13-rosetta.md](spikes/S13-rosetta.md) |
| S8 build through the shim | **partly answered:** the protocol is known | S2, result 4 |
| S12 engine socket in a container | **partly answered:** the failure is reproduced and the design is stated | S2, results 6 and 7 |
| S3, S4, S5, S6, S7, S9 to S11, S14 to S25 | **not done** | below; several need an install, an account or a Windows machine, see section 7 |

## 2. How we avoid missing things

Requirements so far came from the journeys, from Kiri's README and from my knowledge of Docker Desktop. That is how things get missed.
Two cheap spikes replace it with evidence, and they go first:

| # | Spike | What it produces | Effort |
|---|---|---|---|
| S1 | **Issue mining.** Read the most-reacted open and closed issues of Docker Desktop (Mac and Windows), Colima, Lima, OrbStack's public issues and discussions, Podman machine, and Rancher Desktop. Group them (file sharing, networking, DNS and VPN, disk, memory, x86, build, compose, IDEs, enterprise) | a ranked list of what real users hit, checked against UX.md's G1 to G26 and the parity table; every gap becomes a row | S |
| S2 | **API traffic capture.** Run the real clients against a real Docker daemon with the socket traced: `docker` CLI, Compose, buildx, Testcontainers (with Ryuk), VS Code Dev Containers, JetBrains, `kind`, `act`, LocalStack, Tilt, Portainer, Traefik | the exact endpoint, header and streaming matrix the shim must serve (build and attach use hijacked streams); this is the size of the shim, which has no estimate today | S |

## 3. Spikes, by how much they could change the direction

### Could change the direction

| # | Spike | The question | Pass or fail | Effort |
|---|---|---|---|---|
| S3 | **Build or wrap** | How much of the Docker API and of container semantics can our thin runtime and shim cover, against running real `dockerd` and containerd in the guest (what Colima and, as far as I know, others do)? | run the S2 clients and the corpus against a thin prototype; list what fails. Also measure real `dockerd` in our VM: its memory and the 60 to 80 ms it added per start on Colima. A hybrid is possible: our runtime by default, real `dockerd` on demand for anything uncovered | M |
| S4 | **Benchmark against the products people will compare us to** | OrbStack and Docker Desktop, which we have never measured. Same suite as EXPERIMENTS.md, plus **energy** (macOS `powermetrics`, Windows battery report) | numbers on idle memory, wake after idle, cold start, bind mounts, ports, energy; where we are not better, the plan says so | M |
| S5 | **Durability** | Does an `fsync` in a container reach the host disk? A VM disk can acknowledge writes it has not made durable, and a database in a container then loses data on a crash. Test Postgres and SQLite through a VM kill and a host power-loss approximation, on every platform | no acknowledged commit is lost; the disk's sync mode is chosen on evidence | M |
| S6 | **Bind mounts** | The weakest part (20 to 35 times slower than a volume on Kiri and Colima). Can we beat that: virtio-fs cache modes, file-change events from the host (Kiri patches the kernel for it), a host-side sync for dependency folders | a Node-style tree within 3 times of a volume, or a written reason it cannot | L |
| S7 | **The macOS idle penalty** | Find the host-side mechanism, or accept the floor in writing. Trace the host (Instruments, `sample`, `powermetrics`, Hypervisor.framework exits); vary the VM configuration (vCPUs, memory backing); measure Apple's own containerization framework as a comparison only (adoption is deferred) | cause found, or floor accepted; the sleep policy in PLAN 4.2 rests on it | M |
| S8 | **Build through the shim** | `docker build` and `buildx` use BuildKit's gRPC session over a hijacked HTTP stream, and BuildKit needs a privileged container. Can a pulled, reaped BuildKit container work through our shim, with secret and ssh mounts, cache export and `--output` back to the host | a multi-stage build with a cache mount, a secret and `--output` works; no builder is resident when idle | M |
| S9 | **The runtime on Linux** | Own runtime (clone3, namespaces, cgroups v2, seccomp) against embedding an existing Rust OCI runtime library. Rootless: user namespaces, rootless networking, rootless overlay, systemd delegation, SELinux and AppArmor | passes the OCI runtime-tools validation and the top images; start time and memory against Podman and rootless Docker | L |

### Needed for 1.0, not direction-changing

| # | Spike | The question | Effort |
|---|---|---|---|
| S10 | **Windows E0** | everything in PLAN 11.1: the E0 suite on WSL 2, the substrate, the Docker API as a named pipe, `.doze` resolution (a name-resolution rule for the suffix is the likely tool), mirrored networking, Defender, Home edition, **Windows on ARM**, MSI and signing, the WSL-not-installed and reboot flow | L |
| S11 | **Host and VM addressing** | X1 to X4 in PLAN 9: one reference that works from the host and the VM over raw TCP; `host.docker.internal` and `host-gateway`; DNS inside containers that follows VPN and corporate resolver changes (a classic Docker Desktop failure); **the Doze CA inside containers** (their trust stores differ by distribution); MTU on VPNs | M |
| S12 | **The engine socket inside a container** | Traefik, Portainer, Watchtower, `act`, LocalStack and Testcontainers mount `/var/run/docker.sock` into a container. The shim runs on the host and the container is in the VM: how does that connection reach it, and with what permissions | S |
| S13 | **x86 images on Apple silicon** | Rosetta inside the guest: how it is exposed, how binfmt is registered, speed and memory against emulation, and the first-use prompt. On Linux, an emulator as opt-in. On Windows on ARM, what is possible | S to M |
| S14 | **Memory policy** | The balloon stalls the first allocation after idle by 120 to 300 ms (measured) but returns memory. Alternatives: a smaller fixed VM, bursts, no balloon. What does a memory ceiling mean for a 9 GB model | M |
| S15 | **Disk** | Sparse image growth and trim, a clean shutdown that leaves the image consistent, disk full, where volumes live, export and import, and the cost of the reclaim preview and bin | M |
| S16 | **Soak and chaos** | A 30-day uptime run, 1,000 start and stop cycles, lid close and clock jumps, network flaps, `kill -9` of the daemon and of the VM, disk full, power loss. Memory and disk must be flat | M |
| S17 | **Import fidelity** | Bringing images, volumes, networks and container configs over from Docker Desktop, OrbStack, Colima and Podman: what the API can give, what needs their storage format, permissions and ownership preserved | M |
| S18 | **Update with running containers** | Can the engine and guest agent update without stopping containers, or must it restart the VM (PLAN says it waits for idle)? Kernel updates | S |
| S19 | **Registry client and store** | Docker Hub, GHCR, ECR and private registries; token flows and credential helpers; multi-arch manifests, zstd and lazy layers; rate limits; garbage collection; `docker save` and `load` | M |
| S20 | **Compose conformance** | The real plugin against the shim: `depends_on` conditions, profiles, `watch`, secrets and configs, `extends`, `include`; the compatibility corpus built from real projects (awesome-compose, popular dev containers, projects found in S1) | M |
| S21 | **Security model** | A threat model for running arbitrary images: the VM as the boundary on macOS and Windows, user namespaces and seccomp on Linux, privileged containers, the socket's permissions, supply chain and signing | M |

### The AWS services (E5 to E10), each needing its own spike

| # | Spike | The question | Effort |
|---|---|---|---|
| S22 | **ECS networking and credentials** | `awsvpc` mode (a task with its own address), the task metadata endpoint, and the task-role credentials endpoint at a link-local address that must route to the host from inside a container | M |
| S23 | **Lambda container images** | The Runtime and Extensions APIs from a container, init and invoke phases, `/tmp`, memory and timeout enforcement, with AWS's own open-source runtime interface emulator as the reference | M |
| S24 | **Recordings from real AWS** | ECS, ELBv2 and the EC2 networking calls need recordings: a safe account, a budget, and the scenarios first (PLAN 13). The recordings are most of the work and cost usage, so they start now | L |
| S25 | **ECR hostname** | Can a `doze-names` route carry `*.dkr.ecr.*.amazonaws.com`, and what must a client outside the engine trust | S |

### New from S1 and S2

| # | Spike | The question | Effort |
|---|---|---|---|
| S26 | **Host power and network transition matrix** | suspend, resume, shutdown, lid and network change on all three OSes: sockets, port forwards, clock, DNS and restart policies survive (G27) | M |
| S27 | **API liveness and named startup** | a watchdog outside the daemon, state from the probe, named start stages with timeouts, readiness never gated on SSH (G29) | S |
| S28 | **Container addressing and the forwarder** | routable container IPs or a stated refusal, source-IP preservation, address pools that avoid VPN collisions, forwarding at scale and UDP (G30, G31) | M |
| S29 | **The mount-type matrix** | directory, single file, nested, socket, fifo, read-only parent, propagation, SSH agent, and the client-versus-engine path problem (G32); extends S6 | M |
| S30 | **Release safety** | signing and notarisation of every binary, scanning against Defender and XProtect reputation, staged rollout, rollback, every macOS beta (G36) | M |
| S31 | **The tools slice** | read the trackers of Testcontainers, kind, VS Code Dev Containers, JetBrains, LocalStack and Traefik, and capture their API use as S2 did | M |
| S32 | **The first capture's gaps** | replay the S2 battery against Podman's compatibility API and Docker Desktop, and add `kind`, Testcontainers for Java and Go, `docker context` over ssh | M |

## 4. Decisions that are not made

| # | Decision | What is needed first |
|---|---|---|
| Q1 | **Own runtime and shim, or wrap real `dockerd`, or a hybrid.** The plan chose our own for weight and brand, but never costed the compatibility risk of a Docker-compatible engine written from scratch. **S2 gives the size of the shim for the main clients (54 endpoints, two hijack protocols) and a test battery; S1 says the risk is in semantics and BuildKit pass-through, not endpoint count** | S3, using the S2 battery |
| Q2 | **Kubernetes.** Many Docker Desktop users use its cluster, and the owner wants to be the primary local source. Options: a plain single-node `doze k8s` (not EKS), `kind` and `k3d` through the compat kernel only, or refused. Today D10 is "open" | S1 and a `kind` test |
| Q3 | **Local AI and GPUs.** People run models in containers. A macOS VM has no GPU, so containers cannot use it; some tools instead run a model on the host. Stance needed: refuse, point at a host runner, or integrate one | S1 |
| Q4 | **The Windows substrate:** WSL 2 with Microsoft's kernel, WSL 2 with a global custom kernel, or our own Hyper-V VM | S10 |
| Q5 | **How a sleeping service looks to Docker clients** (UX D11): running with a label, as proposed, or something else | S2 (what Testcontainers and Compose do with a non-running container) |
| Q6 | **A schedule.** Everything is in 1.0, and no stage has an estimate. After S1 to S4 and the Windows E0 a sizing pass by stage is possible and should be done before any date is said | S1 to S4, S10 |

Also open, smaller: the name scheme for a container with no stack (PLAN 9); whether the engine runs a resident helper for names; what
`doze k8s`, if built, runs on; and a legal check of redistributing the docker CLI and Compose, the Docker trademark in our wording, the
kernel source offer, and Rosetta's terms for redistribution.

## 5. Order

1. **This week:** S1, S2 and the Windows E0 (S10, with the friend). They are cheap or already assigned, and they decide how big the rest is.
2. **Then:** S3 and S4. If they say the thin runtime cannot reach the corpus, or that we are not better than OrbStack where it counts,
   the direction changes here and not later.
3. **In parallel from the first engine build:** S5, S8, S11, S12, S14 to S16, S19 and S20, because they find defects in the engine as it is
   built rather than after.
4. **AWS track:** S24 (recordings) starts now; S22, S23 and S25 once the engine runs containers.
5. S6, S7 and S9 are long and run alongside; each can ship a smaller result first.

## 6. Not verified

Everything about OrbStack, Docker Desktop's internals and Windows here is from memory. S1 and S2 exist partly to correct that. Apple's
containerization framework, Rosetta in a VM, WSL 2's custom kernel and name-resolution rules, and the behaviour of every client listed
in S2 are unchecked.

## 7. What is blocked on you, or on something I cannot do here

| Spike | Blocked on |
|---|---|
| S4 (OrbStack, Docker Desktop benchmarks) | installing both on your Mac, which changes your machine and, for OrbStack, has licence terms. Say if you want this and I will do it |
| S10 (Windows) | a Windows 11 machine; the friend starts next week |
| S24 (recordings from real AWS) | a safe AWS account and a budget |
| S5, S6, S7, S16 and the others that need long runs or `sudo` (`powermetrics`) | time; S7's host tracing needs administrator rights |
