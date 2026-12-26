# Scripts that check a real engine

`cargo test` runs against a stand-in for the virtual machine. The scripts here use the real thing: a whole engine, real
clients, real kernels. Beside them are the measurements the design rests on, which are finished and kept as they were.

Neither is part of the product, and CI runs only `guest-boot/test-linux.sh`. The head of each script says what it checks,
what it needs and how to call it. Read that first, because **some of them prune, kill programs or need root**; those are
marked below.

## Which engine they use

Many read `DOCKER_HOST`: point it at an engine of your own ([Run what you
build](../../docs/development.md#run-what-you-build)) and never at one with containers you care about.

Those in `engine/` read `engine/env.sh`. On a Mac it uses the home in `DOZE_HOME`, or else `~/.doze-engine-dev/home`,
which is not doze's own; the newest set in `target/containers-assets`; and `target/release/dzc-test` as the client. On
Linux it uses **the installed engine**, so run them there in a virtual machine you can throw away.

## Checks

| Script | Checks |
|---|---|
| `guest-boot/test-linux.sh` | the runtime as root, in a privileged container. `guest-boot/mkdata.sh --fsck` checks a data disk |
| `engine/battery.sh` | 27 everyday uses of `docker`, Compose and buildx |
| `engine/differential.py` | the same commands on Docker and here, compared. Needs a throwaway Docker engine |
| `engine/replay.py` | the requests real clients sent, against `s2/api-matrix.md` |
| `engine/binds.sh`, `fsevents/fsevents.sh` | folders of the Mac, and file events in them. Each runs its own engine |
| `engine/host-loopback.sh`, `engine/dns-wake.sh`, `engine/first-out.sh` | from a container to the Mac; names and the internet right after a wake |
| `engine/exec_stress.py`, `engine/portstress.py`, `engine/soak.py` | many at once. `soak.py` kills the daemon as it goes |
| `engine/unread-stream.ts` | clients that stop reading, or send and read a lot at once, must not hold up the others. Run it after a change to streams or ports |
| `engine/stream-losses.ts` | bytes that must arrive, and containers that must stop, start again and be removed beside a client that does not read. Its last check stops the engine |
| `engine/gates.py` | how long a wake takes and what memory it needs |
| `parity/cp.sh`, `ports.sh`, `watch.sh`, `prunes.sh` | the same steps on any Docker engine, to compare. `prunes.sh` **prunes** by label |
| `parity/testcontainers` | Testcontainers for Go |
| `buildkit/real-check.sh` | builds with BuildKit. **Prunes** the build cache. Start the engine with `--builder-idle-secs 20 --warm-secs 30` |
| `buildkit/h2-peers.sh` | `doze-h2` between BuildKit's own client and server |
| `registry-auth/check.sh` | private registries: login, push, pull, a credential helper. Needs a checkout of doze (`DOZE_CORE`) |
| `names/names-e2e-darwin.sh` | `.doze` names on a Mac where doze runs. **Writes to the real `~/.doze`** while it runs |
| `stack/first-request.sh` | a request through doze to a container that sleeps |
| `ext4-oracle/oracle.sh` | the data disk against `mke2fs`, `e2fsck` and two kernels ([its own page](ext4-oracle/README.md)) |
| `pullmem/pull-footprint.sh` | the daemon's memory during a pull |
| `linux/` | the installed engine on a Linux host, **as root**: `suite.sh` runs most of it; `killtests.sh` **kills** the daemon and the agent; `powercut.sh` runs on a Mac and **cuts the power** of a Lima virtual machine |

`engine/pullbench.py` and `engine/heartbeat/daemon_beat.sh` stop daemons by the name of the program, not only their own.
Do not run them on a computer where an engine is in use.

## Finished measurements

They ran on one Mac at one time, with tools and folders that may no longer be there. Do not expect them to run.

| Where | What was asked |
|---|---|
| `x*.py`, `results/`, `idle/`, `gaps/` | what makes a start slow, step by step |
| `vz/`, `kernel/`, `save/`, `eofwake/` | what Virtualization.framework can do, and where it surprises |
| `erofs-boot/`, `erofs-oracle/`, `engine/spike`, `engine/layers` | how image layers get into the virtual machine |
| `engine/memory`, `engine/heartbeat`, `engine/storage` | what gives memory back to macOS, idle cost, a disk's flushes |
| `s2/` | which requests `docker`, Compose, buildx and Testcontainers send |
| `h2h/`, `compare/` | this engine beside others on one machine. [Beside Colima](../../docs/compare/colima.md) explains `compare/` |
| `windows/` | what a Windows port would need. Never run |

Some code still uses files from here: the helper is signed for tests with `vz/ent.plist`, and `eofwake/` and
`guest-boot/eof-wakeup.c` show a fault of macOS that the code works around.
