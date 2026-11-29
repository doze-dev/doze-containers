# h2h: Doze Containers against Kiri, Colima and Podman

The owner's rule: Doze may equal Kiri but must never be below it on any measured row. Colima and Podman are the other
references. This folder is the harness that decides it; `results/` (ignored by git) holds every run.

## The final run (on an idle Mac)

From the repository root, in a terminal you leave open (not a zsh background job: zsh's `BG_NICE` would add 5 to
every process it starts):

```sh
cargo build --release -p doze-containers --target-dir target-h2h -j 4 && \
  python3 spikes/e0-containers/h2h/run.py --wait-idle --refresh-assets
```

It takes **about 3.5 hours** with the machine idle (per product: idle 3 min, start 22 min, of which 15 are the three
5-minute idles, memory 4, ports 4, files 6 to 8, network 1, soak 3, correctness 3, images 2, plus 30 s of the idle
check before each section), and longer while it waits for the machine to be quiet. It then writes
`results/<timestamp>/REPORT.md`. The report calls itself **final** only if every section started with the 1- and
5-minute load below 3.0, nothing else above 20% of a core for 30 s, the load still below 3.0 at its end, names
resolving, and no section in error; otherwise its title says NOT FINAL and why.

Products can also be run one at a time into the same folder (the report is rebuilt from every JSON in it):

```sh
python3 spikes/e0-containers/h2h/run.py --wait-idle --product doze --out spikes/e0-containers/h2h/results/final
python3 spikes/e0-containers/h2h/run.py --wait-idle --product kiri --out spikes/e0-containers/h2h/results/final
...
python3 spikes/e0-containers/h2h/run.py --report-only spikes/e0-containers/h2h/results/final
```

Other options: `--section 1,2,...` (a subset), `--dry-run` (2 runs each, small sizes: checks that everything runs),
`--threshold 3.0`, `--idle-timeout SECONDS` (default 4 h; after it the section runs and the report is not final).

## What it measures

| # | Section | Rows |
|---|---|---|
| 1 | Idle | footprint and count of every process of the product with the VM stopped, and up with nothing running after 60 s; CPU over 60 s idle; top's energy-impact column (powermetrics needs root); the user's default Colima as the background |
| 2 | Start | `docker run --rm alpine true` (Podman: `podman run`) warm x10, after 30 s idle x10, after 5 min idle x3, cold from a stopped VM (x10 Doze and Kiri, which wake by themselves; x3 Colima and Podman, timed from `colima start` / `podman machine start`) |
| 3 | Memory | postgres:16 with 1 M rows created, indexed and queried (x3): time, highest footprint; footprint 0, 15, 30, 60, 120 s after the container is removed; after the soak in 7 |
| 4 | Ports | nginx `-p 18190:80`: connect-to-first-byte x100, requests/s (2,000, a connection each, 8 at once) x3, 1 GiB download x3; Doze only: first byte with the container asleep (`dev.doze.sleep=3`) and with the VM asleep too, x10 |
| 5 | Files | on a bind mount of a Mac folder, a named volume and the container layer: stat walk and read of 20,000 small files, write 5,000, 1 GiB sequential write (fsync) and read, `git status` on 15,000 files; x3 |
| 6 | Network | two containers on a user network: ping by name, 1 GiB TCP container to container; x3 |
| 7 | Soak | 200 `docker run --rm` (Podman: `podman run`) 8 at once: time per run, failures; footprint before, right after, after 120 s idle |
| 8 | Correctness | the 27-step S2 battery (`battery.sh`, as `../engine/battery.sh` adapted it) per product; 20 docker CLI commands compared with Colima's Moby |
| 9 | Images and disk | pull and first run of postgres:16 with a cold image cache x3; disk used on the Mac (`du`) with the run's images present; install size |

Every timing is repeated (10 for timings, 3 for heavier work) and reported as median, worst and median absolute
deviation. "Doze against Kiri" marks a row equal when the medians differ by at most twice the larger deviation (at
least 5%; 10% for single measurements; exact for counts), and puts WORSE rows first. The report also counts every
VM start and stop the run caused, per product ("requested" by the harness, "observed" from the VM processes), with
their times in `vm_events.json`: starting and stopping VMs reconfigures the Mac's network.

## How each product is run, and what is never touched

| Product | Instance | Reached at |
|---|---|---|
| Doze | `target-h2h/release/dzc` and the daemon beside it; assets copied from `../engine/out/assets` to `work/doze/assets` (`--refresh-assets` copies again); data in `work/doze/data`, run directory `/tmp/dzh-$UID`; `--cpus 4 --memory 2048`, `--idle-exit-secs never` (the Docker CLI cannot start the daemon; launchd will) | `/tmp/dzh-$UID/docker.sock` |
| Kiri 0.2.2 | `/Applications/Kiri.app` (Homebrew cask), run headless as `kiri daemon` with HOME, `KIRI_DATA_DIR` in `work/kiri`, `KIRI_SOCKET`, `KIRI_CPUS=4`, `KIRI_MEMORY_MIB=2048`; its own idle sleep (60 s) left as it ships | `/tmp/h2h-$UID/kiri.sock` |
| Colima | profile `doze-h2h` (`--cpu 4 --memory 2 --vm-type vz --runtime docker`, default virtiofs mounts), started for its turn, stopped (not deleted) after | `~/.colima/doze-h2h/docker.sock` |
| Podman 6.2.1 | machine `doze-h2h` (`--cpus 4 --memory 2048`, libkrun, rootless), started for its turn, stopped after | its API socket from `podman machine inspect` |

- **The user's default Colima is never started, stopped or changed**; it is measured as the background in section 1.
- **`~/.docker` is never written.** Every docker and colima command gets `DOCKER_CONFIG=work/dockercfg` (Colima switches
  the Docker context on start: it switches that one). Kiri's first-launch setup is not run (it would add a `kiri`
  context, PATH lines, `/var/run/docker.sock` and `/etc/resolver/kiri.local`, the last two with an admin password).
- **One product at a time**: before a product starts, the other three of ours are stopped.
- **The load rule**: the harness renices itself to 10 and everything it starts inherits it (VMs started by launchd do
  not); at most 8 runs or connections at once; child processes are recorded and killed on exit or Ctrl-C, and
  every container, volume and network it makes is named `h2h-*` and labelled `dev.doze.h2h=1` and removed.
- **DNS**: before each section and each pull the harness resolves `public.ecr.aws` and `registry-1.docker.io` and
  waits while that fails, so a DNS outage is not recorded as a product's failure.
- Images come from `public.ecr.aws/docker/library` and are pulled into each product once before measuring (with
  retries: the registry answers 429 when the anonymous rate is spent).
- Ports 18190, 18191, 18188, 18189, 15100, 18381 and 18743 are used (not the engine agent's 18088 to 18090 and 15000).

## The dry run (2026-11-29, machine busy: load 10 to 49; the numbers do not count)

`results/dry/` holds it: every section ran for every product. Things it showed that the final run will meet again:

- No `buildx` plugin on this Mac: the three buildx steps of the battery are n/a for every product.
- `build-legacy` uses a Dockerfile with `RUN --mount`, which Moby's legacy builder refuses: it fails on Colima too.
- Rootless Podman (its default) refuses `ping` in a container (`permission denied (are you root?)`): its ping row
  and the battery's `networks` step fail for that reason.
- Our engine logs `the registry is not served: 127.0.0.1:5050: Address already in use`: the engine agent's own
  daemon holds the port. It does not touch any row (the battery's built-in-registry half is not in this battery).
- DNS on this Mac dropped several times during the dry run, each time within a minute or two of one of our VMs
  stopping (see `vm_events.json` and the `waiting for DNS` lines of `work/dry-*.log`); the cold starts' "uplink lease
  (DHCP)" stage took up to 48 s in that window. The harness waits it out instead of recording failures.

## Files

`run.py` (options, the run, the idle and DNS checks), `sections.py` (the nine sections), `products.py` (the four
products and the background), `common.py` (processes, `footprint`, CPU time, statistics, VM events), `report.py`
(REPORT.md), `battery.sh` and `compose/` (the S2 battery). `work/` keeps state between runs: the products' data
(images are not pulled again), the file fixtures, the private Docker config. `downloads/` has the Kiri DMG and the
release's SHA256SUMS.
