# Troubleshooting

Start with `dzc doctor`. It looks at the engine, your computer and your `docker` command, and then does three real
things: it pulls a small image, looks a name up from a container, and connects to a published port.

```console
$ dzc doctor
  ✓  engine          answers at ~/.doze/containers/run/engine.sock · awake
  ✓  virtualization  kern.hv_support is 1
  ✓  data on APFS    /Users/you/.doze/containers/data
  ✓  program         doze-containerd 0.1.11, files match the manifest
  ✓  address range   172.16.0.0/12 overlaps none of this machine's networks
  ✓  socket path     88 characters (the limit is 103)
  ✓  docker          /opt/homebrew/bin/docker 29.7 · not pointed here yet
  !  default socket  /var/run/docker.sock is free
                     IDEs and test libraries look there · dzc default
  ✓  pull            busybox:1.37 from Docker Hub in 2.1 s
  ✓  name lookup     a container resolved registry-1.docker.io
  ✓  published port  127.0.0.1:50480 reached a container in 59 ms
```

If the engine itself has a problem, the last three are left out. `dzc doctor --quick` starts nothing.

`dzc engine logs` prints the engine's own log, and `dzc logs <name>` a container's.

## `docker` cannot connect, or shows other containers

It is talking to another engine. The `docker` line of `dzc doctor` says which. In that shell, run
`eval "$(dzc shell-init)"`. An editor or a test library that ignores this wants [`dzc default`](running.md#with-docker-and-compose).

On Linux, "permission denied" means you are not in the group `doze-containers`, or have not logged in again since you
joined it.

## I cannot reach a container

1. `dzc` shows its address. If there is none, it was started without `-p`.
2. If it is not in the list, it ended. `dzc -a` shows it and `dzc logs <name>` usually says why.
3. If `dzc` says `waking` for long, and after two minutes marks it with `!`, the port you published is not one the
   program listens on. `dzc logs <name>` then has a line such as `port 3000 does not listen`. Until
   then a client waits. In `dzc top`, `d` shows the ports it really has.
4. A program that listens on `127.0.0.1` inside a container hears only itself. Start it on `0.0.0.0`.

## It never sleeps

- It has no `dev.doze.sleep` label. `dzc inspect <name>` shows its labels.
- A neighbour on its network has none ([a whole project](sleep.md#a-whole-project)).
- Something holds a connection open, such as an app's pool of database connections or a database browser.
- It is starting for the first time and still at work. The engine does not interrupt that.

## It ended with 137

Something killed it, usually for want of memory: its own limit (`--memory`) or the engine's. `dzc settings` shows the
latter. `dzc doctor` says when the virtual machine is short.

## The disk is full

`dzc disk` shows what takes the room, and `dzc clean` gives back what nothing uses. On a Mac the engine's disk grows only
when its virtual machine starts, so after making room on the Mac, run `dzc sleep`.

## A file change does not show up

Save the file again and look inside the container with `docker exec <name> cat <file>`. If the content is old, the folder
was probably replaced while the container ran, and its log says so; restart it. If the content is new and only the
watcher is quiet, it may be one that cannot follow thousands of files changed at once, as when you switch branches.

## A program works elsewhere and not here

On a Mac the containers' Linux is built for this engine and leaves some things out: kernel modules, VPN interfaces (TUN,
WireGuard), packet capture (`tcpdump`), iptables (nftables works), loop devices, and programs for 32-bit ARM or 32-bit
x86.

Tools that read the host's own `/proc` or `/sys` through a mount, such as cAdvisor and node-exporter, cannot do it on a
Mac.

## Reporting a problem

Open an [issue](https://github.com/doze-dev/doze-containers/issues) with the output of `dzc doctor`, the command that
shows the problem, and the end of `dzc engine logs`. Read the log first: it has the names of your containers and folders.
