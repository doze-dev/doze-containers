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

It takes **about 7.5 hours** with the machine idle, and longer while it waits for the machine to be quiet. Every
timing row has n = 10 (owner, 2026-11-30), so per product: start about 60 min (of which 50 are the ten 5-minute
idles; Colima's and Podman's ten cold starts add about 5), files 10 min (Doze, Colima) to 30 min (Kiri and Podman,
whose bind mounts are slow), memory 5, ports 6, idle, network, soak, correctness and images about 15, plus the idle
checks. It then writes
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

On 30 Nov, `fseventsd` sat at about 100% of a core and WindowServer at about 37%, on their own. While that lasts, the
20% rule never passes: every section waits out `--idle-timeout` and the report comes out NOT FINAL. If the owner
accepts them as background, add `--allow-busy fseventsd,WindowServer`; the report then names what was left out of the
check.

Other options: `--section 1,2,...` (a subset), `--dry-run` (2 runs each, small sizes: checks that everything runs),
`--threshold 3.0`, `--idle-timeout SECONDS` (default 4 h; after it the section runs and the report is not final).

## What it measures

| # | Section | Rows |
|---|---|---|
| 1 | Idle | footprint and count of every process of the product with the VM stopped, and up with nothing running after 60 s; CPU over 60 s idle; top's energy-impact column (powermetrics needs root); the user's default Colima as the background |
| 2 | Start | `docker run --rm alpine true` (Podman: `podman run`) warm, after 30 s idle, after 5 min idle, cold from a stopped VM (Doze and Kiri wake by themselves; Colima and Podman are timed from `colima start` / `podman machine start`); x10 each. The docker CLI talks through `../idle/tsproxy.py`, so each row is also split into the CLI's own launch (to its first connection) and the engine's part (first connection to the last byte back). Nothing touches the product between an idle gap and its timed run: the gate is before the gap, the VM-process watcher pauses, the VM state is read after the run |
| 3 | Memory | postgres:16 with 1 M rows created, indexed and queried (x10): time, highest footprint; footprint 0, 15, 30, 60, 120 s after the container is removed; after the soak in 7 |
| 4 | Ports | nginx `-p 18190:80`: connect-to-first-byte x100, requests/s (2,000, a connection each, 8 at once) x10, 1 GiB download x10; Doze only: first byte with the container asleep (`dev.doze.sleep=3`) and with the VM asleep too, x10 |
| 5 | Files | on a bind mount of a Mac folder, a named volume and the container layer: stat walk and read of 20,000 small files, write 5,000, 1 GiB sequential write (fsync) and read, `git status` on 15,000 files; x10 |
| 6 | Network | two containers on a user network: ping by name, 1 GiB TCP container to container; x10 |
| 7 | Soak | 200 `docker run --rm` (Podman: `podman run`) 8 at once: time per run, failures; footprint before, right after, after 120 s idle |
| 8 | Correctness | the 27-step S2 battery (`battery.sh`, as `../engine/battery.sh` adapted it) per product; 20 docker CLI commands compared with Colima's Moby |
| 9 | Images and disk | pull and first run of postgres:16 with a cold image cache x3 (public.ecr.aws's anonymous rate); disk used on the Mac (`du`) with the run's images present; install size |

Every timing is repeated 10 times (cold pulls 3) and reported as median, worst and median absolute deviation. With
`--wait-idle` there is a gate before every row (1- and 5-minute load below the threshold, names resolving) besides the
fuller check before each section, and every row records the Mac's load, free memory, compressor and swap
(`vm_stat`, `sysctl vm.swapusage`): on a Mac short of memory that dominates the after-idle rows of every product
(`../idle/README.md`). "Doze against Kiri" marks a row equal when the medians differ by at most twice the larger deviation (at
least 5%; 10% for single measurements; exact for counts), and puts WORSE rows first. The report also counts every
VM start and stop the run caused, per product ("requested" by the harness, "observed" from the VM processes), with
their times in `vm_events.json`: starting and stopping VMs reconfigures the Mac's network.

## How each product is run, and what is never touched

| Product | Instance | Reached at |
|---|---|---|
| Doze | `target-h2h/release/dzc` and the daemon beside it; assets copied to `work/doze/assets`. `--refresh-assets` stops our engine and copies the current ones: kernel and helper from `../engine/out/assets`, the agent from the newer of `../engine/out/initramfs.cpio` and the assets' copy, then rebuilds the helper into our copy with `crates/doze-containers/vmm/build.sh` if `vmm.swift` is newer; the report says if the agent, helper or daemon is older than its sources; its own Doze home `work/doze/home` (`DOZE_H2H_HOME` names another) in the product's layout (W3): data in `work/doze/home/containers/data` (a store in the old `work/doze/data` is moved there once, when no engine uses it), run directory `$TMPDIR/doze-containers-<hash of the home>` (the home's own `containers/run` would pass a socket path's 103 bytes), the daemon's log `work/doze/home/containers/logs/engine.log`; `--cpus 4 --memory 2048`, `--idle-exit-secs never` (the Docker CLI cannot start the daemon; launchd will) | `<run directory>/docker.sock` |
| Kiri 0.2.2 | `/Applications/Kiri.app` (Homebrew cask), run headless as `kiri daemon` with HOME, `KIRI_DATA_DIR` in `work/kiri`, `KIRI_SOCKET`, `KIRI_CPUS=4`, `KIRI_MEMORY_MIB=2048`; its own idle sleep (60 s) left as it ships | `/tmp/h2h-$UID/kiri.sock` |
| Colima | profile `doze-h2h` (`--cpu 4 --memory 2 --vm-type vz --runtime docker`, default virtiofs mounts), started for its turn, stopped (not deleted) after | `~/.colima/doze-h2h/docker.sock` |
| Podman 6.2.1 | machine `doze-h2h` (`--cpus 4 --memory 2048`, libkrun, rootless), started for its turn, stopped after | its API socket from `podman machine inspect` |

- **The user's default Colima is never started, stopped or changed**; it is measured as the background in section 1.
- **`~/.docker` is never written.** Every docker and colima command gets `DOCKER_CONFIG=work/dockercfg` (Colima switches
  the Docker context on start: it switches that one). Kiri's first-launch setup is not run (it would add a `kiri`
  context, PATH lines, `/var/run/docker.sock` and `/etc/resolver/kiri.local`, the last two with an admin password).
- **One product at a time**: before a product starts, the other three of ours are stopped.
- **Priorities**: the harness must run at nice 0 (it warns otherwise). Products are started and stopped at nice 0, as a
  user's would be (`dzc`, which starts our daemon; `kiri daemon`; `colima start`; `podman machine start`); every command
  that makes load (docker CLI runs, pulls, the battery) runs at nice 10, the load rule. Each process's nice is recorded
  with its footprint.
- **The load rule**: at most 8 runs or connections at once; child processes are recorded and killed on exit or Ctrl-C, and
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
  Since W2 the engine's registry is off unless `--registry-port` asks for it, so this no longer happens; on
  2026-12-11 the flag and the listener were removed.
- DNS on this Mac dropped several times during the dry run, each time within a minute or two of one of our VMs
  stopping (see `vm_events.json` and the `waiting for DNS` lines of `work/dry-*.log`); the cold starts' "uplink lease
  (DHCP)" stage took up to 48 s in that window. The harness waits it out instead of recording failures.

## On a Linux host

The same harness runs on Linux (`sys.platform` "linux"; on a Mac nothing changes), as root, from a writable copy of
this folder beside `../engine` and `../idle` (`../s2` is taken from the repository: `$H2H_REPO`, else the read-only
mount of the Mac's). Three products, one at a time, each started and stopped by the harness (`products_linux.py`):

| Product | Started / stopped | Reached at |
|---|---|---|
| doze | `../linux/install.sh`'s units; a drop-in in `/run/systemd/system/doze-containers.service.d/h2h.conf` (`--inherit --idle-exit-secs never`) for the run, removed at stop; `dzc engine stop` / `wake` stand for the VM's stop and wake (the agent `doze-guest`) | `/run/doze-containers/docker.sock` |
| dockerd | `systemctl start docker.socket docker.service` / `stop docker.service docker.socket containerd.service`; never sleeps | `/var/run/docker.sock` |
| kiri | `$H2H_KIRI_DIR/kiri daemon` (default `/opt/kiri-h2h`) with `$H2H_KIRI_ENV` (K=V pairs); its agent `kiri-init`; the functions marked KIRI-LINUX are to finish | `$H2H_KIRI_SOCKET` (default `/run/kiri-h2h/kiri.sock`) |

What differs (`linuxhost.py`): memory is the PSS of the product's own processes (`/proc/<pid>/smaps_rollup`) plus
`memory.current` of its containers' cgroups (Doze `/sys/fs/cgroup/doze-containers/*`, dockerd
`system.slice/docker-*.scope`, Kiri from each container's init pid), the split in each row's note; "VM" rows become
"agent" / "engine up" rows; CPU is utime+stime from `/proc/<pid>/stat`; the host's state is `/proc/meminfo`; energy and
the default Colima are not measured. Section 2 adds "cold: service stopped" (every process stopped; Doze and dockerd
are started by the run's connection through systemd's socket; Kiri's daemon start is timed before the run); tsproxy
runs unchanged on CLOCK_MONOTONIC. File fixtures are in `/var/tmp/h2h-files`; the Docker config is
`/root/h2h-dockercfg`. The report adds "Doze against dockerd", and the differential's reference is dockerd.

```sh
cd ~/e0/h2h
sudo python3 run.py --wait-idle --product doze --out results/linux
sudo python3 run.py --wait-idle --product dockerd --out results/linux
sudo H2H_KIRI_ENV='K=V ...' python3 run.py --wait-idle --product kiri --out results/linux
```

`--runs N` (both platforms) sets the repetitions of every timing row; `--idle-short` makes section 2's long gap 120 s
instead of 300 s (the row's name says which).

## Files

`run.py` (options, the run, the idle and DNS checks), `sections.py` (the nine sections), `products.py` (the four
products and the background), `common.py` (processes, `footprint`, CPU time, statistics, VM events), `report.py`
(REPORT.md), `battery.sh` and `compose/` (the S2 battery); on Linux, `products_linux.py` and `linuxhost.py`. `work/`
keeps state between runs: the products' data (images are not pulled again), the file fixtures, the private Docker
config. `downloads/` has the Kiri DMG and the release's SHA256SUMS.
