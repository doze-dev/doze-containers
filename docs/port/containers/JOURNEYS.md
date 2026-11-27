# Doze Containers: the journeys

Status: storyboards, 2026-11-26, revised 2026-11-27 so that containers and stacks have equal standing (see [UX.md](UX.md): the review that found the gaps, G1 to G26, and the eight tests T1 to T8). Companion to [PLAN.md](PLAN.md). Written before any engine work, because
the bar is a product, not a feature: someone who only wants containers must be able to use it on its own, and it must be able to
replace Docker Desktop. The first ten minutes and the ordinary day decide that, so they are drawn first and the engine is shaped
by them.

Everything printed below is **illustrative**: invented numbers, invented names where the plan has not fixed one. A line marked
*(proposal)* is a choice this document is asking for. Nothing here is measured or built.

## 0. Who this is for

| | They want | They never want |
|---|---|---|
| **The replacer** | Docker Desktop's job done lighter: `docker`, Compose, buildx, a window, a menu bar item | to hear the word "stack", or to learn a new CLI |
| **The company-laptop developer** | the same, with a proxy, a custom CA, a mirror, no login and an answer for their security team | a sign-in, a surprise helper, a policy fight |
| **The beginner** | a tutorial's `docker run hello-world` to work and the window to explain what happened | to learn what a VM is |
| **The Doze user** | the same engine behind `doze.hcl`: a `[container]` where there is no module | a second app, a second menu bar, a second idea of "running" |
| **The AWS user** | ECS tasks, container-image Lambda, ECR, locally, from `doze-aws` | the app, or Docker, or a window at all |
| **The headless user** (CI, a dev server over SSH) | everything by CLI and `--json`, rootless, no prompts | a tray, a window, a password prompt |
| **The Windows user** | the same product through WSL 2, in PowerShell | to be told it is a second-class port |

The replacer is the hardest to please, so the design starts with them; the others fall out of the same pieces. **No one here is a
variation on anyone else.** A person who uses only containers, one who uses only stacks, and one who uses both are equals in one product.
Containers are not the front door and not a mode, and stacks are not the default. Eight tests (UX.md section 1, T1 to T8) say what that
means and can fail a build.

## 1. The words, and the rules the journeys keep

**What the user types.** `docker` stays the user's CLI for Docker's own meaning, and `doze` adds what `docker` cannot do
(the full command set, its rules and exit codes are in `docs/port/cli/proposal.md`, "The containers add-on's commands").
This also keeps us out of the way of today's `doze run` (runs a command with a stack's env) and `doze ps` (an alias of
`status`), which already mean something else. In short:

| Command *(proposal)* | What |
|---|---|
| `doze engine install \| uninstall \| status \| update \| restart \| sleep \| wake \| config \| clean \| default \| shell-init \| ca` | the engine itself: install, state, limits, disk, the default socket, a per-shell setup |
| `doze containers` (alias `doze cs`) | every container on the machine with what Doze adds: state, address, memory, project. Docker's own list is `doze docker ps`. |
| `doze docker <args>` and `doze compose <args>` | the real docker CLI against Doze (`docker --context doze …`), so no alias is needed |
| `doze import` | bring images, volumes and containers over from Docker Desktop, OrbStack or Colima, with a review first |
| `doze shell <container>` | a shell in a container, by the name Doze shows |
| existing verbs: `logs`, `why`, `url`, `open`, `wake`, `sleep`, `pin`, `connect`, `doctor`, `trust` | a container name works wherever a service name does; `doze why engine` explains why the VM is awake |

**Nothing about `docker` is automatic.** The install puts a pinned docker CLI, Compose and buildx in Doze's own folder
(`~/.doze/bin`) and makes a `doze` Docker context. It never writes to `/usr/local/bin`, never switches the user's active
context, never takes `/var/run/docker.sock`, and never edits PATH. Using plain `docker` against Doze is a choice the user
makes: `eval "$(doze engine shell-init)"` for one shell, or `doze engine default` for the system socket. (Kiri works this way; Podman
ships no docker CLI, so people alias it.)

Bare `doze` still opens the app. `doze status` is still the stack table. Doze's rules for CLI output (`cli/proposal.md`) apply
unchanged: every message says whose problem it is, says it once, never claims what was not checked, ends with a next step, and has
the three renderings (terminal, plain, `--json`).

**The product name** *(proposal)*: one name, **Doze**, in the title, the installer and the docs. The two peers are called **Stacks** and
**Containers**. The brand is one: no separate logo, no `.local` domain of its own, no window titled for one side.

**The rules the journeys keep.**

1. **Never surprise a Docker user.** A container started with `docker run` runs until it is stopped, as it does everywhere. Doze
   does not freeze or stop it because it looks idle. What sleeps is the VM, and only when *nothing* is running. Sleeping individual
   containers is a Doze behaviour for services declared in `doze.hcl`, where it is already the rule, and is opt-in for anything
   else.
2. **Never hide the engine.** The menu bar item and the Engine page always say what the engine is doing and what it costs.
3. **Setup that needs a password asks once, says why, and can be undone.** Same as `doze trust`.
4. **Leave nothing behind**, on uninstall and on `down` (`cli/proposal.md` rule 8).
5. **Every screen has a CLI form and the reverse**, enforced by the parity test the app already has.

---

## J1. Switching from Docker Desktop

**Who:** a developer with Docker Desktop, 40 images, six volumes, two Compose projects, and a habit.

**Start.** They hear it is lighter. They download Doze (one installer, the same for everyone: the app shell and the engine). It is signed and
says what it will install before it does.

```
$ brew install --cask doze                      # or the .dmg; same bits
$ doze engine install
  Doze 0.1.0
  ✓ engine and guest image                    from the signed mirror
  ✓ docker 27.4, compose 2.31, buildx 0.19    in ~/.doze/bin (your own docker is left alone)
  Docker Desktop is installed and running. Both can be installed; they cannot both own the Docker socket.
  Doze made a Docker context named "doze". Your active context is still "desktop-linux".
  Next: doze import        (or: doze docker run --rm alpine echo hello)
```

**Import.** First run opens the app on a short screen, and the CLI says the same thing:

```
$ doze import
  Found Docker Desktop: 41 images (6.2 GB), 6 volumes (1.1 GB), 3 containers
  Importing does not touch Docker Desktop. Nothing is removed there.

  images      ████████████████████  41/41    4m 12s
  volumes     ████████████████████   6/6     0m 38s
  containers  recreated, not started (3)

  ✓ imported
  Next: make Doze your default Docker:  doze engine default     (asks for your password once)
```

*The app, same moment:* a sheet titled "Bring over what you have", the three counts as checkboxes (all on), a note that Docker
Desktop is left alone, a progress bar per kind, and at the end one primary button: "Make Doze my default Docker".

**Making it the default.** `doze engine default` points the `docker` CLI's default context and, behind the one admin prompt,
links `/var/run/docker.sock`, so tools that hard-code the socket (an IDE, a script) work. It checks first:

```
$ doze engine default
  Docker Desktop is running and holds /var/run/docker.sock.
  Quit Docker Desktop first, or let Doze do it?   [quit it]  [I'll do it]  [cancel]
```

It does not kill another program's process without being told to. The reverse, `doze engine default --undo`, restores the
previous context and socket link exactly (Doze keeps what it changed).

**A week later.** The Engine page has a line "Docker Desktop is still installed. Remove it?" that opens its own uninstall guide;
Doze does not uninstall it.

**What can go wrong, and the words:**

- Docker Desktop on the same ports: `port 5432 is held by Docker Desktop's container "db"`, with "stop it" and "move this one".
- An imported container whose image was built for the other arch: said, with the fix, not a failure at start.
- Disk full during import: stops cleanly, names what was and was not brought, resumable.

**Decides:** `import` is a first-class command and a sheet (not a footnote); coexistence is supported (a named context and an
explicit takeover); the `docker` CLI, Compose and buildx come with the install, because a replacer who removes Docker Desktop
loses them. Needs from the plan: a signed download of the Docker CLI bundle (new), an importer (new; not in the plan's stages).

---

## J2. A clean machine, the first `docker run`

**Who:** a developer who has never had Docker, or just removed it.

```
$ doze engine install
  ✓ engine and guest image
  ✓ docker 27.4, compose 2.31, buildx 0.19    in ~/.doze/bin (nothing on your PATH changes)
  Next: doze docker run --rm alpine echo hello
        or:  eval "$(doze engine shell-init)"      to use plain docker in this shell

$ doze docker run --rm alpine echo hello
Unable to find image 'alpine:latest' locally
latest: Pulling from library/alpine
...
hello
```

The first command in a session wakes the engine; the user is told only if it takes longer than they would notice:

```
$ doze docker run --rm -p 8080:80 nginx
  (starting the engine, first time: 0.4s)
```

*The menu bar:* one small mark. Its menu, when the first container runs: "1 container running", the container's name and its
address `http://objective-hopper.containers.doze` *(name scheme is proposal, see J3)*, Open in browser, Stop, and at the bottom
Open Doze…, Engine: awake, 38 MB.

*The window, the first time it is opened:* no containers, no stacks. A short empty state with the exact command to run and a
button that runs a tiny example container (nginx) and opens it. No tour, no account.

**Decides:** nothing asks to sign in; the docker CLI is in Doze's folder, not on the PATH (the install says where, and prints the
one-line shell setup for people who want plain `docker`). First-run work happens once; the engine wake is said only when slow.

---

## J3. A Compose project, opened by name

**Who:** a developer with `compose.yaml`: web, api, postgres, redis.

```
$ docker compose up -d
[+] Running 4/4
 ✔ Container shop-db-1     Started
 ...

$ doze containers
  NAME          PROJECT  STATE     ADDRESS                          PORTS
  shop-web-1    shop     running   https://web.shop.doze            3000
  shop-api-1    shop     running   https://api.shop.doze            8080
  shop-db-1     shop     running   db.shop.doze                     5432
  shop-redis-1  shop     running   redis.shop.doze                  6379
  1 not shown: 2 stopped.   doze containers -a
```

`https://web.shop.doze` opens in the browser, with a certificate that the machine already trusts (the Doze CA, one prompt, the
same as `doze trust`). Names are `service.project.doze`, the qualified form the names plan already has, never contested.
Published ports still work on `localhost`; the name is an addition, never a replacement.

**Stackless containers** *(proposal)*: `docker run --name web nginx` gets `web.containers.doze`, under a reserved pseudo-project
so that it cannot collide with `aws.doze` or any apex name. The alternative is the bare `web.doze`, shorter but first-come and
shared with every other Doze program's apex names; I recommend the longer, certain one.

*The window:* the Containers page groups the four under "shop" with one row each (state dot, name, address as a link, ports, CPU
and memory sparkline, a stop button). The group header has Stop all, Restart, and "Open web". Clicking a row opens its detail
(J4). A project that is also described in a `doze.hcl` shows the same group on its stack's page and on the Map.

**Decides:** the address is a column everywhere a container is listed; the project is a first-class grouping; HTTPS by default
for web names, plain TCP names for databases.

---

## J4. Debugging

**Who:** the same developer; `api` is crash-looping.

*The menu bar mark turns to the attention colour* and the menu's first line reads "api exited (code 1), 3 times in 40s". This is
Doze's Needs you list, with containers as a source: the line has two actions, "Show logs" and "Restart".

```
$ docker logs --tail 20 shop-api-1          # docker still works as it always did
$ doze shell shop-api-1                      # picks bash, falls back to sh
root@api:/app#
```

*The window, container detail:* tabs are **Logs** (live, searchable, timestamps, a wrap toggle, "copy last 100 lines"),
**Shell** (a real terminal, in the window), **Files** (browse and download, drag a file in), **Inspect** (env, mounts, network,
the image, health with its last results), **Stats**. The header shows the state, how long it has been up, the exit reason in the
plain words ("exit 137: killed, out of memory; its limit is 512 MB"), and Restart, Stop, Remove.

**What Doze adds over what Docker Desktop shows:** why it is in this state, in one sentence (as `doze why <name>` already does
for services); "what keeps the engine awake" on the Engine page; the exit explained, not just coded.

**Decides:** the window must replace `docker logs/exec/cp/inspect/stats` for real, not partially; an exit reason is always shown
in words; Needs you is the only place problems surface (no second notification system).

---

## J5. A day with the lid closed

**Who:** a laptop user, containers running in the morning, lid closed at lunch, reopened at three.

- **While running:** the Engine page shows what it costs: VM memory, the daemon's, containers' total, and a line "reclaimed 340
  MB from idle containers". The menu bar shows "Engine: awake".
- **While nothing runs:** after a minute with no running container the VM sleeps; the menu bar says "Engine: asleep, 0 MB". There
  is no daemon process (PLAN section 4). `docker ps` still answers, from stored state, without waking it.
- **Lid closed with containers running:** they pause with the machine as everything does. On reopen the clock is corrected and
  the containers carry on; the engine does not restart anything it did not have to. If a container's time jumped, that is not
  hidden: Logs shows the gap.
- **First command after a sleep:** `docker run` wakes the VM (hundred-odd milliseconds, said only if slower).

**Decides:** "asleep" is a state a user can see and trust; `ps`, `images` and `inspect` never wake the engine; resume after
the lid is part of the test plan (clock, networks, published ports).

---

## J6. Someone who uses only containers, or only stacks: two equal peers

**Who:** two people, and a third who uses both. Ravi runs containers and has no `doze.hcl` and no wish for one. Leila runs stacks and has
never started a container. They open **the same app**, and neither should feel it was made for the other. This journey is the swap test
(UX T1): every screen below exists twice, mirrored, and reads true with the two nouns swapped.

**1. They find and install one product.** The download page says what Doze is, in two equal halves side by side: *Stacks* (a stack
of local services that sleep when idle) and *Containers* (Docker, lighter). There is one download button and no question. The installer
is one installer named Doze; it says what it adds (the app, the engine, a pinned docker, Compose and buildx) and what it leaves alone
(PATH, the system socket, a password). Both capabilities are there from install (UX T5); that the engine is a separate signed
download underneath is an implementation detail.

**2. First launch asks nothing.** There is no "what do you want to do" fork, no mode and no setting that makes one side the default
(UX T2, decision D12). Home shows two sections of equal weight:

```
   Home
   ┌ Stacks ──────────────────────────────┐   ┌ Containers ─────────────────────────────┐
   │ none yet                             │   │ none yet                                │
   │ Open a folder with a doze.hcl        │   │ Run an image   docker run nginx         │
   │ doze up                              │   │ Bring over Docker Desktop               │
   └──────────────────────────────────────┘   └─────────────────────────────────────────┘
```

**3. Once one side is used, the other becomes a quiet peer, in the same way in both directions** (UX T3):

| State | Stacks | Containers |
|---|---|---|
| Nothing yet | a card with its start actions | a card with its start actions |
| Only containers used (Ravi) | one line: "Stacks · none yet · Open a folder" | the full section: running and sleeping, Needs you, Compose projects |
| Only stacks used (Leila) | the full section: the stack list | one line: "Containers · none yet · Run an image" |
| Both (many stacks too) | the stack list | a pinned section and a **Containers** tab, so it never falls below the fold |

The one-line peer has the same style, the same height and the same single action on either side. Nothing is greyed out, hidden or
explained in terms of the other side, and there is no "create your first…" nag.

**4. Navigation is the same for everyone** (UX T4). The title bar always has Home, one tab per stack, and a **Containers** tab, at
the same level. A stack tab opens a stack's pages as today; the Containers tab opens Containers, Images, Volumes, Networks and
Engine. Neither is under Settings or Machine. The window title is always "Doze".

**5. What Doze is known for works on both** (UX T6): `.doze` names with a trusted certificate, sleep and wake, Activity, Needs you, ⌘K,
`doze why`, `doze doctor`. One bell holds a stack's failed health check and a container's out-of-memory kill, in the same words. A
`docker run` container itself never sleeps unless the person says so (rule 1).

**6. Being found by tools is offered in context, not at the door** (G2, D15): the first time Ravi runs a container from the app, one
sheet asks whether Doze should be the default Docker (reversible, one password, with the reason), and Settings › Docker keeps it. Leila
is never asked.

**Settings** (what Docker Desktop users look for, in the places they look; Doze users find the rest where they always did):

| Page | Contents |
|---|---|
| General | start at login; show in menu bar; check for updates; Home layout (reorder or collapse the two sections: a layout preference, not a mode) |
| Resources | memory ceiling, CPUs, swap, disk image size; shown with what is in use; the sleep choice (Off, 5 min, 30 min default, 60 min, Always), each with its cost and its wake time on this machine (PLAN 4.2) |
| File sharing | the folders that bind mounts may use; the sharing mode with its trade-off said in a line |
| Network | `.doze` names on or off; ports 80 and 443; proxy settings; custom CAs; registry mirrors |
| Docker | the default Docker; registries logged in (in the system keychain); the socket and context; the builder; x86 images (J15); the Tools check (J13) |
| Advanced | the compat kernel (Kubernetes-in-Docker, nested containers, systemd), engine logs, Diagnostics (J14), export, reset, uninstall |

**Decides:** there is one app, one installer, one name and one update path, with no front-door fork. Stacks and Containers are peers in
Home, in navigation, in Needs you and in ⌘K. An unused side is a quiet one-line peer in the same style in both directions. The swap
test is applied to every screen.

---

## J7. A Doze user adds a container where there is no module

**Who:** a Doze user with Postgres and Kafka in `doze.hcl`; their team's service has only an image.

```hcl
container "billing" {
  image = "ghcr.io/acme/billing:2.4"
  ports = [8080]
  env   = { DATABASE_URL = postgres.main.url }
}
```

```
$ doze up
  postgres.main   awake   0.9s
  billing         asleep  (starts on first request)
  Next: doze url billing      →  https://billing.myapp.doze
```

The container is a service like any other in its stack: it sleeps when idle, wakes on the first connection, and does that behind
the same front door; it shows on the Map and in Activity (with its wake-to-ready), and in Needs you when it fails. It also
appears on the Containers page, tagged "myapp". `doze down` stops it with the rest.

This is where rule 1 meets Doze's own nature: a **declared** container sleeps on idle because it is a service; an ad-hoc one does
not. The `container` block says so (`sleep = "idle"` is its default; `sleep = "never"` for a worker).

**If the add-on is missing:** `doze up` answers `container "billing" needs the Doze Containers add-on` and "Install it: doze
engine install" (for a machine where the engine is not installed yet, PLAN section 10). Nothing downloads silently.

---

## J8. An AWS user runs an ECS task

**Who:** a backend developer using `doze-aws` alone: no app, no Doze stacks.

```
$ doze-aws &
$ eval "$(doze-aws env)"
$ aws ecs run-task --cluster dev --task-definition worker:3 --launch-type FARGATE \
      --network-configuration 'awsvpcConfiguration={subnets=[subnet-0a1]}'
An error occurred (UnsupportedFeatureException) when calling the RunTask operation:
  Running tasks needs the Doze Containers engine, which is not installed.
  Install it:  doze engine install     (or the one-liner at doze.dev/containers)
```

After `doze engine install` the same command works: the engine starts on demand; `aws ecs describe-tasks` shows PROVISIONING,
PENDING, RUNNING in order, with the stop code and reason when it ends. `aws logs tail /ecs/worker --follow` shows its output
(awslogs). `aws ecs execute-command` opens a shell through the session channel. An EventBridge rule on "Task State Change"
fires; a Step Functions state `arn:aws:states:::ecs:runTask.sync` waits for the real task to end.

*Without the app:* `doze containers` lists the task's containers with their cluster, `doze-aws`'s console shows the tasks, and
`doze engine status` says what is running and what it costs. The Docker socket is off; the user never needed it.

**Decides:** a clear, AWS-shaped failure naming the one fix; the engine is useful to someone who has never opened the app; tasks
are visible through AWS's own APIs first, Doze's views second.

---

## J9. A container-image Lambda, and ECR

**Who:** a developer shipping a function as an image.

```
$ aws ecr create-repository --repository-name resizer
$ aws ecr get-login-password | docker login --username AWS --password-stdin 000000000000.dkr.ecr.us-east-1.amazonaws.com
Login Succeeded
$ docker build -t 000000000000.dkr.ecr.us-east-1.amazonaws.com/resizer:1 .
$ docker push 000000000000.dkr.ecr.us-east-1.amazonaws.com/resizer:1
$ aws lambda create-function --function-name resizer --package-type Image \
      --code ImageUri=000000000000.dkr.ecr.us-east-1.amazonaws.com/resizer:1 --role arn:aws:iam::000000000000:role/r
$ aws lambda invoke --function-name resizer out.json
```

Every line is the line they would type against real AWS. The ECR hostname reaches the local registry (a route in the names
system, with the Doze CA), and `aws ecr` and `docker push` see the same repository (PLAN section 7). The first invoke is cold
and says so in the function's logs (init time); the next is warm; the function sleeps by `aws-lambda`'s idle rule.

*The window:* the image shows under Images as `resizer:1`, with "ECR repository resizer" as a small label, and "used by Lambda
function resizer" where it applies. There is no registry page for the user to wonder about.

**Decides:** the registry is not a visible product; ECR is just where the image is. If the image was built for the wrong arch,
the invoke fails with Lambda's own error, not a Docker one.

---

## J10. A company laptop

**Who:** a developer behind a proxy, a VPN and a private registry with an internal CA.

The Network page of Settings and the first-run check cover the three things that break Docker setups:

- **Proxy:** read from the system, shown, overridable; applied to image pulls (on the host) and passed into containers as
  `HTTP_PROXY` only when the user says so.
- **VPN:** the VM's network must keep working when the VPN comes and goes; the Engine page shows "network: ok" with the last
  check, and `doze engine doctor` runs the real test (a pull from a registry, a DNS lookup) and prints what failed in plain words.
- **Internal CA:** "Add a certificate" in Settings, per registry or global; used for pulls on the host and trusted inside
  containers only if the user chooses.
- **Private registry login:** `docker login` works and stores the credential in the system keychain, not a file.

```
$ doze engine doctor
  ✓ engine reachable, 41 MB
  ✓ DNS inside the VM
  ✗ registry registry.acme.internal: certificate not trusted (your company's CA)
      Add it:  doze engine ca add ~/acme-root.pem
  Partial: 3 of 4 checks passed. Exit 1.
```

**Decides:** these are first-class and tested, not "known issues"; pulls happen on the host, so the corporate network path is the
user's own, which removes one class of VPN failure.

---

## J11. Developing inside a container

**Who:** a developer using VS Code dev containers or bind-mounting a repo with `node_modules`.

```
$ docker run -it --rm -v "$PWD":/app -w /app node:22 npm test
```

This is the path where Docker Desktop users feel pain, so the expectations are set up front and measured early (PLAN E0):

- Bind mounts of files under the user's home work with no setup.
- File watching works (changes made in the editor reach the container as events).
- A large `node_modules` is slow on macOS over a plain mount; the Settings page for File sharing says so, and offers the fix: a
  named volume for dependency folders, with one line showing how in the Compose file.
- VS Code's dev containers connect through the Docker socket with no extra step; `host.docker.internal` resolves.

If the numbers from E0 are not good enough, this journey is where the product loses to Docker Desktop and to its lighter
rivals. It is the first thing to be measured and the last to be promised.

---

## J12. Leaving

**Who:** anyone.

```
$ doze engine uninstall
  This removes: the engine, the guest, the docker context "doze", the socket link, .doze routes and the CA (asks first).
  Keeps: your images and volumes in ~/Library/Application Support/Doze/containers (4.9 GB)   [keep] [delete]
  ✓ removed. Docker Desktop's context is restored as it was.
```

The same on the Engine page. The command verifies, as `down` does: no process, no socket, no route, no certificate left; if one
is, it says which.

---

## J13. Tools that find Docker by themselves

**Who:** a developer whose editor, test suite and scripts all assume Docker is there. (UX G2, G10.)

- **Editors:** VS Code's Dev Containers and Docker extensions, and JetBrains' Docker support, look for the system socket or `DOCKER_HOST`.
  With "Make Doze the default Docker" accepted (it is offered the first time a container is run from the app, and always in Settings › Docker), they find Doze with no setup. Without it, `doze engine env` prints the
  `DOCKER_HOST` line, and Settings, Docker, has a **Tools** check that tests each one it can find and says what to do:
  "VS Code: found, using Doze", "Testcontainers: needs `DOCKER_HOST`, copy this line".
- **Test libraries** (Testcontainers and similar) start a database per test run, plus a helper container that cleans up. These are
  ad-hoc containers: they run until stopped and never sleep. They appear in Activity as a burst and vanish when the helper
  reaps them; Needs you does not complain about them.
- **Dev containers:** a `devcontainer.json` opens the project inside a container, with the folder bind-mounted. The bind-mount
  trade-off (G18) is said once, with the fix.
- **Scripts and CI** that call `docker` just work on the system socket; on a machine where the person chose not to switch, they get
  a clear "no Docker found, run `doze engine env`" and not a connection error.

**Decides:** being found by other tools is a choice the person makes once at the front door, not a thing they hunt for. Tools get a
checklist, not folklore.

---

## J14. When something breaks or fills up

**Who:** anyone, on a bad day. (UX G4, G5, G6, G7, G11, G15, G21.)

Each of these is a plain message that says whose problem it is, says it once, and ends with a next step (`cli/proposal.md`).

- **The engine will not start.** The message names the reason: "Virtualisation is off in this Mac's firmware", "another app is using
  the hypervisor (VirtualBox)", "WSL 2 is not installed", "the disk has 1.2 GB free and the engine needs 5", "port 80 is held by
  `nginx` (pid 411)", "this Mac is on macOS 12; Doze needs 13". Each has its fix or the exact command.
- **A port is in use.** `docker run -p 8080:80` names the holder ("`vite`, pid 2210, started 14 minutes ago") and offers the next free
  port. It never fails silently.
- **The disk fills.** Needs you shows it before the engine fails: "Images 18.2 GB, volumes 6.1 GB, build cache 9.4 GB, reclaimable
  11.8 GB". **Reclaim** opens a preview listing exactly what will go; named volumes are protected unless asked; what is removed goes
  to a bin for a day. `doze engine clean --preview` is the same.
- **A container is killed for memory.** "`api` was killed: out of memory (limit 512 MB, it used 511 MB)", with "raise the limit" and
  the equivalent flag, not "exited 137".
- **A pull is refused or rate-limited.** "Docker Hub is limiting anonymous pulls; log in or use a mirror", with the mirror setting one
  click away.
- **The network moved.** VPN on or off, a new proxy, a clock jump after the lid: Activity says what was re-checked; Logs shows the gap.
- **Asking for help.** **Diagnostics** (a button and `doze engine diagnostics`) builds one bundle: versions, kernel, engine state,
  recent engine log, disk and network facts, with secrets and image contents removed. It lists every file first and saves nothing
  until the person says so.

**Decides:** failure is a designed screen with a fix, and disk and memory are never a surprise.

---

## J15. An x86 image on Apple silicon

**Who:** a developer pulls a database or tool that only has an x86 build. (UX G14.)

`docker run` starts it and Doze says, once and next to the container, "This image is x86; it runs through translation and uses more CPU
and memory." Where Rosetta is available in the VM it is used and the engine offers to install what it needs (one prompt, with the
reason). The container carries a badge, Activity shows its cost, and `doze why` explains it if it is slow or exits with an "exec format
error". On Linux, translation is opt-in and says so. On Windows through WSL 2, what WSL provides is what runs, and the page says that.

**Decides:** a different architecture is a labelled, explained state, not a crash.

---

## J16. No screen: a Linux server, a CI runner, an SSH session

**Who:** a person with no window, no tray and no administrator rights. (UX G26.)

- The engine runs **rootless** where the system allows, as a **user service** held by socket activation, so an idle machine runs nothing.
- Install is a package or a one-line script that reads the same signed manifest; no password prompt on a runner; exit codes are
  deterministic and every command has `--json`.
- Output has no colour when piped; completions exist for zsh, bash, fish and PowerShell.
- On desktops with no tray, the app and the CLI still work; the engine's state is `doze engine status`.
- Existing Docker on the same machine is detected; the two never fight for the socket (D3).
- A missing feature (cgroup v2, a user-namespace range, a security module's rule) is named in `doze doctor` with the fix, and the
  engine refuses early, not halfway.

**Decides:** headless is a first-class path, and Linux, with no VM, is the reference everything else is measured against.

---

## J17. Updating without losing the work

**Who:** anyone with a database running. (UX G12, G21.)

An update restarts the VM, so running containers would stop. Doze never does that without being asked.

- The app and the CLI say "an update is ready; it will install when the engine next sleeps". That is usually within the hour.
- **Update now** lists what will restart ("`db` (postgres), `api`; 2 containers") and does a clean stop, syncing volumes first.
- The kernel is versioned with the engine; the image store has a format version and a tested migration; **one step back** is kept, with
  the previous engine and kernel, until the next update.
- The Engine page shows the last clean stop. If the machine crashed, the first start says what recovery ran.

**Decides:** an update is a scheduled, visible event, never a surprise restart.

---

## J18. A door between the two, offered once

**Who:** a person who uses one side and might like the other. (UX T7.) Two mirrored doors, with the same rules.

- **From containers to a stack.** After a Compose project has run on several different days, the Containers page shows one quiet line
  under that project: *"This project could be a stack: names, sleep when idle, and a Map. Preview"*. **Preview** shows the `doze.hcl`
  it would write, a plain diff of what changes, and what stays as it is (the Compose file keeps working). The CLI form is a
  *(proposal)*: `doze stack import compose.yaml --preview`.
- **From a stack to containers.** A stack's `[container]` service, or an ECS task, already appears on the Containers tab (J7). Once, a
  quiet line on the stack says so: *"fx-rates is also on the Containers tab: logs, a shell, files and ports. Open there"*, which opens
  the Containers tab filtered to it, with nothing to convert.

Both lines can be dismissed with "Not for me", which is remembered for that project or service and never returns. Neither door
is a banner, a badge or a prompt at launch.

**Decides:** each side offers the other once and then stays quiet. Neither is the default of the other.

---

## What the journeys decide

| # | Decision | My recommendation |
|---|---|---|
| D1 | The user's CLI for containers | `docker` stays the user's CLI; `doze` adds `engine`, `containers`, `import`, `shell`. No `doze run` / `doze ps` (taken today). |
| D2 | The Docker CLI, Compose and buildx | Ship them pinned and verified in `~/.doze/bin` (Apache-2.0, so redistribution is fine; Docker Desktop's commercial terms do not apply to them). Never on PATH, never in `/usr/local/bin`, never a context switch **unless the user asks; it is offered in context, the first time a container is run from the app** (J6): "Make Doze the default Docker". Plain `docker` otherwise stays opt-in: `doze engine shell-init` for one shell, `doze engine default` for the socket, `doze engine env` for tools. Check and offer to repair a Docker Desktop credential helper in `~/.docker/config.json`. |
| D3 | Coexisting with Docker Desktop | Supported: a `doze` context first; an explicit, reversible takeover of the socket |
| D4 | Importing | A first-class command and sheet. Not in PLAN.md stages yet; add it |
| D5 | Sleeping containers | Ad-hoc containers never; declared `container` services by Doze's rule |
| D6 | The app for someone who uses only one side | The same app for everyone: Home shows Stacks and Containers as equal peers, and the unused one is a quiet one-line peer in the same style in both directions. No chooser, no mode, no window titled for one side (J6, UX T1 to T4) |
| D7 | Names for stackless containers | `name.containers.doze`; Compose is `service.project.doze` |
| D8 | Settings | The six pages in J6; the file-sharing page says the trade-off |
| D9 | What stays invisible | The registry (ECR is just where an image is), the VM, the guest |
| D10 | Kubernetes | Not in these journeys. Docker Desktop users often use it; a plain single-node `doze k8s` is a separate, small decision (not EKS). *Open.* Kubernetes-in-Docker tools run through the compat kernel (D16). |
| D11 to D19 | Sleeping services as Docker clients see them; **no first-run chooser (rejected)**; navigation as peers; one name, Doze; being found by tools in context; the compat kernel; launch timing; data export; privacy | in UX.md section 6, with recommendations. **D17, launch timing, is open for the owner.** |

## What this changes in PLAN.md

- The pages (stage E11) move up: they start right after the engine runs (E3), because they are half of the product.
- New stages: **the Docker CLI bundle** (signed download and context), **import**, **settings and diagnostics** (proxy, CA,
  `engine doctor`), **a compatibility corpus** (a fixed list of real Compose projects and dev containers that must work before a
  release).
- Section 9 of the plan said a containers-only user gets the CLI and a menu bar, then a page set beside Settings and Machine. Both are replaced by J6: one app, no front-door fork, Containers and Stacks as equal peers.
- New stages and gates from the review: the default-Docker offer in context; the Tools check; disk reclaim with a bin; diagnostics; update-when-idle with one step back; x86 images; headless install; the compat kernel; `doze export`; the parity checklist of UX.md section 5; the swap test applied to every screen.
- The stage for the Docker socket (E4) now includes a takeover that is reversible and checked.

## Not decided here

Kubernetes, `doze share`, the product's final name, and **the launch timing of D17**, which is the owner's call.
