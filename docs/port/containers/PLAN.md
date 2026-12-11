# Doze Containers: a tiny container engine, and the AWS services that use it

> **Since the repository split (2026-12):** this engine lives in [doze-dev/doze-containers](https://github.com/doze-dev/doze-containers),
> and the rest of doze in [doze-dev/doze](https://github.com/doze-dev/doze). Paths below that are not in this repository
> are doze's: the CLI (`crates/doze-cli`), the app (`apps/doze-app`), `crates/doze-os`, the app bundle
> (`xtask/src/app_*.rs`, `packaging/darwin/engine-smoke.sh`), and the containers protocol in doze's SDK
> (`crates/doze-oci`, `crates/doze-runspec`, `crates/doze-containers-proto`, `crates/doze-containers-client`, taken
> here by the tag `sdk-vX.Y.Z`). Branch names below (`containers-plan`, `containers-doze`) are from before the split;
> their history is in the archive.

Status: proposed 2026-11-26, not approved. Nothing here is built. Crate names are working names.

**Decided 2026-11-27: this ships with Doze 1.0, and 1.0 waits for it.** (Earlier drafts shipped it after 1.0 as an add-on and reserved only
seams; that is superseded.) The owner also decided (2026-11-27) that 1.0 includes **all of it: the engine on macOS, Linux and Windows, and the AWS services that run containers (ECR, EC2 networking, ECS, ELBv2, events, container-image Lambda)**. A friend joins on Windows from the coming week. Section 10 says what that means and how the work is split.

## 1. What this is

A container engine that is part of doze (one ecosystem, one brand), built in this repository, and as light as doze's other parts:

- **Standalone.** It works with no doze stack, no `doze-aws` and no app: a daemon and a CLI.
- **A capability, not a module.** Part of the Doze installer, with the engine a separate signed artifact underneath (cached, pinned, updated on its own), and machine-wide,
  one instance, with its own daemon, its own control protocol and its own pages. A module is a per-stack service the stack's daemon
  runs; this is shared by every stack, by `doze-aws` and by the CLI. The precedent is the names daemon (`doze-names`), which is also
  the machine's, not a stack's.
- **The home of the AWS services that run containers:** ECS and container-image Lambda, with what they need (networking, a registry,
  events). On a machine where the engine is not installed (a `doze-aws`-only machine, say) these keep answering as `SCOPE.md` says today, with a plain message.
- **Reachable by the tools people already use:** a Docker socket (section 6).

Kiri (github.com/libracoder/kiri, Apache-2.0, not ours) is a reference for design ideas only. Nothing of it is packaged, wrapped or
copied; the engine is built from the OCI specifications and the platform virtualisation APIs. Podman and Colima are the other
comparisons (section 11).

### In scope (this add-on)

| Area | Scope |
|---|---|
| Engine | OCI images, one tiny VM on macOS and Windows, native on Linux, **our own guest kernel**, guest agent as the runtime, sleep and wake under a measured wake budget (4.2), the Docker socket |
| Compose and build | The real Docker Compose plugin against the engine, image building through a pulled and reaped BuildKit, then a native `doze compose` layer that turns compose projects into dozing stacks (section 6.1) |
| Registry | A local registry in the engine, and **ECR** on top of it (section 7) |
| ECS | Task definitions, tasks, services and deployments, ECS Exec, the metadata and credentials endpoints, the events |
| Lambda | Container-image functions, `ImageConfig`, the Extensions API |
| Networking they need | EC2 networking without instances (VPC, subnets, security groups, network interfaces) and ELBv2 |
| Wiring | ECS events to EventBridge; ECS as an EventBridge and Scheduler target; Step Functions `ecs:runTask` (all three forms) |

### Out of scope, on purpose

EKS, CodeBuild, Batch, App Runner, Lightsail, SageMaker. Also deferred: Cloud Map, Application Auto Scaling, Container Insights
metrics. The engine is general enough to host any of them later; nothing is built for them now. Not possible at all: Windows
containers (a Linux guest), GPUs, real instance hardware.

## 2. Rules

| Rule | Source |
|---|---|
| Weight is a feature; every number that rises needs a written reason | `docs/port/weight.md` |
| Nothing is faked: a call the add-on cannot serve says so, as `a12`, `a14` and `scheduler.md` say it today | existing doze-aws rule |
| Each AWS service is measured against recordings from real AWS before it counts as done | `docs/port/aws/PLAN.md`, `conformance/` |
| `.doze` names come from `doze-names`, never from a scheme of the engine's own | `docs/port/names/PLAN.md` |
| The engine has no dependency on the app; the app is one client of it | decision, 2026-11-26 |
| `doze-aws` reaches the engine only over its control protocol; it never links it | keeps `doze-aws` "one binary, no Docker" |
| Pull on the host, not in the guest | one registry client shared with the registry (section 7) |
| Wake time is a gate, measured on every platform after real idle gaps, never assumed from a quick restart | `EXPERIMENTS.md`, section 4.2 |
| **Containers and stacks have equal standing.** Neither is the front door, a mode or the default of the other; eight tests (T1 to T8) can fail a build | `UX.md`, section 1; section 9 below |

## 3. Layout (working names)

```
                     doze CLI    doze-app (pages)    menu bar    doze-aws (ECS, Lambda, ECR, ELBv2 ...)    docker CLI
                        \             |                  |                  |                                   |
                         \            |                  |                  |                          Docker Engine API (opt-in shim)
                          +-----------+------------------+------------------+-----------------------------------+
                                                  control protocol (NDJSON, versioned)
                                                          |
                                      doze-containers: the engine daemon (socket-activated, exits when idle)
                                         |  image store   |  registry   |  port and name routing   |  VM lifecycle
                                                          |
                                                 vsock    |
                                                          v
                                      doze-guest: PID 1 in the VM, and the runtime (clone3 into namespaces and a cgroup)
```

| Crate | Part |
|---|---|
| `doze-oci` | Image references, registry client, content-addressed store, layer conversion. No runtime, no UI. |
| `doze-oci-registry` | The registry server (OCI distribution API) over the same store. In doze's SDK since sdk-v0.12.0. |
| `doze-guest` | The guest agent. The same code runs in the VM (macOS, Windows) and directly on a Linux host. |
| `doze-containers` | The engine daemon and the CLI's engine commands; the control protocol; the Docker-API shim behind a feature. |
| `doze-compose` | The native Compose layer: reads the Compose Spec and maps it onto engine services, networks, volumes and wake order (section 6.1). Depends on the control protocol only. |
| `doze-kernel` | Not a crate: the kernel configs, build script and patches, and the signed per-architecture kernel artifact (4.1). |
| `doze-containers-desk` | The pages' brain, free of GPUI, as `doze-desk` is. |
| `aws-ecs`, `aws-ecr`, `aws-ec2net`, `aws-elbv2` | The AWS services (plus `aws-model-*` for each, generated from `models/` by `codegen/`). |

The app gains pages in `apps/doze-app`; the engine gains a tray section through `doze-os::ui`. No second GUI binary at first
(section 9).

## 4. The engine's internals

What to learn from Kiri (per its README: a 10 MB guest kernel, a ~900 KB Rust PID 1 agent, `clone3` into namespaces and a cgroup,
no runc, no shim, no dockerd, vsock to the host), and where to go further. The start time of `alpine true` is at its floor already;
the room is elsewhere.

| Decision | Why |
|---|---|
| The guest agent is PID 1 and the runtime; no per-container shim | no per-container memory, one code path |
| One agent for every platform; on Linux it runs on the host, rootless where the system allows | the CI path for `doze-aws`-only users, where nested virtualisation is rarely there |
| **Zero resident processes while idle**: the engine's sockets are held by launchd or systemd socket activation, and the daemon exits when the VM sleeps | beats a resident daemon (Kiri's is about 15 MB); `ps`, `images` and `inspect` answer from stored state without waking anything |
| **Sleep is a policy, not one mechanism** (4.2): hot, then warm, then stopped | measured (`EXPERIMENTS.md`): a paused VM resumes in about 0.2 ms but **keeps its memory**; on macOS a VM idle for over 10 to 20 s makes a real server start about 150 to 300 ms slower whatever runs in it, so a stopped VM costs little more than a long-idle one |
| Layers are pulled on the host and converted once to read-only EROFS (or squashfs) images, mounted with overlayfs | no file-by-file unpack; the store is shared with the guest |
| Lazy fetch of image chunks | later; a big image starts before it finishes downloading |
| Published ports: on macOS, give the guest a real address (Virtualization.framework's NAT attachment should allow it) and point the `.doze` name at it; on Linux use kernel NAT | measured: Kiri's relay is fast enough on macOS (0.3 ms per new connection, 1 to 2 GB/s), so a relay is acceptable if the direct address is not; **do not put a timeout and retry on the wake path** (Kiri's NAT connect has one) |
| The builder is not in the engine: BuildKit runs as a container pulled on the first `docker build`, and is reaped when idle | the builder is the heaviest piece; ECS, ECR and Lambda need none |

Known hard: bind-mount speed on macOS (virtio-fs with `node_modules`-sized trees; Kiri's README shows only Linux numbers), and
Windows through WSL 2 where the guest kernel is not ours. Both are measured in the first spike, not promised.

Not chased: a faster `alpine true` (already at the floor), snapshot-restore as a boot shortcut (measured slower than a boot: 145 to 1,360 ms against 103 to 139 ms, growing with RAM).

Chased, after the experiments: **our own guest kernel** (4.1), because the kernel is the one part Doze must own on macOS and the part Kiri's config shows how not to bloat.

### 4.1 The guest kernel is ours

We build it, as a reference to Kiri's `guest/kernel` (Apache-2.0, Linux GPL-2.0 with a source offer) and not a copy of its config.

- An experiment build from the same Linux 6.18.58 source with only what Virtualization.framework and an ordinary server need (virtio
  console, PCI, GIC, timers, tmpfs, INET) is **6.5 MB**, built in about three minutes in a container, and boots and runs Valkey. Kiri's
  is 19.3 MB and also carries WireGuard, IPVS, IPsec, GRE and USB serial drivers, which a Doze runtime does not need by default.
- Features are added by a rule: each option in the config names the feature or client that needs it, as Kiri's file already tries to do.
  Container essentials (cgroups v2, namespaces, overlayfs, EROFS, virtio-fs, vsock, netfilter basics, seccomp) come first; networking
  extras and device drivers are opt-in builds, not defaults.
- The memory options Kiri enables to give pages back (balloon, page reporting, THP, `LRU_GEN`, zswap) are tested one at a time against the
  wake gates of 4.2, not assumed good. Measured so far: the balloon makes the first fresh allocation after idle slower (64 MB took 120 to
  300 ms against 16 to 22 ms with it off).
- Patches are kept few and upstreamable. A Doze kernel package is a signed artifact like the engine (`doze-fetch`), one per architecture,
  with the GPL source offer shipped alongside.
- Windows through WSL 2 runs Microsoft's kernel by default, and Linux uses the host's. WSL 2 can be pointed at a custom kernel, but that is global
  to the user's other distributions, so it is an E0 decision (11.1). The agent therefore must run on any reasonable kernel and declare the
  features it needs (4.3).

### 4.2 Sleep and wake: a budget, not an idea

What was measured on macOS (`EXPERIMENTS.md`, finding 3 onwards): hot (stopped seconds ago) 15 to 40 ms; a long-idle running VM
about 200 to 350 ms; a freshly booted VM about 330 ms; a stopped VM on Kiri 580 to 770 ms. The penalty after 10 to 20 s idle reproduces on
a bare VM with a minimal kernel and no container code, so it belongs to Virtualization.framework and macOS and is not ours to remove with
a kernel option. The rules that follow:

| Tier | First request after a gap | Rule |
|---|---|---|
| Instant | 100 ms or less | nothing to do |
| Noticeable | 100 ms to 1 s | acceptable if rare and predictable |
| Needs feedback | over 1 s | show the waking page and offer "keep warm" for that service |

- **Hot window.** A container stopped within seconds stays on a fast path (the VM awake, the container's cgroup frozen or its start prepared).
- **Warm window default: 30 minutes, adaptive.** The VM stays up so memory is returned gradually (idle floor about 280 MB measured by
  physical footprint on Kiri; Colima holds about 2.4 GB), then it stops fully (0 MB). From Doze's own journals (34 days, about 22 returns
  a day), 30 minutes removes about two thirds of the noticeable stalls for under 50 MB averaged over the day. Learn each person's own gaps,
  shorten under macOS memory pressure, and keep it on while the person is at the keyboard.
- **Because warm is barely faster than cold on macOS after a few seconds, the policy that matters is the hot window and the cold start.**
  Make cold cheap (small root image, our own small kernel, nothing on the boot path) before spending effort on elaborate warm tiers.
- **Hide the wake.** Start on the `.doze` DNS lookup, on `doze up`, on opening the Containers page; serve the waking page when a service
  takes over a second. A generic guest warm-up does not remove the penalty (tested: a command, a CPU and memory burst, reading the
  server's binaries), so prewarming only helps by doing the start itself earlier.
- **One honest switch** in Settings: Off, 5 min, 30 min (default), 60 min, Always; each shows its real cost ("holds about 280 MB",
  "wakes in about 200 ms") measured on this machine.
- **Per-service overrides** (`sleep = "never"` for a database someone keeps using).
- **Pause is not a memory rung**: it saves CPU, not memory, so it is used only for sub-minute holds.
- **Measure memory as physical footprint** (`footprint`), never `ps` resident size, which understated a VM by 50 times.

The gates every engine build must pass, per platform (Linux numbers apply to the host-native path, which has no VM):

| Gate | Limit |
|---|---|
| Real image (Valkey, nginx, Postgres, Node) started after 25 s, 5 min, 30 min idle | within 50 ms of the same process run natively on Linux; on macOS and Windows, within the measured platform floor and not worse than the previous build |
| Cold wake from a stopped VM | **reported, not a pass/fail limit** (D20, UX section 8): measured on the reference machine and never slower than the previous build; 400 ms is the line between the "noticeable" and "needs feedback" handling, not a promise. About 0.3 to 0.7 s on an M5 Pro, most of it the platform |
| Warm VM footprint | at most 300 MB |
| Engine daemon resident | at most 20 MB (zero while idle, via socket activation) |
| Anything on the wake path with a timeout and a retry | none |

### 4.3 One engine, three substrates

| | Linux | macOS | Windows |
|---|---|---|---|
| Where containers run | the host kernel, no VM; rootless where the system allows | one small VM, Virtualization.framework, our kernel | WSL 2's utility VM (Microsoft's kernel by default; a custom kernel is global, so an E0 decision); our own Hyper-V VM only if WSL 2 proves a blocker |
| Sleep | stop the cgroups; idle cost about zero | the policy of 4.2 | policy of 4.2, **numbers not yet measured** |
| Wake | about native | hot 15 to 40 ms, otherwise about 200 to 350 ms | unknown until measured |
| Ports | kernel NAT, or a bridge address | guest address if reachable, otherwise a fast relay | WSL 2's localhost forwarding, or a relay |
| Bind mounts | native | slow (virtio-fs, 20 to 35 times slower than a volume): warn, prefer volumes | slow across the 9P boundary: same warning |
| Sockets held while idle | systemd socket activation | launchd | a small service or named-pipe listener |
| Main risk | none beyond rootless limits | idle-VM penalty (4.2) | WSL 2 constraints; no measurements yet |

The guest agent is the same code on all three and declares the kernel features it needs; it refuses early, with the missing feature
named, on a kernel that lacks one. **Linux is the reference platform**: it is the CI path, has no wake penalty to explain, and every
other platform is judged against it. Nothing about Windows or Linux wake or idle cost is assumed from the macOS results; each gets the
same experiments (E0).

## 5. Benchmarks first

**What is still to be spiked, and which decisions are open, is in [SPIKES.md](SPIKES.md)** (written 2026-11-28 against the goal of being a primary local source for containers). It lists 25 spikes, the six open decisions, and the order. The first round of benchmarks below is extended there to OrbStack and Docker Desktop, which have not been measured.


Before the engine grows, a suite (a `kiri bench`-style command of ours) that reports, on the same machine, for the engine, Kiri,
Colima and Podman:

cold pull to first response for `nginx`; warm start; wake from sleep **after 0.2 s, 25 s, 5 min and 30 min idle**; idle memory on the
host (physical footprint) and in the guest; memory after churn; bind-mount read and write; published-port throughput; image conversion
time. The suite is part of the repository so every claim here can be re-run, and it runs on macOS, Linux and Windows.

A first round has been run on macOS (Kiri 0.2.2, Colima, native modules, a bare VM and a hand-built kernel; scripts and raw results in a
local clone, summarised in `EXPERIMENTS.md`). It changed this plan in four places: the sleep policy (4.2), the kernel (4.1), the memory
measurement rule, and the bind-mount warning. It did not cover Linux or Windows, JVM-class services, or the cause of the idle penalty.

## 6. The Docker socket

Included, as part of the add-on, and optional at run time.

- First run creates a `doze` Docker context. The system socket (`/var/run/docker.sock`) is not touched.
- Settings has "Make Doze the default Docker", which links the socket behind the admin prompt the app already has
  (`doze-os::privilege`).
- The shim speaks what `docker`, Compose and buildx need and no more; each part is added when a real client needs it.
- It costs nothing idle: it is a socket listener the system holds.

### 6.1 Compose, in three steps

People have years of `compose.yaml` files, and replacing Docker Desktop means they work. Compose is an Apache-2.0 client of the Docker
Engine API, so the way to compatibility is the API, not a rewrite.

1. **Real Compose against the shim (E4b).** The pinned `docker compose` plugin (kept in `~/.doze/bin`, never put on the user's `PATH`
   automatically) talks to the `doze` context. `doze compose …` runs it with that context set. Done when the Compose Spec's common
   shapes run: services, networks, named volumes, `depends_on` with health conditions, `profiles`, `env_file`, `extends`, `include`,
   `configs` and `secrets` as files, and `up`, `down`, `ps`, `logs`, `exec`, `run`.
2. **Build (E4a, before step 1 can claim `build:`).** `build:` needs an image builder. BuildKit runs as a container pulled on the first
   build and reaped when idle (section 4). Lambda container images need the same builder, so this stage serves two features.
3. **A native layer (E4c).** `doze compose` reads the same file and maps it onto what Doze already has, so a compose project is a stack in
   the app instead of a foreign object:

| Compose | In Doze |
|---|---|
| a service | a dozing service: sleeps when idle, wakes on the first request |
| `ports:` | mostly unnecessary: every service has a `.doze` name and the front door routes to it; `ports:` still publishes when asked |
| `depends_on` with `healthcheck` | wake ordering: waking `web` wakes `db` first and waits for healthy |
| `networks` | one private network per project with names resolving inside it |
| named `volumes` | Doze-managed volumes, listed under Settings, "Left behind", when a project is gone |
| `deploy:` replicas and placement | accepted, flagged as ignored (these are Swarm) |
| `watch`, large bind mounts | work, with the bind-mount slowness warning of 4.3 |

The native layer is a translator into the same model the `[container]` block uses, not a second engine, so there is one runtime and one
set of wake and sleep rules. A real `docker compose` run by someone else against the same engine continues to work: step 1 is the
compatibility floor, step 3 only adds. Where the native layer and the real plugin disagree, the plugin's behaviour wins unless the
difference is deliberate and documented.

## 7. ECR, done as a face on the registry

Real code, CDK, Terraform and CloudFormation all create ECR repositories, run `aws ecr get-login-password | docker login`, push to
`<account>.dkr.ecr.<region>.amazonaws.com/<repo>`, and name that URI in a task definition or a Lambda function (Lambda accepts no
other image source). So the local registry cannot stand in for ECR by itself. The design makes ECR a thin API over the registry,
and makes the seam invisible:

- **Two doors, one store.** The engine's registry speaks the standard registry protocol. `aws-ecr` is the AWS-shaped API over the
  same repositories: a repository made through either appears in both. There is no second registry for anyone to learn; the
  Images page lists repositories under their ECR names.
- **The ECR hostname is a route.** `<account>.dkr.ecr.<region>.amazonaws.com` resolves to the registry through `doze-names`'s
  routes, with a leaf certificate from the doze CA. This is only needed by a client outside the engine (a real Docker pushing to
  it). ECS and Lambda pulls are done by the engine itself, on the host, and need no trust setup at all. *To verify:* that a route
  can carry this hostname.
- **`get-login-password` works.** `GetAuthorizationToken` returns a token the registry accepts, tied to the caller's principal, so
  `doze-aws`'s IAM enforcement modes apply to `ecr:` actions as they do elsewhere.
- **Honest behaviour, not a store of settings.** A push to a repository that does not exist fails as ECR's does (unless a creation
  template says otherwise). Tag immutability refuses. Lifecycle policies are parsed and evaluated: on `PutLifecyclePolicy`, on
  `StartLifecyclePolicyPreview`, and on a timer while the engine is awake; a wake runs what came due. Repository and registry
  policies are enforced under `enforce`. The layer-upload and `BatchGetImage` calls work over the same store, including manifest
  lists and the OCI referrers API.
- **Pull-through cache** rules fetch from public upstreams (and from private ones with credentials in Secrets Manager).
  **Replication** copies between the local regions.
- **Events.** ECR image actions go to EventBridge.
- **Scanning.** There is no scanner in the add-on, so `StartImageScan` and the findings calls answer as ECR does for a scan that
  cannot run, and scan-on-push configuration is stored and returned. Nothing is faked. *Open:* a scanner could run as a container
  in the engine (Trivy is the usual one); that would be a later, optional step.

Sleep behaviour: the registry listener is held by the system like the Docker socket; the first push or pull wakes the engine, and
it sleeps again after. *Superseded 2026-12-11:* ECR is to be served by doze-cloud itself, and the engine's loopback registry
listener (`--registry-port`) was removed; the engine's registry is reached only by its builder, inside the VM.

## 8. The AWS services

### ECS

- **Task definitions:** every container option (image, command and entry point, cpu and memory hard and soft, `essential`, ports,
  env and `secrets` from Secrets Manager and SSM, `dependsOn` with START, COMPLETE, SUCCESS and HEALTHY, health checks with
  start period and retries, start and stop timeouts, ulimits, `linuxParameters` including capabilities, init process, tmpfs and
  shared memory, user, working directory, read-only root, `volumesFrom`, `repositoryCredentials`, awslogs and FireLens),
  revisions and families, `runtimePlatform` (arm64 and x86-64; Windows families refused with a plain reason), ephemeral storage,
  the Fargate cpu and memory size combinations validated as AWS does.
- **Tasks:** `RunTask`, `StartTask`, `StopTask`, `DescribeTasks`, `ListTasks`, with the task state machine (`PROVISIONING` to
  `STOPPED`) and AWS's stop codes and messages: `TaskFailedToStart`, `EssentialContainerExited`, `CannotPullContainerError`, the
  out-of-memory kill with exit code 137.
- **Services:** desired count, rolling deployments with `minimumHealthyPercent` and `maximumPercent`, the deployment circuit
  breaker with rollback, blue/green and the external controller as recordings allow, task sets, load balancers, tags.
- **Launch types and capacity:** Fargate and EC2 both accepted. The engine's VM is the single container instance; placement
  strategies and constraints are validated and recorded; resources are accounted against the VM's size. Capacity providers backed
  by Auto Scaling groups are deferred. *Open.*
- **Inside a task:** container metadata v4 (`ECS_CONTAINER_METADATA_URI_V4`) and the task-role credentials endpoint at
  `169.254.170.2` (`AWS_CONTAINER_CREDENTIALS_RELATIVE_URI`), each answering for the task that asks, told apart by its address.
  Task and execution roles are the roles of `aws-iam`.
- **ECS Exec:** the session data channel is implemented, so `aws ecs execute-command` works with the session-manager plugin.
- **Volumes:** bind, named, tmpfs, `volumesFrom`; EFS and EBS-at-launch volumes become engine volumes, and say so.
- **Logs:** awslogs writes to `aws-logs` with AWS's group and stream naming; FireLens runs its sidecar.
- **Doze extras (not AWS):** stop a task as a Spot interruption would, fail a task, and shape its network, from the page and the
  CLI, in the spirit of the Kafka Lab.

### Lambda container images

`PackageType: Image`, the image URI resolved to a digest in the local registry, `ImageConfig` (`EntryPoint`, `Command`,
`WorkingDirectory`), arm64 and x86-64, images run against the Runtime API `aws-lambda` already serves, and the Extensions API
(`SCOPE.md` cuts it today; the engine makes it possible). Idle and warm handling reuses `aws-lambda`'s own timers. Zip functions
may later use the real runtime base images for exact runtime fidelity; that is a separate, optional choice. *Open.*

### Networking they need

- **`aws-ec2net`:** VPCs, subnets, security groups, network interfaces, route tables and gateways as stored resources, and the
  describe and tag calls CDK, Terraform and CloudFormation make. No instances. `awsvpc` tasks get a real address from their
  subnet's range on a network interface; **security group rules are enforced** in the guest, so a wrong rule fails here as it
  would there.
- **`aws-elbv2`:** application and network load balancers, listeners, rules, target groups, health checks, target registration by
  ECS. Served through the doze front door by host and path; certificates from the doze CA.
- **Container networking:** bridge, host, none and awsvpc modes; links; names between tasks (Cloud Map is deferred, so only what
  ECS itself provides).

### Events, targets and Step Functions

- ECS events to EventBridge in AWS's shape: Task State Change, Service Action, Deployment State Change, Container Instance State
  Change.
- An EventBridge rule target of type ECS runs `RunTask` with the target's `EcsParameters`; Scheduler's `ecs:runTask` target does the
  same, and scheduled tasks work.
- Step Functions: `ecs:runTask` (request-response), `.sync` (waits on the real task state, returns its description) and
  `.waitForTaskToken`, with failures carrying ECS's stop codes.
- Without the add-on all three keep their present, plain answers.
- ECS emits its events before `.sync` is built on them.

## 9. The experience

**Equal standing.** Stacks and containers are two halves of one product. Neither is the front door, a mode, an add-on to the other or the
default. Someone who only runs containers and someone who only runs stacks use the same app and feel it was made for them. `UX.md`
section 1 turns that into eight tests, and a release fails if any fails:

| # | Test |
|---|---|
| T1 | The swap test: every surface gives stacks and containers the same weight; swap the two nouns and it still reads true |
| T2 | No mode and no question: no "what did you come for" fork, no default side, no window titled for one side |
| T3 | An unused side is a quiet one-line peer, in the same style in both directions; never a hole, never a nag |
| T4 | Peers in navigation: Home shows both; Containers is always a tab beside the stack tabs; neither is under Settings or Machine |
| T5 | One installer, one name (Doze); no "add-on" step visible; both capabilities from install |
| T6 | Names, sleep and wake, Activity, Needs you, ⌘K, `why` and `doctor` work on both |
| T7 | Doors in both directions (a project becomes a stack; a stack service opens as a container), offered once, never pushed |
| T8 | The idle cost and wake time are shown honestly and meet the gates of 4.2 |

**One app, one shape.** There is one app and one installer for everyone, and it does not ask what the person came for. Home always shows
Stacks and Containers as sections of equal weight. When one has not been used yet it is a single line in the same style, with its own
one action, and the same is true in the other direction; a person who uses both sees both in full, and with many stacks Containers stays
pinned and has its own tab, so it never falls below the fold. The window is always titled "Doze".

- **The title bar:** Home, one tab per stack, and a **Containers** tab, at the same level. A stack tab opens that stack's pages. The
  Containers tab opens **Containers** (grouped by Compose project or stack; logs, a shell, files, ports, the domain, the wake time),
  **Images** (with repositories under their ECR names), **Volumes**, **Networks** and **Engine** (state, memory, disk, the sleep
  policy of 4.2, updates, diagnostics).
- A `[container]` service in a `doze.hcl` is a client of the machine engine: it shows in its stack, on the Map, in Activity and in
  Needs you, and it also appears on the Containers page, tagged with its stack.
- ECS tasks and services show the same way, tagged with their cluster.
- **One menu bar item**, with a Stacks section and a Containers section. Standalone users with no app get the CLI and that item (no GPUI).
- A separate GUI later is a new shell over the same brain crate, so the choice is reversible.

**Being found by other tools.** The first time a container is run from the app, one sheet asks "Make Doze the default Docker?"
(reversible, one password prompt, with the reason); Settings › Docker keeps it. A person who never runs a container is never asked. Without it, the pinned `doze` context, `doze engine env` and a **Tools check** in
Settings cover editors, Testcontainers and dev containers (`JOURNEYS.md` J13).

**What every release must handle**, from the review (`UX.md` section 4): disk visibility and a safe reclaim with a preview and a bin
(G4); the named reasons an engine will not start (G5); port and name conflicts with the holder named (G6); proxy, CA, VPN and offline
(G7); the wake time on each container (G8); registries and rate limits (G9); x86 images (G14); limits and out-of-memory messages
(G15); trust and safety (G19); diagnostics (G11); updates that wait for idle with one step back (G12); team config (G13); data safety on
stop (G21); an honest comparison page (G22); accessibility (G23); no account, no telemetry by default (G25).

**Stacks that mix modules, apps and containers** (`doze.hcl` already has `module`, `app` and `task`; `container` joins them). Services
reference one another the same way whatever their kind: `module.db.url`, `app.api.url`, `container.fx-rates.url`, as in
`apps/doze-app/fixtures/acme/doze.hcl`. Modules and apps run on the host; containers run in the VM (macOS, Windows) or on the host
kernel (Linux). That boundary is where the open items are:

| # | Open item | Why it matters | Answer to find |
|---|---|---|---|
| X1 | **One address that works from both sides.** A reference such as `module.db.url` must work for an app on the host and for a container in the VM, and a container cannot use `127.0.0.1` for the host | without it a `[container]` cannot reach the stack's own Postgres | prefer one `.doze` name that resolves to the right place from both sides (the VM's DNS forwards `.doze` to `doze-names`); fallback is a per-consumer address. **Test raw TCP, not only HTTP** (Postgres, Valkey, Kafka); `.doze` names so far describe HTTP front doors. Settle in E0 |
| X2 | **Waking across kinds.** If an app, module and container depend on one another, waking one wakes the others first and waits for healthy | otherwise the first request races a half-awake stack | extend the dependency model from Compose `depends_on` to references across kinds; check what app-to-module does today before designing |
| X3 | **Mixed wake cost.** A module wakes in about 15 to 30 ms; a container on macOS about 200 to 350 ms after a few seconds idle | a mixed stack wakes at its slowest member's pace | show the wake time per service on its tile and in Needs you (G8); never present a mixed stack as uniformly instant |
| X4 | **Names for a container in a stack** | `svc.stack.doze` for stacked containers and Compose services (section 9, Names) must agree with the module and app names in the same stack | one scheme, checked in `doze-names` |

A **mixed stack** (an app, a module and a container, each referencing the others, plus a task) is part of the compatibility corpus and of
the E4d check.

**The parity checklist** (`UX.md` section 5) of what a Docker Desktop user expects is part of the definition of done for E12: each
row is done, planned, later, or refused, and the refused ones are said first on the comparison page.

**Launch timing** (`UX.md` D17) is **decided: containers are in Doze 1.0.** They ship as a complete product that passes T1 to T8, not a
preview, so every stage, E0 to E12, is on the 1.0 path (section 10).

**Installing.** One installer for everyone, named Doze, that does not ask what the person came for and carries the engine. The same engine
is also reachable without the app: `doze engine install`, a one-line install for people with neither, and possibly `doze-aws containers install` (only if the signed-download code is light
enough to put in that binary; otherwise `doze-aws` prints the one-liner). A version handshake keeps `doze-aws` and the engine
compatible.

**AWS-only users.** `doze-aws` plus the engine, with no app, is complete: tasks and logs through the AWS APIs and the `doze-aws`
console, the Docker socket off. Everything that does not need containers keeps working without the engine; the container-backed
calls fail with a plain message naming the fix, and `doze-aws doctor` says the same. Nothing downloads silently.

**Names.** The engine links `doze-names` and claims its names there, and its setup is one prompt (the same trust step), run from
the engine's own `doctor` and install flow, not only from the app. The app shows names and routes; it does not own them.
*Open:* the scheme for a container with no stack. It must not collide with apex names such as `aws.doze`; stacked containers and
Compose services take the qualified form `svc.stack.doze`.

## 10. What Doze 1.0 contains

**Decided 2026-11-27: all of it.** Doze 1.0 contains every stage of section 11 (E0 to E12), on macOS, Linux and Windows:

| In 1.0 | Stages |
|---|---|
| The engine on all three platforms, one installer named Doze, the Docker socket and context, Compose, image build | E0 to E4c |
| Mixed stacks: `[container]` in `doze.hcl`, references that work from the host and the VM, wake across kinds | E4d |
| ECR on the local registry, EC2 networking, ECS tasks and services, ELBv2, events, schedules and Step Functions delivery, container-image Lambda with the Extensions API | E5 to E10 |
| Containers and stacks as equal peers: Home, the Containers tab, the front door, the default-Docker offer in context | E11, E11a |
| Trouble and care: disk, diagnostics, updates that wait, export, x86 images, the compat kernel, the tools corpus | E11b, E11c |
| The parity checklist and the comparison page; the weight and wake gates met on each platform; the other plans revised | E12 |

This makes 1.0 later and much larger than a 1.0 without containers, and that was the owner's choice. The plan does not shrink the scope to
protect the date. It protects the date by how the work is arranged (11.1), and by letting the E0 measurements, not taste, say if
something cannot meet its gate on a platform. Anything that fails a gate is then a decision the owner makes with numbers in front of them.

What still needs no engine, and keeps its present answers on a machine without one: `doze-aws` and the modules. A stack that declares a
container on a machine where the engine is not installed (a teammate's checkout, say) gets a plain message naming the fix, never an
unknown-block error. EKS, CodeBuild, Batch and App Runner stay out of 1.0, as section 1 says.

## 11. Stages

Each stage ends with a check that can fail. The AWS stages also end with recordings from real AWS, taken early because they cost
usage and time and are most of the work.

| # | Stage | Done when |
|---|---|---|
| E0 | **Spike on macOS, Linux and Windows.** Minimal VM (macOS, Windows) and host-native path (Linux), guest agent, **our own kernel (4.1)**, one image, the suite of section 5 against Kiri, Colima and Podman where they exist on the platform | numbers exist for every row on every platform, **including wake after 25 s, 5 min and 30 min idle**; port reachability by guest address, and bind-mount speed, are each answered yes or no; the cause of the macOS idle penalty is found or its floor is accepted in writing |
| E1 | `doze-oci`: references, registry client, store, layer conversion | pulls and converts the images of the suite; fuzzed parsers |
| E2 | Linux-native engine: `doze-guest` on the host, rootless where possible, the control protocol, the CLI | the suite runs on a plain CI runner with no VM |
| E3 | The VM path on macOS, then Windows through WSL 2; sleep and wake; socket activation | idle shows no process; wake time and memory meet the E0 targets |
| E4 | `doze-oci-registry`; the Docker-API shim and the `doze` context | `docker run`, `pull` and `push` work against it |
| E4a | **Image build:** BuildKit as a pulled, reaped container; `docker build` and buildx through the shim | an image with several stages and a cache mount builds and runs; idle shows no builder |
| E4b | **Compose, the real plugin** (section 6.1, step 1) | a set of real-world compose files (web, database, queue, worker, with `build:`) comes up, wakes and goes down; the plugin's own tests for the shapes in scope pass |
| E4c | **Compose, native layer** (section 6.1, step 3) | the same files appear as a stack in the app, wake in dependency order, sleep when idle, and agree with the real plugin on `ps` and `logs` |
| E5 | **ECR**: `aws-ecr` on the registry, the hostname route and certificate, tokens, lifecycle, policies, pull-through cache | `get-login-password | docker login`, push, pull and a lifecycle run, and the conformance labels for ECR |
| E6 | `aws-ec2net` | CDK's and Terraform's network setup applies and describes back; recordings match |
| E7 | **ECS tasks:** task definitions, `RunTask` to `StopTask`, the state machine and stop codes, metadata and credentials endpoints, logs, ECS Exec | a recorded task lifecycle matches label for label |
| E8 | `aws-elbv2` and ECS services: deployments, the circuit breaker, load balancer registration | a service behind an ALB rolls out and rolls back as recorded |
| E9 | Events, targets, Step Functions | `.sync` returns the real task description; a rule and a schedule start a task |
| E10 | **Lambda container images**, with the Extensions API | an image function runs through the Runtime API, warm and cold, on both architectures |
| E4d | **Mixed stacks:** `[container]` in `doze.hcl` and its parser and lint; references that resolve from the host and from the VM (X1, X4); wake ordering across kinds (X2); the wake time per service (X3) | the mixed-stack corpus entry (an app, a module and a container referencing each other, plus a task) comes up, wakes in order, and talks over raw TCP both ways |
| E11 | The pages and the menu bar section; the "Add containers" card for a machine that has Doze without the engine; `doze engine install` | the install and the pages work from a clean machine |
| E11a | **Home and the front door:** one installer named Doze, Home with Stacks and Containers as equal peers and the one-line quiet peer, Containers as an always-present tab, the default-Docker offer in context, the Tools check | a clean-machine walk on each platform meets T1 to T5, with the swap test passing on Home for containers only, stacks only and both |
| E11b | **Trouble and care:** disk visibility and reclaim with a preview and a bin, the diagnostics bundle, updates that wait for idle with one step back, `doze export`, the named engine-start failures | each failure of `JOURNEYS.md` J14 is reproduced and shown with its fix; an update with a database running loses nothing |
| E11c | **Compatibility:** x86 images, the compat kernel, the tools corpus (VS Code, JetBrains, Testcontainers, `kind`, dev containers) | the corpus passes on macOS and Linux; each Windows row is measured or refused with the reason |
| E12 | Conformance and weight written up; the Docker Desktop parity checklist and the comparison page done; `SCOPE.md` and the other plans revised | the numbers are in `weight.md`; T1 to T8 hold; the rows below are changed |

E7 to E10 can overlap once E5 and E6 are done. The pages (E11) can start any time after E3 against a stub, and E11a is not optional polish: it is what makes containers a peer of stacks, so it starts as soon as the engine runs. E4c and the pages for compose projects follow E4b. Every stage from E3 on is checked against the wake gates of 4.2 on each platform it supports.

### 11.1 Work tracks, so the scope can run in parallel

Everything is on the 1.0 path, so the stages are arranged in tracks that can move at the same time. The critical path is
E0, then E2 and E3, then E4, then E5 and E6, then E7, then E8 to E10; the other tracks hang off it.

| Track | Stages | Starts | Notes |
|---|---|---|---|
| Core | E0 (macOS), E1, E2, E3 (macOS), E4 to E4d | now | Linux-native first (E2): it is the CI path and the reference every platform is judged against |
| **Windows** | E0 (Windows), E3 (Windows), the Windows halves of E4 to E4d, E11b and E11c | the coming week, with a friend | see below |
| Product | E11 to E11c: Home, the Containers tab, the front door, the pages | after E3 runs, against a stub before | the swap test (T1) applies from the first screen |
| AWS | E5 to E10, with the real-AWS recordings taken early | recordings now; code after E4 and E6 | recordings cost usage and time and are most of the work |
| Kernel | our own guest kernel (4.1), the compat kernel | E0 | an experiment kernel of 6.5 MB already boots and runs a real server |

**The Windows track, first week** (everything below is a question to answer, not a result):

1. **Run the E0 experiments on Windows 11 with WSL 2.** The scripts exist from the macOS round (`EXPERIMENTS.md`; they live outside the
   repository today and should be moved into it, for example under `spikes/`, before they are handed over). They speak the Docker API
   over a socket, so a stand-in engine in WSL 2 (a plain `dockerd`) plays the part Colima played on macOS. Measure: a real server's
   start after 0.2 s, 25 s, 5 min and 30 min idle; cold start; memory as the VM's real footprint (not a process list); published-port
   latency; bind-mount speed from `C:\` and from `\\wsl$`; and what WSL does with idle memory.
2. **Pick the substrate.** WSL 2 is the expected choice. It can be pointed at a custom kernel in `.wslconfig`, but that setting is global
   to the user's other distributions, so using our kernel there is a decision with consequences; the alternatives are Microsoft's
   kernel with feature detection, or our own Hyper-V VM. (Unverified: all of this is from memory and needs the Windows machine.)
3. **Answer the Windows-specific questions:** how the Docker API is exposed (a named pipe is what Windows tools expect, and a socket
   inside WSL is not), `.doze` name resolution from Windows and from inside WSL, localhost forwarding, the firewall and Defender
   prompts, Home edition, and where the engine's data lives.
4. **Write the answers into `EXPERIMENTS.md` and section 4.3**, replacing "numbers not yet measured", so E3 on Windows starts from facts.


## 12. Changes this makes to `docs/port/aws/SCOPE.md` and the stage notes

- ECS and ELBv2 leave the "FAIL by default" row when they ship (in 1.0, section 10) (EKS, Batch and App Runner stay on it).
- The Compute "STAY CUT" row loses container-image Lambda and the Extensions API; decision D3 is narrowed to Step Functions
  integrations the add-on still does not serve.
- `a12-eventbridge.md`, `scheduler.md` and `a14-stepfunctions.md` keep their present wording for when the add-on is absent, and
  gain the delivery rules of section 8.
- `docs/port/aws/PLAN.md` gets the new stages and the recording budget.

## 13. Risks and open questions

| | |
|---|---|
| Recordings | ECS, ELBv2 and the EC2 networking calls need real AWS recordings; budget and a safe account first |
| ECR hostname | can a `doze-names` route carry `*.dkr.ecr.*.amazonaws.com`, and what does a client outside the engine need to trust |
| macOS idle penalty | a real server starts 150 to 300 ms slower after 10 to 20 s idle, on any guest (reproduced on a hand-built kernel with no container code); cause unknown, found by host-side tracing in E0 or accepted as the platform floor |
| Linux and Windows wake and idle cost | not measured at all; Linux is expected to be near native, Windows through WSL 2 is the larger unknown |
| macOS port path | guest address reachable from the host (to verify in E0); otherwise a relay (measured fast enough), with no timeout and retry on the wake path |
| Compose fidelity | the real plugin is the floor; the native layer must not diverge silently from it |
| Image build | BuildKit is heavy; it must stay a pulled, reaped container and never a resident process |
| Kernel ownership | our own kernel means building, signing, patching and shipping source offers per architecture, in return for size and control |
| macOS bind mounts | virtio-fs speed with large trees; may need a different strategy for hot directories |
| Windows | WSL 2 sets the guest kernel unless a global custom kernel is chosen; Windows containers are impossible and refused; no measurements yet (11.1) |
| CI | nested virtualisation is rare; the Linux-native path (E2) is the answer and goes first |
| Security | running arbitrary images; the VM is the boundary on macOS and Windows, user namespaces and seccomp on Linux |
| Names for stackless containers | scheme to decide (section 9) |
| Capacity providers | Auto Scaling group backed providers are deferred (section 8) |
| Scanner | none in the add-on; optional later (section 7) |
| Cloud Map, Application Auto Scaling, Container Insights | deferred; real ECS stacks often use them, so revisit after E9 |
| Zip Lambda on real base images | optional fidelity choice, not decided |
| Launch timing and scope | **decided: all of it, on three platforms, is in 1.0**, which makes 1.0 later and much larger. The risk is slipping, not shape. Mitigations: the tracks of 11.1, Linux-first, recordings taken early, and the E0 gates deciding what each platform can honestly ship, with the owner choosing on numbers |
| Windows capacity | the Windows track starts the coming week with one helper and has no measurements yet; E0 on Windows is the first thing to unblock |
| Host and VM addresses | a mixed stack needs one reference to work from the host and the VM, including raw TCP (X1); unproven until E0 |
| Tools that ignore contexts | editors and test libraries that look only at the system socket; answered by the default-Docker offer and the Tools check, and tested in the corpus |
| What "sleeping" means to Docker clients | a declared service that sleeps must not look dead to `docker ps`, Compose or Testcontainers (`UX.md` D11); ad-hoc containers never sleep |
| Disk | a growing disk image and a feared prune are where Docker Desktop loses trust; preview, a bin and a visible breakdown are required |
| Compat kernel | Kubernetes-in-Docker, nested containers and systemd need a larger kernel than the default; a second build to maintain |
| Size | this is a large part of the product; the stages are ordered so each one is useful alone (E4 is already a Docker engine, E5 a registry, E7 a task runner) |

## 14. Not verified

Sections 1 to 3 and 7 to 13 are written from the repository's documents and Kiri's README, not from running anything. Sections 4.1 to
4.3 and 5 use the macOS experiments in `EXPERIMENTS.md` (one machine, an Apple M5 Max, two to fifteen repeats per row). Confirmed by
experiment: wake costs on macOS, the idle penalty and where it is not, that a pause keeps memory, that snapshot restore loses to a boot, the
bind-mount slowness, the port speed, and that a 6.5 MB hand-built kernel boots and runs a real server.

Still unconfirmed: **anything on Linux or Windows**; the cause of the macOS idle penalty; that Virtualization.framework's NAT attachment
gives the host a route to the guest address; that `doze-fetch` can carry a third artifact kind; that a `doze-names` route can carry the
ECR hostname; that BuildKit as a reaped container meets the idle gate; that the real Compose plugin works against the shim for the shapes
in 6.1; and every number taken from Kiri's README, which are its own measurements.
