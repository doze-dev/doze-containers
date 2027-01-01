# Architecture

How the engine is put together. It follows one container from `docker run` to a running process, to a connection, to
sleep and back, and says at each step which code does it. Why it is built this way is in [Decisions](decisions.md).

## The parts

```mermaid
flowchart LR
    cli["docker, Compose, dzc, doze"] -->|"one Unix socket"| d
    subgraph mac["your Mac"]
        d["<b>doze-containerd</b><br/>the engine"]
        v["<b>doze-vmm</b><br/>holds the virtual machine"]
        s[("layers, records,<br/>logs, data.img")]
        d --- s
        d -->|"vsock connections,<br/>handed over"| v
    end
    subgraph vm["Linux virtual machine"]
        g["<b>doze-guest</b><br/>process 1, the runtime"]
        c["containers"]
        g --- c
    end
    v --> g
```

| Program | What it does | Lives |
|---|---|---|
| `doze-containerd` | everything that is remembered or decided: images, records, logs, networks, ports, when to sleep. Answers Docker's API and our own protocol | from the first connection until it has had nothing to do for 30 seconds. It stays while it holds a published port |
| `doze-vmm` | a small Swift program that starts one virtual machine with Apple's Virtualization framework and owns it | as long as the virtual machine. It outlives the daemon |
| `doze-guest` | process 1 in the virtual machine, and the container runtime: namespaces, cgroups, mounts, seccomp, networks, `exec` | as long as the virtual machine |
| `dzc` | the command. A few lines over a library in doze, which `doze containers` uses too | one command |

On Linux there is no virtual machine and no `doze-vmm`: the daemon runs `doze-guest --host` as a child, on your own
kernel. The rest is the same code ([On Linux](#on-linux)).

The daemon uses threads and blocking calls, with no async runtime. There is no process per container on the Mac or in
the virtual machine apart from the container's own.

## A client connects

launchd (systemd on Linux) holds the socket and starts the daemon at the first connection. `engine.sock` and
`docker.sock` are two names for that one socket. The daemon tells its clients apart by the first byte: `{` is our
control protocol, newline-delimited JSON with numbered requests; anything else is HTTP, for Docker's API.

- `docker/` has our HTTP server and maps Docker's calls onto the engine. The routes and types are in the crate
  `doze-dockerapi`, which knows nothing of the engine.
- `control/` serves `dzc`, `dzc top` and doze. Its protocol is in doze's SDK (`doze-containers-proto`).
- `engine/` does the work for both.

Lists, inspects and pings are answered from the daemon's own records. They never start the virtual machine.

## An image is pulled

Each image has a thread of its own, six at once and three for one registry. A layer that two images need is fetched
once.

Layers are not unpacked. Each one is converted, on the Mac, to a read-only file system image in the EROFS format, and
stored under its chain id (itself and everything below it). The largest layer of a pull is converted while it downloads.
The directory of layers is shared with the virtual machine, so a new layer is there about a millisecond later.

While a layer comes in, its bytes are told twice a second, on the pull's own stream and to whoever follows the events. The
event log does not keep them.

A registry's login comes with each request and is never stored.

## The virtual machine starts

The daemon starts `doze-vmm`, which boots our own small Linux kernel. `doze-guest` is the only program in its first file
system. Because a start of a container is waiting for this, it does very little: mount the data disk, bring up the
network, and say `ready`. The daemon then sets the clock, sends the networks and the firewall, and starts the container.

| Device | |
|---|---|
| the data disk | `data/vm/data.img`, an ext4 disk for the containers' writable layers and the volumes. Our own formatter makes it (`doze-ext4`) |
| the layers | the directory of converted layers, read-only |
| the binds | your folders. It starts empty, and a folder is added when a container that mounts it starts |
| vsock | the connections between the daemon and the agent |
| network | the framework's NAT |
| Rosetta | for `linux/amd64` programs, if it is installed |

It starts with 2 GB of memory and 4 processors, and the agent adds more, in blocks of 128 MB, as containers need it.

The daemon does not talk to the agent through the helper. It asks the helper for vsock connections and gets each as a
file descriptor. One of them carries requests to the agent. A pool of others is kept ready for ports and streams.

On such a connection each side sends only as much as the other has said it has room for, at most 256 KB, and the daemon
always reads that much, whether or not its own client does. Otherwise one client that stops reading would stop every
connection of the virtual machine ([Workarounds](#workarounds)). The crate `doze-session` does this for both sides. An
agent from before this, in a virtual machine that an older engine left running, is served without it.

## A container starts

The agent stacks the image's layers and a writable directory with overlayfs, mounts volumes and folders, and starts the
process in its own namespaces and cgroup, with the seccomp filter, the device rules and the capabilities that
`doze-runspec` worked out from the image and the request. That crate, in doze's SDK, is pure: image and request in, plan
out. It is tested against what Docker does.

Output goes over a stream to the daemon, which keeps it on the Mac in two files of a limited size. When no daemon is
connected, the agent keeps the last megabyte of each stream.

A client that is attached and does not read holds the process back, as Docker's does. It does not hold back the
process's end: the rest of the output is then queued for it (`engine/hub/client.rs`), and the log is complete. Each run of
a container has a number, and nothing that comes late of one run reaches the log or the clients of the next.

## A connection comes in

The daemon listens on each published port on the Mac. A connection takes one of two roads (`engine/ports.rs`):

- **NAT**: straight to the virtual machine's address, where the agent has a rule for the port. The fastest for a lot of
  data. Each such connection takes a place in a table of the Mac's packet filter that all programs share, so there is a
  budget for them.
- **The dial port**: over one of the pooled vsock connections, to the agent, which connects to the container. This takes
  the rest.

If the container sleeps, the connection waits here while it is woken, and until its probe passes (`engine/ready.rs`).

The other way, a container that connects to `host.docker.internal` is tried through the NAT first. If that is refused,
the helper makes the connection to `127.0.0.1` on the Mac. Names are looked up by the Mac as well: the agent runs a DNS
server for each container, answers containers' names itself, and passes the rest to the helper, which asks macOS.

## It sleeps and wakes

Three things sleep, each for its own reason. What decides is pure code without a clock, in
`doze-containers-policy`. The engine carries it out.

1. **A container** with a sleep rule is idle when nothing uses it. It is frozen for up to 30 seconds, then stopped with
   its own stop signal. Its record says `asleep` and its ports stay open. A use starts it again
   (`engine/sleep.rs`, `engine/rouse.rs`). Containers on a network of their own go together (`engine/peers.rs`).
2. **The virtual machine** shuts down when no container has been awake for a while: 30 minutes, or 1 minute if it has
   grown much. Shutting down is the only thing that surely gives its memory back to macOS.
3. **The daemon** ends when nobody is connected and it holds no port. It leaves the virtual machine's deadline with the
   helper. The next daemon finds the helper by its lock file and takes over what runs.

Everything that needs the virtual machine takes a hold on it, and only `Engine::settle_vm` may stop it, under the same
lock that a start takes. So a start that arrives while the machine goes to sleep waits for the stop to end, then boots.

The last thing the guest does before it powers off is to put on the disk what containers wrote and never flushed. The
helper gives it as long as it goes on writing (`vmm/lastflush.swift`), and stops it hard only 5 seconds after the last
write.

On this path nothing is tried again behind your back. If a step fails, that request fails with the reason, and the next
request starts afresh. The one exception is a program that has started and does not listen yet: its connection waits for
it.

## When something dies

- **The daemon.** Containers go on, since the helper and the agent hold them. The next daemon asks the agent what runs
  and compares that with its records.
- **The power.** Each container has two files: `<id>.json`, flushed to the disk, with what it is; and `<id>.run`, not
  flushed, with what it is doing. Losing the second costs nothing that matters. Files are written beside their final
  place and renamed. The data disk has a journal. What containers saved in about the last half second can be lost
  ([decisions](decisions.md#a-flush-is-a-real-flush-except-where-losing-it-is-harmless)).
- **An older engine meets newer data.** `data/FORMAT` holds a number, and a daemon refuses data with a higher one than
  it knows. It is 1, and 2 while there is something that 0.1.11 would misread: a volume that is a folder of yours, which it
  would not use, or a container set aside in `state/damaged`, whose files it would delete on Linux. The way back to
  0.1.11 is then to put the record or the state directory back from a backup, or to remove for good what it is about
  (`docker rm` with the container's id; `docker volume rm`, which leaves your folder), and to start this engine once
  more: at a start with neither left the number is 1 again.
- **A record is damaged.** One container's is moved to `state/damaged`, and everything else starts. Its files stay, the
  engine says which container it is, and no clean-up takes a volume while the record is there. The same holds when
  the whole state directory is lost: containers that still run are asked to end, each by its own stop signal, and noted in
  `state/damaged` instead of being taken for removed ones. `docker rm` with its id frees such a
  container's own files and leaves its volumes. Nothing starts on the data of one that still runs. If the list of
  volumes or images is damaged, or every one of several containers' records, the daemon does not start, and its message
  says what to do. Nor does it when a record is whole and was written by a newer engine.
- **A volume's first copy from its image was cut off.** The image's files are copied beside the volume's own and moved in
  only when all are there, so what is left of the copy is deleted, or the last moves are made. The volume itself is never
  emptied. 0.1.11 copied straight into it: if it was cut off there and left files, a container that would have the volume
  filled is refused, and the message says how to keep them or begin again.

All reading and writing of records goes through `doze-fs`, so that tests can cut the power after every operation on a
simulated disk.

## Building images

`docker build` speaks BuildKit's own protocol. The engine runs the `moby/buildkit` image as a hidden container and passes
the calls on (`build/kit/`, with HTTP/2 from `doze-h2`). The result is pushed to a registry that only that container can
reach, which writes into the engine's own store; a layer that is there already is not sent. The old build API, for
clients without buildx, is our own code in `build/classic/`.

## File changes

Linux hears nothing about a change that macOS makes in a shared folder. The daemon watches the folders with FSEvents,
and sends changed paths to the agent, which passes them to a small addition in our kernel
(`assets/kernel/doze-fsnotify.patch`). The kernel looks each name up again and raises the event that a change inside Linux
would have raised. Nothing is written to your files for this.

## On Linux

| On a Mac | On Linux |
|---|---|
| `doze-vmm` and its lock | the agent, a child of the daemon in its own process group, with a lock of its own |
| virtual machine asleep and awake | no agent, and an agent; a start takes milliseconds |
| data disk | directories in `/var/lib/doze-containers` |
| layers over a share | the same files, mounted directly, or through a loop device on an older kernel |
| vsock and framed streams | Unix sockets |
| ports carried by the daemon | rules in the kernel for containers without a sleep rule; the daemon carries the rest |

Our bridges are `dzc0` and `dz-…`, in address ranges that Docker and Podman do not use, and our firewall tables have our
own names. If another program's rules drop forwarded packets, three rules for our bridges are added to its chain.

At start the daemon checks what the kernel can do and names each thing that is missing.

## Inside doze

doze and `dzc` find the same engine in the same place. Whichever is installed first puts it there. The newer one brings
the engine: it is copied to `~/.doze/containers/engine/<version>-<commit>`, the launchd job is pointed at it, and the
copy before it is kept for `dzc install --previous`. An engine is never replaced by an older one. Clients and engine
compare a protocol number when they connect, not a version, so different versions work together while the number is the
same.

A container of a doze project carries the label `dev.doze.stack`. doze decides when it sleeps, and the engine refuses to
stop it for anybody else, naming the doze command to use.

`.doze` names need doze's network service, so the engine claims a name only when there is a doze home
(`engine/names.rs`). On Linux it has none.

## Workarounds

Each of these looks wrong until you know the cause, which is outside our code. Do not remove one without repeating the
measurement.

| What | Why | Where |
|---|---|---|
| Streams over vsock end with an empty frame, not by closing one side | the framework loses a half-close about once in 2,000 to 4,000 connections | `framed.rs`; `doze-guest` `session.rs` |
| A stream over vsock has a window, and whoever reads it for the daemon never waits for anything else, not even to write | the framework carries all of the virtual machine's vsock connections on one queue, and that queue waits while one socket on the Mac is full (it holds 8 KB) | `doze-session`, `framed.rs`; shown by `spikes/e0-containers/engine/unread-stream.ts` |
| A daemon thread waits in `poll` before it reads a client's socket, for at most a second | macOS sometimes does not wake a blocked `read` for a half-close (79 of 696,000) | `docker/mod.rs`, shown by `spikes/e0-containers/eofwake` |
| The helper keeps a vsock object for 100 ms after the daemon is done | closing it earlier breaks the connection, or macOS collects the descriptor on its way | `vmm.swift`, `handover.rs` |
| The NAT road has a budget: 512 at once, then 32 a second | the Mac's packet filter holds about 10,000 connections for all programs | `engine/ports/budget.rs` |
| macOS is given a link in `run/binds` for each shared folder, and the link of a folder that is gone leads to an empty one of its own | macOS refuses the whole set of folders for one that is gone, and does not say so; one that a container has open cannot be left out | `bindfolders.swift`, `engine/binds/look.rs` |
| The helper counts every folder it was ever given, and refuses more at about 2,200 | the virtual machine's process dies, and every container with it, when macOS holds 512 KiB for them. It lets go of none before the machine ends | `bindfolders.swift` |
| The helper has the disk image written out every 20 ms while the guest writes | otherwise a database's flush waits for everything else that was written | `imageflush.swift` |
| A port we let go of in the last 5 seconds is tried again for up to a second | macOS frees a closed listener a moment late | `engine/listen.rs` |
| A listener waits on its socket and on a pipe | nothing ends an `accept` on both systems | `engine/closing.rs` |
| Small shared folders are also looked at once a second | FSEvents can run seconds late on a busy Mac | `engine/watch.rs` |
| The agent sets the bridge's neighbour entry itself | Linux ignores a new address for a second after the last one was confirmed | `doze-guest` `netlink/rtnl.rs` |
| Installed programs are under `/usr/libexec` or labelled `bin_t` | under SELinux, systemd may not let a program from `/usr/lib` reach port 443 | `assets/linux/install.sh`, `packaging/linux` |
