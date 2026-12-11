# Doze Containers: the integration map

> **Since the repository split (2026-12):** this engine lives in [doze-dev/doze-containers](https://github.com/doze-dev/doze-containers),
> and the rest of doze in [doze-dev/doze](https://github.com/doze-dev/doze). Paths below that are not in this repository
> are doze's: the CLI (`crates/doze-cli`), the app (`apps/doze-app`), `crates/doze-os`, the app bundle
> (`xtask/src/app_*.rs`, `packaging/darwin/engine-smoke.sh`), and the containers protocol in doze's SDK
> (`crates/doze-oci`, `crates/doze-runspec`, `crates/doze-containers-proto`, `crates/doze-containers-client`, taken
> here by the tag `sdk-vX.Y.Z`). Branch names below (`containers-plan`, `containers-doze`) are from before the split;
> their history is in the archive.

Status: research only, 2026-12-03. Nothing in this file is built or decided by it. It maps where the standalone engine
(branch `containers-plan`, 85 commits ahead of `origin/main` 1619cf444 and 0 behind) has to meet the rest of Doze, so an
integration plan can be written. Paths are relative to the repository root. **(inferred)** marks a conclusion drawn here;
everything else was read in the files named. Section 2 was updated by the cleanup pass of 3 Dec (bridges, assets). Note: the local `main` ref in the shared checkout is stale (4e76a0da3,
24 Nov); `origin/main` is the reference.

## 1. What was decided about how containers appear in Doze

| Decision | Where |
|---|---|
| Containers ship **in Doze 1.0, all of it** (engine on macOS, Linux, Windows; ECR, EC2 networking, ECS, ELBv2, events, image Lambda) | PLAN.md header, §10; UX.md D17 |
| **Stacks and containers are peers.** Neither is the front door, a mode or a default; eight tests T1-T8 can fail a release (swap test, no mode/question, unused side is a quiet one-line peer, peers in navigation, one installer named Doze, Doze things work on both, doors both ways offered once, weight/wake honest) | UX.md §1; PLAN.md §2 (last rule), §9 |
| **No first-run chooser** (D12 rejected), window always titled "Doze", one name (D14), "add-on" never appears in the product | UX.md §6 D12, D14; JOURNEYS J6 |
| **Navigation (D13):** title bar = Home, one tab per stack, and an always-present **Containers** tab at the same level. Containers tab opens Containers (grouped by Compose project or stack), Images (ECR names), Volumes, Networks, Engine. Not under Settings or Machine | PLAN.md §9; JOURNEYS J6 step 4 |
| **Home:** two equal sections, Stacks and Containers; empty side = one line in the same style with its one action ("Containers · none yet · Run an image"); with many stacks Containers stays pinned | JOURNEYS J6 steps 2-3 (state table) |
| **Bell / Needs you:** one bell holds a stack's failed health check and a container's OOM kill in the same words; container items: crash, disk full, port clash, failed pull, slow wake (>1 s, "keep this one awake") | JOURNEYS J6 step 5; UX.md §5 "Doze things", G8 |
| **⌘K:** every container verb ("open web", "logs db", "wake engine") | UX.md §5 "Doze things" |
| **Default Docker offer, in context (D15, G2):** the first time a container is run **from the app**, one sheet "Make Doze the default Docker?" (reversible, one password); Settings › Docker keeps it; a stacks-only person is never asked. Otherwise the `doze` Docker context, `doze engine env`, `doze engine shell-init`, a Tools check | UX.md G2, D15; PLAN.md §6, §9; JOURNEYS §1, J13, D2 |
| **Nothing about `docker` is automatic:** pinned docker CLI/Compose/buildx in `~/.doze/bin`, a `doze` context, never PATH, never `/usr/local/bin`, never `/var/run/docker.sock` unless asked | JOURNEYS §1; cli/proposal.md §"containers add-on" |
| **Sleeping services look running (D11):** a declared service asleep reads `running` to Docker clients with label `dev.doze.state=sleeping`; exec/start/attach/a request wakes it. Ad-hoc `docker run` containers never sleep (rule 1); opt-in by label `dev.doze.sleep=<secs>`. **Built** in the engine (`ContainerPhase::Asleep`) | UX.md G3/D11; JOURNEYS rule 1, D5; crates/doze-containers/notes/HISTORY.md "Decisions the owner may want to change" |
| **Declared `container` in `doze.hcl`** sleeps by default (`sleep = "idle"`, `"never"` for a worker), appears in its stack, Map, Needs you, and also on the Containers tab tagged with the stack; without an engine `doze up` says `needs … Install it: doze engine install`, never an unknown-block error | JOURNEYS J7; PLAN.md §9, §10 |
| **`.doze` names:** from `doze-names` only, never a scheme of the engine's; stackless container `name.containers.doze` (D7, proposal); stacked containers and Compose services `svc.stack.doze` (X4). The engine links doze-names and claims its names; trust setup is one prompt run also from the engine's own doctor/install | PLAN.md §2, §9 "Names"; JOURNEYS D7; UX.md §5 |
| **Cold wake (D20):** experience over optimisation. Never look broken (lists answer from state, held connections, no retry on the wake path); say it only where a person waits (CLI/app one line over the "noticeable" tier, a `Wake` event in `docker events`/Activity, the waking page for browsers over 1 s, menu bar "Asleep/Waking/Awake"); pre-wake on a `.doze` lookup, `doze up`, opening the Containers page or menu bar, Docker `_ping`, Mac unlock; Settings › Engine warm window (Off, 5, 30 default, 60 min, Always) priced on this Mac; numbers measured per machine | UX.md §8; PLAN.md §4.2; STATUS.md "Decisions" |
| **Mixed stacks (E4d):** `module.db.url`, `app.api.url`, `container.x.url` alike; open items X1 one address from host and VM (raw TCP too), X2 wake across kinds, X3 per-service wake time, X4 one name scheme | PLAN.md §9 table X1-X4, §11 E4d |
| **Doors (T7, J18):** a Compose project used on several days gets one quiet line "could be a stack… Preview" (`doze stack import compose.yaml --preview`, proposal); a stack's `container` gets one line "also on the Containers tab". Dismissable for good | JOURNEYS J18 |
| **One menu bar item** with Stacks and Containers sections; the engine's tray section via `doze-os::ui` | PLAN.md §3, §9 |
| **Settings pages:** General, Resources, File sharing, Network, Docker, Advanced | JOURNEYS J6 "Settings" |
| **CLI words (D1):** `doze engine …`, `doze containers`/`cs`, `doze docker`, `doze compose`, `doze import`, `doze shell`; existing verbs (`logs why url open wake sleep pin connect doctor trust`) take a container name; no `doze run`/`doze ps` reuse | JOURNEYS §1, D1; cli/proposal.md:130-172 |
| **Rules for the integration:** the engine has no dependency on the app (the app is one client); `doze-aws` reaches the engine only over its control protocol and never links it | PLAN.md §2 |
| **Rule for now:** until doze-kafka, doze-app and doze-aws wrap up, nothing outside the containers crates depends on them | STATUS.md:6-12 (owner, 2026-11-29) |
| Stages: E4a build, E4b real Compose, E4c native Compose layer ("files appear as a stack in the app"), E4d mixed stacks, E11 pages + menu bar + `doze engine install`, E11a Home and front door, E11b trouble and care, E11c compatibility; tracks Core / Windows / Product / AWS / Kernel | PLAN.md §11, §11.1 |

There are no separate storyboard or mockup files: the storyboards are the ASCII screens in JOURNEYS.md (J1-J18).

Stale statements to correct when the plan is written: `docs/port/cli/proposal.md:130-135` still says containers are an
add-on "not part of the first release" (superseded by D17); UX.md §1 and §6 D17 predate parts of the revision;
`crates/doze-containers/notes/HISTORY.md` (the engine's dated notes, moved from NOTES.md unchanged, so its line
numbers hold) "What hooking into Doze will need" (l.293-324) predates networking (`hostname` and ports have since been built
in pass 2/3, the `.doze` name has not).

## 2. The engine's integration surface

**Binaries** (`crates/doze-containers/Cargo.toml`): `doze-containersd` (`src/bin/daemon/`) and `dzc-test`
(`src/bin/dzc-test/`, a test client, "not to be shipped", notes/HISTORY.md:319). macOS helper `doze-vmm` (Swift,
`crates/doze-containers/vmm/vmm.swift`, built and ad-hoc signed with `vmm/ent.plist` =
`com.apple.security.virtualization` by `cargo xtask containers-assets`); one per VM, outlives the daemon, holds the warm-window deadline.

**Sockets** (`src/config.rs:104-113`): `RUN/engine.sock` (control protocol) and `RUN/docker.sock` (Docker Engine API).
One accept loop speaks both, told apart by the first byte (`{` = control), so one activated socket is enough and the
Docker socket can be a symlink (notes/HISTORY.md:113, 297). Also `RUN/vmm.sock`, `RUN/vmm.lock`, `RUN/vsock.sock`
(the helper's vsock descriptor handover; the old `RUN/agent-*.sock` bridges are removed),
`RUN/daemon.lock` (one daemon per run dir). No registry port: the loopback listener (`--registry-port`) was
removed on 2026-12-11, since ECR is to be served by doze-cloud itself; the engine's registry is reached only by its
builder, inside the VM.

**Directories** (`src/bin/daemon.rs:44-60`, `src/host.rs:556`): `--data`/`DOZE_CONTAINERS_DATA` (store, layers, state,
logs, `vm/data.img`; must be APFS on macOS for free clones), `--run`/`DOZE_CONTAINERS_RUN` (≤103-byte socket paths,
user-private), `--assets`/`DOZE_CONTAINERS_ASSETS` (helper, kernel `Image`, `initramfs.cpio`). macOS has **no
default**: all three are required. Linux defaults `/var/lib/doze-containers`, `/run/doze-containers`, the exe's dir.
Dev setup: `spikes/e0-containers/engine/env.sh` (`~/.doze-engine-dev/data`, `/tmp/dze-$UID`, the newest set under
`target/containers-assets/`).

**Flags** (`daemon.rs:73-120`): `--memory --cpus --warm-secs --idle-exit-secs N|never --reclaim-idle-secs
--sleep-heavy-secs N|never --waking-page-ms --pull-workers --no-net --socket-group --inherit
--balloon-continuous --heartbeat-ms --stream-min-mb`. These are what Settings › Engine/Resources would set.

**Starting** today: `dzc-test` starts the daemon when the socket does not answer; `dzc-test launch -- docker …` also sets
`DOCKER_HOST`. `--inherit` takes one listening socket on stdin (launchd `inetdCompatibility` Wait=true; systemd
`StandardInput=socket`), with no FFI. Linux: `crates/doze-containers/assets/linux/doze-containers.{socket,service}` and
`install.sh` (root, group `doze-containers`, `/usr/local/lib/doze-containers`, SELinux `bin_t` labels) — built and
tested. **launchd activation has never been run** (notes/HISTORY.md:277). No signal handlers; SIGTERM via `signal-hook` flag,
`engine.hand_over()` leaves the VM with its deadline. The daemon exits when idle but **stays while any port is
published** (STATUS.md "Decisions").

**Assets** (updated 2026-12-03): one entry point, `cargo xtask containers-assets` (`xtask/src/containers_assets.rs`):
kernel Linux 6.18.58 (tarball sha256 pinned) from the fragments in `crates/doze-containers/assets/kernel/`, checked
against `config.lock`, built in a Debian container pinned by digest on the local Docker; the agent's static build
(`opt-level = "z"`) as `initramfs.cpio`; the helper built and ad hoc signed; `--linux` adds the Linux tarballs; a
`manifest.json` the daemon checks at start (`src/assets.rs`). Output `target/containers-assets/<version>-<commit>/`.
Data disk: formatted by the engine with `doze-ext4` (no asset).

**Control protocol** (`crates/doze-containers-proto/src/control.rs`, `CONTROL_PROTO = 1` in `lib.rs:120`): NDJSON over
the Unix socket, a `Hello {proto, peer, version, stream}` each way, `Request {id, op}`, `Frame {id, ok|err|event|end}`,
multiplexed by id, `cancel` ends a stream; byte streams (logs, attach, exec) open a second connection with a one-shot
`StreamTicket`. Ops: `engine.status` (never wakes), `engine.wake`, `engine.stop`, `events {since}` (resumable by
`seq`, never wakes), `image.pull` (stream of `PullProgress`, host-side, no wake), `image.list`, `image.remove`,
`container.create` (`Create {name, image, request: ContainerRequest, sleep: Default|Never|After(s), stack, auto_remove}`),
`container.start|stop|signal|remove|list|inspect|logs|exec|attach`, `stream.resize`, `volume.create|list|remove`,
`disk.usage`. Views: `EngineView` (vm phase Asleep/Waking/Awake/Stopping/Failed, step, problem, footprint, running,
sleeps_at, version, `wakes_in_ms`, `warm_bytes`, last reclaim), `ContainerView` (phase incl. Asleep/Waking, health,
`stack`, `hostname`, request, sleep), `ImageView`, `VolumeView`, `DiskView` (images/containers/volumes/build
cache/logs/reclaimable). Events: Engine, Container, ContainerRemoved, ExecExited, Pull, **NeedsYou(Fault)**, **Wake
{cause, took_ms, stages}**. Missing for the plan: networks, ports/published-port listing as its own op, engine
config/update, a "version handshake" beyond `proto`, diagnostics, import/export, name claims.

**Client**: `crates/doze-containers/src/client.rs` (138 lines, blocking, std `UnixStream`) — but it lives in the heavy
engine crate. `doze-containers-proto` depends on `doze-runspec` and `doze-oci` (serde, sha2, flate2/zlib-rs, ruzstd,
doze-fs). **(inferred)** A Doze client should be a small crate (proto + a client like `client.rs`) so the CLI/app do
not link the engine; whether LTO drops the codec code of `doze-oci` must be measured against the weight lines.

**Standalone-ness** (read, Cargo.toml grep): no crate outside the containers set depends on doze-containers,
-proto, -policy, doze-oci, doze-oci-registry, doze-dockerapi, doze-compose, doze-runspec, doze-guest, doze-ext4. Shared
with Doze: only `doze-fs`. `doze-compose` has no dependent yet (it is for E4c).

## 3. Doze today, component by component, and the hook point

### 3.1 doze.hcl (doze-hcl, doze-config)
- Parser: `crates/doze-hcl` (language), `crates/doze-config` (`load.rs`, schema). Kinds: `doze_config::Kind {module, app,
  service, task}` (`model.rs:18`); `kinds.rs:17` `RESERVED`, `:19` `FUTURE = ["recall"]`, `head_of` (:44);
  `runnable.rs:66` declares `service`/`task`. Structs `Instance` (:195, `spec: Spec {None, Command, Module}` :185),
  `ServiceDecl`, `TaskDecl`, `Defaults`, `Config`.
- No `container`/`image`/`compose` block exists. Fixture `apps/doze-app/fixtures/acme/doze.hcl` has apps api/web/worker,
  `module postgres "db"`, `module valkey "cache"`, `task "migrate"` — no container yet, although PLAN.md §9 cites it as
  showing `container.fx-rates.url` **(the fixture on this branch has no container; the plan's reference is aspirational)**.
- Hook: a new `Kind::Container` (+ `Spec::Container`), parsing/lint, references `container.<n>.url`, and the
  "engine missing" message (J7). Closest prior art: `doze-detect/src/render.rs:80-91` renders a compose image as a
  `service` with `run = "docker run …"`.

### 3.2 The stack daemon (doze-daemon, doze-engine, doze-bind)
- One daemon per stack: `doze up` → `doze_daemon::ctl::start` (`ctl.rs:147`) re-execs `<exe> __daemon --config`
  (`ctl::ARG`, caught at `doze-cli/src/process.rs:140`). Run dir `<data_dir>/run/` with `doze.admin.sock`. No launchd.
- `entry.rs::stack()` (:250) → `doze_config::stack::to_stack` (`stack.rs:53`) → `service()` maps task → `Service::task`,
  app/service → `Service::process`, module → `Service::planned(name, planner)`. Engine kinds
  `doze_engine::stack::Kind {Process, Planned(Arc<dyn Planner>), Task}` (`doze-engine/src/stack.rs` ~98).
- Sleep/wake: the daemon fronts every instance itself (`doze-daemon/src/front.rs`): a connection wakes
  (`Cause::Connection`), is held, spliced to the backend; reaper (`doze-engine/src/reaper.rs`), lifecycle
  `reaped → booting → active ⇄ idle` (`lifecycle.rs`); names/ports bound per instance by `doze-bind`.
- Hook **(inferred)**: a container instance as a new `Kind` or a `Planner` whose boot/stop are control-protocol calls
  (`container.create/start/stop`, `Sleep::Never` since the stack daemon owns idleness) — so the stack's front door,
  reaper and wake ordering (X2) apply unchanged. Two sleep owners must not fight: either the stack daemon decides
  (container `sleep=Never` in the engine) or the engine does (`Sleep::After`) — owner decision (Q4).
- X1: a container reaching `module.db` on the host needs an address that works in the VM (the VM's router is the Mac,
  `host.docker.internal`; on macOS names live on `198.19.x.y` translated by netd). By name, carried by the helper
  (decision 0024, 9 Dec): netd answers only the Mac's own connections.

### 3.3 Control API of the stack daemon (doze-control)
- "control protocol 2": NDJSON over `doze.admin.sock`, hello `{"hello":{"proto":2,"client":"app"}}`, `Op` enum
  (`types/ops.rs:42`), `Topic` (instances, stats, journal, logs, console), server `doze-daemon/src/session.rs`,
  `unary.rs`. The engine's protocol has the same shape but is a separate protocol (`CONTROL_PROTO = 1`) — the CLI and
  app would speak two protocols. Main merged #180 "control-on-tokio" (25 Nov+).

### 3.4 The `doze` CLI (crates/doze-cli)
- clap `enum Cmd` (`src/cli.rs:59`), dispatch `src/cmd.rs:58-111`, one file per command in `src/cmd/`. Hidden words
  `lib.rs:168` (`__daemon`, `__doze-netd`, `__fetch`). Daemon access: `src/stack.rs:33-117`.
- No container command; the about text says "Real local services without Docker" (`cli.rs:20`, `help.rs:26`,
  `init.rs:259`) — fails the swap test T1 as written.
- Hook: `Cmd::Engine(..)`, `Cmd::Containers`, `Cmd::Docker`/`Compose` pass-through, `Import`, `Shell`; existing verbs
  (`why logs url open wake sleep pin doctor`) resolving a container name; `doze doctor` gaining engine facts (G5).
  Exit code 10 `machine` when the engine is absent (cli/proposal.md:135, 253).

### 3.5 The desktop app (apps/doze-app) and its brain (crates/doze-desk)
- One binary: GUI + whole CLI (`own::as_cli()`) + stack daemon (`__daemon`). Entry `src/main.rs:86`, `app::run`
  (`src/app.rs:213`), `pump` (:174) feeds `Root::apply` and `around::on_batch` (menu bar, notifications).
- Navigation: `src/shell/nav.rs:13` `enum Screen {Library, Stack, Instance, Logs, Empty, Settings}`, `Root::go` (:83),
  `refresh_tabs` (:212); render `src/shell/mod.rs:344`; history `shell/history.rs:70`; `doze://` links `link.rs:14`;
  title bar `src/shell/titlebar.rs` `tabs()` (:233: Home, stack tabs, pending). **Containers tab = new `Screen`
  variant(s) + always-present tab after Home.**
- Home = Library: view `src/library/mod.rs` (`render` :244), rows `library/rows.rs`, parts `library/parts.rs` (empty
  state :214); model `crates/doze-desk/src/library/mod.rs` `Library {stacks, counts, steps, machine, others}` (:27),
  `fn library` (:108). **Containers section = a peer field/model + a view block; the one-line quiet peer in both
  directions (T3) means the Stacks empty state must be restyled too.**
- Status words: `crates/doze-display/src/look.rs` `enum Look` (:46) shared by CLI/window/menu bar — "asleep",
  "waking" with a time (G8) go here.
- ⌘K: model `crates/doze-desk/src/palette/mod.rs` (`Row`, `Doing`, `DoKind` :155, `palette(stacks, &Ask)` :231,
  `Ask.extra`); `find.rs`, `verbs.rs`; app `src/overlays/palette.rs`, dispatch `src/shell/pick.rs:14`. Model searches
  `&[StackView]` only.
- Bell: `crates/doze-desk/src/attention/mod.rs` (`Attention`, `Item`, `FixKind` :138, `stack_items`, `machine_items`,
  `Steady`); app `src/shell/attn.rs` `items_now` (:138); view `src/overlays/bell.rs`. Engine `NeedsYou(Fault)` events
  map here.
- Menu bar / notifications: `src/around/`, `crates/doze-desk/src/tray/`, `doze-desk::notify`.
- Data: `crates/doze-desk/src/hub/` — discovery every 2 s (`doze_projects::running/list`), one `doze_control::Follow`
  per stack, `Changed {key: Option<StackKey>, parts}` (`Parts` in `changed.rs`), `Coalescer` → `Batch`. Everything
  is keyed by `StackKey`. Actions go through the app's own CLI as a subprocess (`act/stack.rs:183`, owner rule
  2026-11-14: privileged actions via the run sheet and the app's CLI).
- Hook **(inferred)**: an engine follower (in `doze-desk` or the planned `doze-containers-desk`, PLAN.md §3) holding
  one `events {since}` stream and answering lists from `container.list`/`image.list`/`disk.usage` (never wake);
  a new `Parts` flag or a second channel into `pump`; `engine.wake` when the Containers tab opens (D20 pre-wake);
  the default-Docker sheet on the first app-started run; actions through the CLI (`doze engine …`) per the owner rule.
- App plan status: `docs/port/app/PLAN.md` "proposed, not approved"; M0-M2 and most of M3 built; Activity removed
  2026-11-28 — **but UX/JOURNEYS rely on Activity** (T6, D20 "the app's activity", J7) — conflict to resolve (Q8).

### 3.6 doze-names and netd
- `crates/doze-names`: shared `<DOZE_HOME>/names.json`; `Tier {Apex, Qualified, Domain}` (`lib.rs:100`);
  `Registry::open(home, owner)` (`registry.rs:113`) → `claim`/`claim_at` → `Lease` (`claims.rs:24,31`) →
  `listen(port)` or `bind_addr()` + `forward(public, private)` (`listen.rs:23-50`) → `route("host:port")`
  (`front.rs:100,142`). Model to copy: `crates/doze-bind/src/apply.rs:180-215`, `doze-daemon/src/names.rs`.
- **Liveness is by pid**; an entry whose process is gone is pruned; `Registry::park()` (:249) keeps names 24 h with
  pid 0. `doze-containersd` exits when idle → its claims would vanish **(inferred)**: needs park, a long-lived
  claimant, or a new entry kind (Q5). Also the `.doze` lookup is the D20 pre-wake trigger: netd/the resolver would
  have to tell the engine (or launchd hold the socket) — no mechanism today.
- netd: label `dev.doze.netd` (`setup/mac.rs:18`), plist via `launchd_plist` (:32-61), script `plan_for` (:126-163)
  copies the **calling program itself** to `/Library/PrivilegedHelperTools/dev.doze.netd`, LaunchDaemon in
  `/Library/LaunchDaemons/`; run as `doze __doze-netd` (`lib.rs:83`). No separate signing: a copy of the signed
  `doze`. Linux: `/etc/systemd/system/doze-netd.service`, `/usr/local/libexec/doze-netd`.
- `ContainerView.hostname` is always `None` today.

### 3.7 doze-aws
- Nothing calls an engine. Lambda stores `PackageType: Image`/`ImageUri` (`aws-lambda/src/config.rs`, `code.rs:58`,
  `functions.rs`) and refuses at invoke (`aws-lambda/src/invoke.rs:103-105`; `rt/check.rs:46`). CloudFormation passes
  them through (`aws-cloudformation res/lambda.rs`, SAM `transform/sam.rs:155-228`); ECS/ECR "Not created"
  (`res/policy.rs`). Step Functions `ecs:runTask` → `States.TaskFailed` (`aws-sfn/src/integ/mod.rs:6-7`). ECS targets
  only in EventBridge/Scheduler tests. No `aws-ecs/ecr/elbv2/ec2net` crates.
- Hook **(inferred)**: `aws-lambda`'s runtime pool (`rt/mod.rs`, `rt/pool.rs`) gains an image path via the control
  protocol; new service crates for E5-E10. Rule: over the protocol only, never linking (PLAN.md §2). doze-aws weight
  line 20 MB / 310 packages / 16 MB idle applies to whatever client it takes.

### 3.8 Packaging, signing, updates
- `cargo xtask app-bundle` (`xtask/src/app_bundle.rs`): `Doze.app/Contents/MacOS/doze-app` + `doze` (symlink or
  `--cli` binary, id `dev.doze.cli`); `sign()` (:244-285) hardened runtime with `apps/doze-app/bundle/entitlements.plist`
  (**empty**); `notarise()` (:298-326). No slot for helper binaries or data assets, no per-binary entitlements.
- `packaging/darwin/dmg.sh`; Homebrew cask/formula templates (`packaging/homebrew/`, cask zaps only `dev.doze.app`);
  Linux `packaging/linux/nfpm-*.yaml` (`/usr/bin/doze`), `scripts/install.sh` (`~/.local/bin`, no root).
  `release.yml`: `cli` (macOS arm64, Linux amd64/arm64), `app-macos`, `linux-packages`, publish to `doze-dev/doze`. No
  signing secrets as of 2026-11-19.
- Updates: no self-updater; `doze update` (`crates/doze-cli/src/cmd/update.rs`) and `brew upgrade`, hands running stack
  daemons over. The engine's "update when idle, one step back" (J17, G12) has no home yet.
- Needed **(inferred)**: build kernel/initramfs/helper in CI (today a local Docker + `xcrun swiftc`); a signed helper
  with `com.apple.security.virtualization` under the product identity (its self re-exec "responsible process" untested
  when notarised, notes/HISTORY.md:308); a LaunchAgent (user, not root) with a `Sockets` entry for `engine.sock`; per PLAN.md §1
  the engine is "a separate signed artifact underneath (cached, pinned, updated on its own)", via `doze-fetch` as a
  third artifact kind (unverified, PLAN.md §14) — or bundled in Doze.app (Q1).

### 3.9 Weight lines and CI
- Enforced (`xtask/weight-limits.txt`, `.github/workflows/ci.yml`): `doze` 9,000,000 B / 240 pkgs (`weight-doze`);
  doze-app `release-app` 17,806,000 B / 660 pkgs under a 20 MB ceiling (macOS job); doze-aws 20 MB / 310 / 16 MB idle;
  doze-kafka lines. Rules: every rise needs a written reason (`docs/port/weight.md`); `xtask lint-size` (450-line
  files); `xtask fuzz-check` (a target per `// fuzz:parser`). doze-dev/doze's `docs/port/weight.md`, "The app's size profile": the app already
  carries the stack daemon and engine; projected ~15.15 MB.
- The containers gates (PLAN.md §4.2: daemon ≤20 MB resident and 0 idle, warm VM ≤300 MB, no wake-path retries) are
  not in CI. The engine binaries have no line in `weight-limits.txt`.
- CI is label/dispatch/merge-queue only. Jobs: `check` (ubuntu, `cargo clippy/test/doc --workspace --exclude
  doze-app`), `os` (Linux x64/arm, Windows x64/arm), `modules`, `windows` (`cargo check --workspace --exclude
  doze-app`), `windows-kafka`, `macos` (app, bundle, screenshots), weights, web/console, `supply-chain`, `fuzz`,
  `all-green`. No containers job.
- **Because `default-members = ["crates/*", …]` (Cargo.toml:9), merging puts every containers crate into `check`,
  `windows`, cargo-deny and lint-size at once.** State after the cleanup pass (3 Dec): `cargo check --workspace
  --all-targets --target x86_64-pc-windows-msvc` passes (the engine's Unix-only modules, its binaries and the agent's
  VM harness are `cfg(unix)`; on Windows the binaries say they run in WSL); cargo-deny passes; `cargo doc -D warnings`
  passes for the ten crates; **lint-size does not**: 38 files of the containers crates are over the 450-line hard
  limit (they predate the pass), and `cargo fmt --check` was made clean for them except `build/classic/{tests,tree}.rs` (formatting them would push them over the size limit). doze-guest's ring (b) tests are
  `#[ignore]` (root, a kernel); the Swift helper needs Xcode and is built only by `cargo xtask containers-assets`.

## 4. Collisions with in-flight work

| Work | What it touches | Collides with |
|---|---|---|
| `fixd-phase1` (PR #204, merge queue) and `fixd-linux-fix` | doze-names (`fixd*.rs`, `helper_build.rs`, `netd.rs`, `setup/mac.rs`, `setup/mod.rs`), new `crates/doze-os/src/launchd.rs` (`launch_activate_socket`, a socket-activated root job `dev.doze.fixd`), doze-cli, tools/machine-test | name claims for containers; launchd socket activation for the engine (it may supersede notes/HISTORY.md's stdin `inetdCompatibility` plan); helper install/reinstall |
| `origin/release-gone-connections` | doze-cli, doze-daemon, doze-module-host | the CLI and daemon hooks |
| `windows-kafka-ci` | `.github/workflows` | any new containers CI job |
| doze-app wrap-up (app PLAN M3-M5, `docs/port/app/PLAN.md`) | shell/nav, library, palette, attention, tray | every app hook in §3.5; Activity removal vs T6/D20 |
| doze-aws wrap-up (`docs/port/aws/STATUS.md`: React console, weight trim, registry shipping) | doze-aws, aws-* | E5-E10 crates, `aws-lambda` image path |
| doze-kafka (`kafka-025-preview`, docs/kafka) | kafka crates, console | little directly; shares CI/weight jobs |
| Recent `origin/main` merges (25 Nov-30 Nov) | #180 control-on-tokio, #175 names-hardening, #165/#166 names/daemon-lighter, #192 remove-activity, #187/#195 trust, #178 front-no-module-start | the doze-control, names and front-door code the hooks extend; containers-plan is level with `origin/main` today |

## 5. Constraints, in one place

- Peers rule (T1-T8): every surface touched (Home, tabs, bell, ⌘K, CLI help/about text, installer, docs) must pass the
  swap test; no chooser, no mode. Today's CLI tagline "without Docker" and the app's stack-only Home fail it.
- Standalone: the engine never depends on the app; doze-aws never links it; until the owner lifts the rule
  (STATUS.md:6-12) nothing outside the containers crates may depend on them.
- Weight: `doze` 9 MB and the app 20 MB lines include whatever client is linked; the engine needs its own lines;
  doze-oci in proto's dependency tree.
- Signing: virtualization entitlement on the helper only; the app's entitlements are empty on purpose.
- Socket paths ≤103 bytes on macOS; data on APFS.
- No retry/timeouts on the wake path (PLAN.md §4.2); lists never wake the VM.
- CI: the merge brings all containers crates into the workspace jobs (see §3.9).

## 6. Open questions for the owner

1. **Delivery of the engine on macOS:** inside Doze.app (bundle `Contents/Helpers/doze-containersd`, `doze-vmm`, kernel,
   initramfs; every install pays the disk) or a separate signed artifact fetched by `doze engine install`/`doze-fetch`
   (PLAN.md §1 says the latter; T5 forbids a visible second step)? Which binary is `doze-containersd`: its own, or a
   hidden word of the `doze` binary like `__daemon`/`__doze-netd` (weight vs. one signed binary)?
2. **Launch mechanism:** user LaunchAgent with `Sockets` + `--inherit` (notes/HISTORY.md, "What hooking into Doze will need") or the `doze-os::launchd`
   `launch_activate_socket` path from PR #204? Linux: system service (root, as built) vs. rootless user service
   (JOURNEYS J16 says rootless)?
3. **Default directories:** under `~/.doze` (`DOZE_HOME`) e.g. `~/.doze/containers/{data,assets}` and a short run dir
   — confirm, and whether `DOZE_HOME` overrides move the engine too.
4. **Who owns a declared container's sleep:** the stack daemon (engine `Sleep::Never`, the front door wakes it) or the
   engine (`Sleep::After`, its own port relay wakes it)? And who fronts its ports and name?
5. **Names:** who claims `.doze` names for containers when the engine daemon exits on idle (park, the stack daemon,
   netd, a new entry kind)? Confirm `name.containers.doze` (D7) vs X4's `svc.stack.doze` for Compose projects, and how
   a `.doze` lookup pre-wakes the engine (D20 point 3).
6. **Client crate:** a new light `doze-containers-client` (proto + blocking client) for doze-cli, doze-desk and
   doze-aws, or `client.rs` moved into proto? Does `doze-containers-desk` exist as a crate or live in `doze-desk`?
7. **Two control protocols** (stack control 2, engine control 1): keep separate, or plan convergence (same Hello shape)?
8. **Activity** was removed from the app on 2026-11-28; UX T6, D20 and J7 rely on it. Replace with the bell plus the
   Engine page, or bring a feed back?
9. **The word "engine":** Doze already has `doze-engine` (the stack runtime) and weight.md calls it "the engine";
   `doze engine …` is proposed for the containers engine. Keep, or rename the CLI noun?
10. **CI:** when do the containers crates join `default-members` checks; a Linux job with privileges for doze-guest;
    where kernel/initramfs/helper are built and signed; engine weight lines and the PLAN 4.2 gates in CI.
11. **Proposals still marked as such:** the CLI surface (cli/proposal.md, still worded as an add-on), `doze stack
    import`, the `container` block's attributes (J7 shows `image`, `ports`, `env`, `sleep`), the Settings pages, the
    compat kernel (D16), D18 export, the "for the owner to confirm" list (STATUS.md "Decisions"; one record each in `decisions/`).
12. **Order:** which hook comes first while doze-app/doze-aws/doze-kafka wrap up — e.g. the client crate and `doze
    engine` CLI (no app change), then `container` in doze.hcl (E4d), then the app (E11/E11a)?
