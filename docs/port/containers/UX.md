# Doze Containers: the experience review

Status: 2026-11-27, written before the journeys, plan and storyboards were revised to give containers equal standing. Companion to
[JOURNEYS.md](JOURNEYS.md) and [PLAN.md](PLAN.md). This is a review, not a spec: it asks what a person who uses Doze **only for
containers** meets from the first search to the day they leave, finds what the journeys do not yet cover, and says where each finding
lands. Items are numbered (G1, G2, …) so the documents can point back.

Facts here come from three places and are marked: the repository's documents, the experiments in [EXPERIMENTS.md](EXPERIMENTS.md)
(one macOS machine), and my own knowledge of how Docker Desktop and the tools around it behave, which was **not checked against the
current release** (section 7).

## 1. What "equal" means: eight tests

Stacks and containers are two halves of one product. Neither is the front door, a mode, a default or an add-on to the other. That is only
real if it can fail, so a build is not releasable unless all eight hold. (An earlier draft of this review made containers the front door
with a first-run question and a "Doze Containers" window title. That is the same mistake as putting stacks first, and it was removed.)

| # | Test | How it is checked |
|---|---|---|
| T1 | **The swap test.** Every surface (download page, installer, first launch, Home, navigation, Needs you, ⌘K, CLI help, docs, release notes) gives stacks and containers the same weight: swap the two nouns and it still reads true | a side-by-side review of each surface with the nouns swapped |
| T2 | **No mode and no question.** There is no "what did you come for" fork, no setting that makes one side the default, and no window title that names one side. What a person sees follows what they have, nothing else | walk a clean install and Settings; count forks (target: zero) |
| T3 | **An unused side is a quiet peer, never a hole and never a nag.** Whatever the person has not used yet is one line in the same style in both directions, with its own single action, nothing greyed out and no "create your first…" | the Home storyboards for containers only and stacks only must be mirror images |
| T4 | **Peers in navigation.** Home shows both; Containers is a tab at the same level as the stack tabs, always present; neither is under Settings or Machine; many stacks never push containers out of sight | storyboard review; an app test of Home with 1 and 38 stacks |
| T5 | **One installer, one name: Doze.** No "add-on" step and no second download visible to anyone; both capabilities are there from install | clean-machine install on each platform |
| T6 | **Everything Doze is known for works on both:** names, sleep and wake, Activity, Needs you, ⌘K, `doze why`, `doze doctor`, on a stack's services and on a container with no stack alike | a parity table (section 5, "Doze things") run against both |
| T7 | **Doors in both directions, offered once, never pushed:** a Compose project can become a stack; a stack service can be opened as a container | journey J18 |
| T8 | **The weight promise holds for both.** The engine's idle cost and wake time are shown honestly and meet the gates of PLAN 4.2 | the benchmark gates, on each platform |

T8 needs a plain admission: on macOS a container is **not** as cheap to wake as a module (finding 3 in EXPERIMENTS.md: about 15 to 40 ms
hot, about 200 to 350 ms otherwise, against a module's 15 to 31 ms). The experience must make that understandable (a waking state with
a time, a "keep warm" choice) and not pretend it away.

## 2. The people

The three in JOURNEYS section 0 were the replacer, the Doze user and the AWS user. A containers-only product meets more, and each one
breaks a different assumption.

| Person | What they do | What they need that the stack-first view would miss |
|---|---|---|
| **The replacer** (Go or Rust developer, a database in a container, a few Compose files) | `docker run`, `docker compose up`, a window sometimes | `docker` just works and is lighter; stacks are there as a quiet peer, never in the way; their editor and test tools find it |
| **The company-laptop developer** | the same, but Docker Desktop's licence is the reason they are here | proxy, custom CA, a registry mirror, policy from IT, no login, an answer for their security team |
| **The beginner or student** | follows a tutorial that says `docker run hello-world` | the window must teach, errors must say what to do, and it must not require knowing what a VM is |
| **The Doze stack user** | `doze.hcl`, modules, one `[container]` where no module exists | one idea of "running", one place to look; what they learn from containers must carry back |
| **The AWS user** | ECS tasks, Lambda images, ECR, from `doze-aws` | often no window at all; a clear message when the engine is missing |
| **The CI or headless user** (Linux runner, a dev server over SSH) | no screen, no tray, no admin | everything by CLI and `--json`, rootless, no prompts, deterministic exit codes |
| **The Windows user** | PowerShell, WSL 2, paths with backslashes | the same product, honest about what WSL 2 forces; no Windows containers |
| **The team lead** | wants every teammate on the same engine, version and mirror | a pinned version, a shared config, an install they can script |

## 3. The whole path, moment by moment

For each moment: what has to be true, what usually goes wrong, and what Doze must show or do. Gap numbers refer to section 4.

| Moment | Has to be true | Goes wrong | Doze must |
|---|---|---|---|
| **Find it** | a page that says in one line what it replaces and what it costs in memory | the person decides from a number nobody can check | show measured numbers with the machine and date, and a "Docker Desktop vs Doze Containers" page that is honest about what is not here (G22) |
| **Install** | one download named "Doze"; a password at most once, with the reason | two installers, an add-on, a surprise helper, a login | one installer for everyone; say what it will and will not touch before it does (T5) |
| **First run** | Home shows Stacks and Containers as equal peers, each with one clear way to start; a first container or stack runs in under a minute | an empty window and no idea what to type, or being asked to pick a side | no question; two equal sections (T2, T3), each with the exact command, a copy button and a "run it for me" button |
| **First container** | `docker run -p 8080:80 nginx` works and opens | the port is taken, the image is slow to pull, the platform is wrong | pull progress with layers, sizes and a cancel (G9); a clear port-in-use message naming the holder (G6); a platform note (G14) |
| **Daily use** | start, stop, logs, shell, files, ports, rebuild: all one click or one command | the person has to learn Doze's words | Docker's words for Docker things; Doze's words only for what Docker lacks (sleep, names) |
| **Compose** | their file runs unchanged | `build:`, profiles, `depends_on` conditions, watch | PLAN 6.1; the compatibility corpus (G10) |
| **Tools find Docker** | VS Code, JetBrains, Testcontainers and others work with no setup beyond what the person chose | the tool looks at `/var/run/docker.sock` or `DOCKER_HOST` and finds nothing | G2, journey J13 |
| **Something is slow** | they can tell why in one screen | "is it Doze or my app" | Engine page, per-container memory and CPU, the wake time line (G8) |
| **Lid closed, network changed** | everything survives | clock drift, a dead VPN route, stale DNS | J5 plus G7 |
| **Something breaks** | the error says whose problem it is and what to do | "engine failed to start" | G5 (a named list of reasons, each with its fix); a diagnostic bundle (G11) |
| **Update** | the engine updates without losing data | a running database restarts without warning | G12, journey J17 |
| **Disk fills** | the person sees what holds it and can reclaim it safely | a prune that deletes the database volume | G4 |
| **Share with a team** | a Compose file and a one-line install reproduce a setup | "works on my Doze" | G13 (team config), G10 |
| **Graduate** | the person can turn a Compose project into a stack | being pushed into stacks, or never told | J18 (offered once) |
| **Leave** | J12 | data left behind, or deleted without asking | the verified uninstall of J12; `doze export` first |

## 4. What the journeys and plan do not yet cover

Grouped by theme. Each has a recommended answer. "Lands in" says where it is written down once this review is applied.

### Front door and shape

- **G1. No fork at the front door.** *Answer:* no first-run question and no mode. Home always shows Stacks and Containers as two sections
  of equal weight; whatever has not been used yet collapses to one line in the same style, with its own one action, in both directions.
  Settings may let a person reorder or collapse the two sections, which is a layout preference and not a mode. *Lands in:* J6, PLAN 9,
  storyboard.
- **G2. Tools that look for Docker by themselves.** IDE extensions, Testcontainers (which also starts a helper container that cleans up),
  devcontainers, scripts and CI assume `/var/run/docker.sock` or `DOCKER_HOST`, and many ignore `docker context`. The rule "nothing about
  docker is automatic" stays right for the system, but a person who runs containers needs a one-step way to be found without touching
  PATH. *Answer:* offered **in context, never at first launch**: the first time a container is run from the app, and always in Settings ›
  Docker, "Make Doze the default Docker" (reversible, one password, with the reason); `doze engine default` stays; `doze engine env` prints
  `DOCKER_HOST` for tools; a Tools check in Settings tests the common ones. A stacks-only person is never asked. *Lands in:* J13, D2, storyboard.
- **G3. "Sleeping" must not lie to Docker clients.** A declared service that Doze put to sleep must not make `docker ps`, Compose
  health or Testcontainers believe it died. *Answer (needs your decision, D11):* the Docker API reports a sleeping service as
  running with a label `dev.doze.state=sleeping`; `docker exec`, a request on its name, or `docker start` wakes it; health checks report
  the last result while asleep. Ad-hoc containers never sleep (JOURNEYS rule 1). *Lands in:* PLAN 4.2, D11.

### Resources and disk

- **G4. Disk is where trust is lost.** Docker Desktop's most reported pain is a disk image that only grows and a `prune` that is feared.
  *Answer:* the Engine page shows disk by images, containers, volumes, build cache and "reclaimable"; reclaim is a preview that lists
  exactly what goes, protects named volumes unless asked, and can be undone for a day (a bin); the disk image is sparse and trimmed
  when the VM sleeps; disk-full is detected before the engine fails and shown in Needs you. *Lands in:* J14, storyboard.
- **G5. Ways the engine does not start**, each needing its own plain message and fix: virtualisation off in firmware or in a hypervisor
  already holding it (VirtualBox, another VM app), Windows without WSL 2 or Home edition limits, macOS too old, Rosetta missing, no
  space on disk, a port Doze needs already held, a company policy blocking the helper, another Docker engine holding the socket. *Lands
  in:* J14, the `engine doctor` list in PLAN.
- **G6. Port and name conflicts** with Docker Desktop, Colima, Podman, a local Postgres. *Answer:* detect on install and at every
  publish; name the holder (the port-holder lookup Doze already has) and offer the next free port, never silently fail. *Lands in:* J14.
- **G7. Environments that change under the engine:** VPN on and off, a corporate proxy, a custom root CA, captive networks, offline. *Answer:*
  proxy and CA are Settings (J6) and are applied to builds and pulls; offline mode works from the image store; a VPN change re-checks
  the route and says so in Activity. macOS Local Network permission and the Windows firewall prompt are explained before they appear.
  *Lands in:* J10, J14.
- **G8. Wake time must be visible.** *Answer:* each container shows "wakes in about 0.2 s" from this machine's own history; Needs you shows
  anything slower than a second with "keep this one awake"; the Engine page shows the sleep policy of PLAN 4.2 with its real cost.
  *Lands in:* storyboard, PLAN 9.
- **G15. Resource limits that match what people expect:** CPUs, memory ceiling, swap, disk size, per container limits with `--memory`.
  An out-of-memory kill is shown as "killed: out of memory (limit 512 MB)", not "exited 137". *Lands in:* J14.

### Compatibility

- **G9. Pulls and registries.** Progress per layer, resumable, cancellable; Docker Hub rate limits explained (what happened, how to log
  in); mirrors; private registries with credentials in the system keychain, not a plain file; a `docker login` that works. *Lands in:*
  J2, J10.
- **G10. A compatibility corpus** (already in the journeys) must be named and published: a fixed list of real Compose projects and dev
  containers, and it is what "replaces Docker Desktop" is measured against. Add Testcontainers, a Kubernetes-in-Docker tool, a
  database with a data volume, a project with `build:`, a file-watching dev server, and a `depends_on` chain with health checks.
- **G14. Different CPU architecture.** On Apple silicon, many images are x86-only; people hit "exec format error". *Answer:* run them
  with Rosetta in the VM where available (and say when they run slower), with a one-time explanation and a per-container badge; on
  Linux, an emulator is opt-in; on Windows through WSL 2, whatever WSL provides. *Lands in:* J15.
- **G16. Kubernetes in Docker and nested containers** (kind, k3d, Docker-in-Docker, privileged containers, systemd in a container) need
  kernel features and privilege that a minimal kernel (PLAN 4.1) leaves out. *Answer:* a "compat" kernel build with those options is
  selectable in Settings and used by the corpus; the default stays small. A separate `doze k8s` stays a later decision (D10).
- **G17. Host features:** `host.docker.internal`, host networking, UDP, low ports, IPv6, USB and device passthrough, GPUs (not possible
  in the VM; say so), time sync. Each gets one line in the compatibility page: works, works differently, or refused with the reason.

### Files and safety

- **G18. Bind mounts are the weakest part.** 20 to 35 times slower than a volume (finding 7), plus ownership, case sensitivity,
  symlinks and file-change events. *Answer:* the file-sharing page says the trade-off; a container with a large bind-mounted tree shows a
  one-line hint with the fix (a volume, or a sync of dependency folders); macOS's folder permission prompts (Documents, Desktop,
  external drives) are explained before they appear.
- **G19. Trust and safety.** Ports bind to localhost unless the person says otherwise, and say so; a privileged container or one that
  mounts the home folder is flagged in the list; the socket is user-only; registry credentials live in the keychain; image provenance
  is shown if present; **there is no vulnerability scanner** (say so, do not imply one). *Lands in:* J14, Settings.
- **G20. The engine's data is not for backup tools:** the disk image is excluded from Time Machine and indexing on macOS, and from
  Defender real-time scanning on Windows (offered, with the reason), but volumes can be exported (`doze export`).

### Operations

- **G11. Diagnostics.** One command and one button produce a bundle with versions, kernel, state, recent engine log, resource and
  network facts, with secrets and image contents removed, and a list of what is in it before it is saved. *Lands in:* J14.
- **G12. Updates.** Updating the engine means restarting the VM, so running containers stop. *Answer:* never mid-work; the update
  waits for the engine to sleep or for an explicit "update now" that lists what will restart; the kernel is versioned with the engine
  and the image store has a format version with a tested migration; one step back is kept. *Lands in:* J17.
- **G13. Teams.** A `doze.containers.toml` (or Settings export) pins the engine version, registry mirror, proxy, CA and default limits;
  the install can read it; a company can ship it with the installer. This is the company-laptop journey (J10), made scriptable.
- **G21. Data safety on stop.** Stopping the VM must be a clean shutdown (filesystems synced, databases given time); a crash must
  recover; the Engine page says when the last clean stop was. A volume's location is shown ("where is my data").

### Words, access, learning

- **G22. Honest comparison.** The "Docker Desktop vs Doze" page lists what is not here: Kubernetes, extensions, a Hub browser,
  scanning, Windows containers, GPU. A refused feature is a feature of the product, and it is said first.
- **G23. Accessibility.** Keyboard for every action; screen-reader names; state never shown by colour alone (icon and word too); reduced
  motion; high contrast; text that scales. The CLI has `--json`, no colour when piped, stable exit codes, and shell completions
  for zsh, bash, fish and PowerShell.
- **G24. Teaching.** Each button shows the equivalent command (copy it); the CLI says the equivalent screen; "did you mean" maps a typed
  Docker habit to Doze's word. Errors are plain and end with a next step (rule already in `cli/proposal.md`).
- **G25. Privacy and money.** No account, no sign-in, no telemetry unless the person turns it on and sees what is sent, no upsell inside
  the product. Said on the install page and in Settings.
- **G26. Platform differences, written once.** Linux: rootless by default where the system allows, a user service, no tray on some
  desktops (the app and CLI still work), package formats whose sandbox may block sockets, SELinux, existing Docker on the same
  machine. Windows: WSL 2 required, path translation, line endings, Defender, PowerShell completions, no Windows containers (refused
  with the reason). macOS: notarisation, login item, local network permission, Rosetta, Time Machine. *Lands in:* PLAN 4.3, J16.

### Added by issue mining (S1, 2026-11-28)

G27 to G46 are in [spikes/S1-issue-mining.md](spikes/S1-issue-mining.md): host power and network transitions, the idle budget of a running VM, API
liveness and named startup, container addressing, the port forwarder at scale, a mount-type matrix, guest sysctl defaults, emulation
reliability, install privileges, release signing, data location, terminal correctness, update control, an OCI-native store, API exposure
options, log growth, the missing scope items, licence checks, not rewriting what we do not own, and Compose semantics that depend on the
engine. They are requirements of the same standing as G1 to G26.

## 5. Docker Desktop parity: what a replacer expects

Status: **plan** (in the plan), **new** (this review adds it), **later**, or **refused** (said first on the comparison page). Based on my
knowledge of Docker Desktop, not checked against its current release.

| Area | Feature | Status |
|---|---|---|
| Core | `docker` CLI, `docker compose`, `buildx`, `docker context` | plan (PLAN 6, 6.1) |
| Core | containers, images, volumes, networks pages; logs, shell, files, inspect, stats | plan |
| Core | build with cache, multi-platform builds | plan (E4a); multi-platform needs the emulation of G14: **new** |
| Core | port publishing, `host.docker.internal`, UDP, IPv6 | plan, G17 |
| Core | restart policies, health checks, `docker events` | plan |
| Settings | CPUs, memory, swap, disk size | plan (J6), G15 |
| Settings | file sharing, VirtioFS-style fast mounts | plan, G18 |
| Settings | proxies, custom CA, registry mirrors, `daemon.json` equivalent | plan (J6), G7; the file is `engine config` |
| Settings | start at login, menu bar item, check for updates, resource saver | plan; resource saver is Doze's sleep |
| Settings | Rosetta for x86 images | **new**, G14 |
| Settings | enhanced isolation, admin-managed settings | later: G13 covers the file; no central console |
| Tools | VS Code, JetBrains, Testcontainers, devcontainers, `kind` | **new**, G2, G10, G16 |
| Data | import from Docker Desktop, export of volumes | plan (import), **new** (export) |
| Safety | prune with preview | **new**, G4 |
| Learn | `docker init`, `docker debug`, `docker scout` | `init` and `debug` follow the plugin; **scout/scanning refused** (G19) |
| Kubernetes | one-click cluster | **later** (D10); `kind` through the compat kernel (G16) |
| Hub | browse and search Docker Hub in the app | **later**; `docker search` and pull-by-name work |
| Extensions | the extensions marketplace | **refused** |
| AI | model runner and assistants | **refused** for this release |
| Cloud | build or run in the vendor's cloud | **refused** |
| Windows | Windows containers | **refused** (the reason is the guest kernel) |
| Hardware | GPU, USB passthrough | **refused** on macOS and Windows; Linux uses the host |

**Doze things** that must work on a container with no stack (test T2):

| Doze thing | On a `docker run` container |
|---|---|
| `.doze` name and certificate | `name.containers.doze`, trusted, with the port shown |
| sleep and wake | the VM sleeps when nothing runs; the container itself never sleeps unless the person says so (rule 1) |
| Activity | starts, stops, restarts, OOM kills, in the same strips |
| Needs you | a crashed container, a full disk, a port clash, a failed pull |
| ⌘K | every container verb; "open `web`", "logs `db`", "wake engine" |
| `doze why` | explains the exit code, the port, the engine state |
| `doze doctor` | engine health, trust, disk, network facts |
| Map | shown only if the person has stacks; otherwise containers appear in their own graph by network |

## 6. Decisions this review asks for

| # | Decision | Recommendation |
|---|---|---|
| D11 | How a sleeping declared service looks to Docker clients | running, with a `dev.doze.state=sleeping` label; any client action wakes it (G3) |
| D12 | No first-run chooser | **Rejected 2026-11-27:** any "what did you come for" fork makes one side the default (G1, T2). Home shows both; the unused side is a quiet one-line peer |
| D13 | Navigation | Stacks and Containers are peers: Home shows both, Containers is a tab beside the stack tabs and is always there; Machine, Settings and Doctor are not parents of either (T4) |
| D14 | The product's words | One name, **Doze**, in the title, the installer and the docs. "Stacks" and "Containers" are the names of the two peers. "Add-on" is an internal delivery term and never appears in the product (T2, T5) |
| D15 | Being discoverable by tools | "Make Doze the default Docker" is offered in context (the first container run from the app) and in Settings › Docker; otherwise the `doze` context and `doze engine env` (G2) |
| D16 | The compat kernel | a second, larger kernel build selectable in Settings for Kubernetes-in-Docker, nested containers and systemd (G16) |
| D17 | Launch timing | **Decided 2026-11-27: containers are in Doze 1.0, with all of it:** the engine on macOS, Linux and Windows, and the AWS services that run containers. 1.0 waits for it, as a complete product under T1 to T8. The work is arranged in tracks (PLAN 11.1), with Windows started the coming week |
| D18 | Data export | `doze export` for volumes and projects, before uninstall and before any reclaim that touches a named volume |
| D19 | Privacy | no account, no telemetry by default, no in-product upsell (G25) |
| D20 | The cold wake | **Decided 2026-11-29: experience over optimisation.** A wake from a fully stopped VM costs what the platform costs (about 0.3 to 0.7 s measured on an M5 Pro, the fastest Mac Doze will meet). It is not hidden behind a number we cannot keep; it is made predictable, visible where a person is waiting, started early where we can tell it is coming, and a choice in Settings. Section 8 |

## 8. The cold wake: what a person sees

Decision D20. The VM is stopped after the warm window so that an idle Doze costs nothing; the first use after that boots it.
Measured on an M5 Pro (2026-11-29, `spikes/e0-containers/engine`): about 0.3 to 0.7 s from a request to the first answer, most
of it the kernel's boot under Virtualization.framework and the Mac's DHCP answer, neither of which is ours to remove. Slower Macs
will be slower. So the wake is treated as a fact of the product, and the work goes into how it feels.

**1. Never look broken.** Nothing a client can see fails or changes during a wake. `docker ps`, `inspect`, `images`, `version`
and the app's lists answer from stored state in a fraction of a millisecond without waking anything (measured). A sleeping
container shows exactly what a running one shows (D11). A connection to a published port is accepted at once and held until the
service answers: the client sees a slow first response, never a refused connection or a reset. No timeout and retry sits on
that path.

**2. Say it where a person is waiting, and only there.**
- The `doze` CLI and the app: a wake over the "noticeable" tier (PLAN 4.2) prints or shows one line, "Waking containers (usually
  under a second on this Mac)", replaced by the result. Under that tier nothing is shown: a message that flashes is worse than
  a short wait.
- The Docker CLI and other tools cannot be told anything without breaking their output, so they are told nothing. The wait is
  visible in `docker events` and in the app's activity as an event: "Doze woke the engine in 612 ms for a connection to :8080".
- A browser hitting a published HTTP port during a wake that passes the "needs feedback" tier (over 1 s) gets the waking page,
  which refreshes itself into the real page. Only for a request that is plainly a browser's (`GET` with `Accept: text/html`) on
  a port known or seen to speak HTTP; everything else is held, never answered on the service's behalf.
- The menu bar shows the engine's state as words: Asleep, Waking, Awake, with how long it will stay awake.

**3. Start the wake before it is needed, when we can tell it is coming.** Each is cheap and none holds memory for long:
a `.doze` name looked up; `doze up`; the Containers page or the menu bar opened; the first request of a Docker CLI connection
(every command sends `_ping` first, so the boot can begin while that is answered from state); a Compose project's `up`; the Mac
unlocked with containers that were running before it slept (behind a setting, since it spends memory on a guess).

**4. Make it a choice, priced on this Mac.** Settings › Engine offers the warm window (Off, 5 min, 30 min default, 60 min,
Always) and per container "keep warm". Each option states its real cost, measured on this machine at first run and refreshed
from use: "wakes in about 0.4 s", "holds about 100 MB while warm". The default favours the idle cost; the person who minds the
wait turns it up and sees what it costs.

**5. Measure it on every Mac, not only ours.** The numbers in the words above come from the machine they are shown on (a short
calibration at install, and the real wakes after). The product never quotes the M5 Pro's figure to a person on an older Mac.
The build gate becomes "not slower than the previous build on the reference machine", and the absolute limit in PLAN 4.2 is
kept only as the line between the tiers.

**Revised 30 Nov:** the slower start after 10–20 s of idle that EXPERIMENTS.md called a platform penalty was measured
hop by hop (`spikes/e0-containers/idle/`). Most of it is the `docker` CLI's own launch on a Mac under memory pressure
(its pages evicted within seconds), the same for every engine: after 12 s idle Doze answered in 111 ms and Kiri in
98 ms, warm 29 and 44. It is not ours to remove and not a gap to Kiri; the cold wake of a stopped VM remains the
platform cost this section is about.

**What still deserves engineering:** the cheap things on the cold path (nothing waits on DHCP before the first container
starts unless it needs the outside; the kernel without probes it does not need), and memory, which is the other half of the
warm-window trade: the less a warm VM holds, the longer it can stay warm for the same cost. Not chased: tricks to make a cold
boot faster at the price of complexity.

**Not verified:** any of this on a Mac other than an M5 Pro; how long a wake takes on an Intel Mac or an 8 GB base model; whether
browsers' preconnect and retry behaviour interacts well with a held connection; the calibration's accuracy.

## 7. Not verified

Written from the repository's documents, the macOS experiments, and what I know of Docker Desktop and the tools around it. Not run
or checked: Docker Desktop's current feature list and behaviour (section 5 is the first thing to confirm), how each IDE and Testcontainers
find the engine today, Rosetta behaviour inside Virtualization.framework guests, Windows and Linux behaviour of anything here, and
every Windows and Linux row of section 4 G26. Nothing in this document has been built.
