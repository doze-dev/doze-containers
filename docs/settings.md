# Settings

Nothing needs setting before you start. A company network or a small computer are the usual reasons to change something.

```console
$ dzc settings
  Memory      up to 27 GB (sized for this machine)
  CPUs        14 of 18 cores (sized for this machine)
  Stays warm  30 min
  Proxy       the system's (it has none)
  Mirrors     none: images come straight from Docker Hub
  Insecure    none: every registry needs a certificate that checks out
  Addresses   172.16.0.0/12  the engine's own

  change one: dzc settings memory 8g   all of them: dzc settings --help
```

A change is kept, and it stops nothing.

## Memory and processors

```sh
dzc settings memory 8g      # or auto
dzc settings cpus 4         # or auto, all
```

On a Mac these are the most that all containers together may use. The virtual machine starts with 2 GB and 4 processors
and grows when a container needs more. `auto` is your Mac's memory less a quarter, and four fifths of its processors. A
change counts from the next time the virtual machine starts; `dzc sleep` makes that now.

On Linux there is no virtual machine, and both are refused. Limit one container with `docker run --memory 512m --cpus 2`.

## How long the virtual machine stays up

`dzc settings warm 5m`, `off` or `always`; it is 30 minutes unless you change it. More in
[Sleep and wake](sleep.md#the-virtual-machine).

## A company network

**A proxy.** On a Mac the engine takes the one from System Settings. On Linux it takes `HTTPS_PROXY`, `HTTP_PROXY` and
`NO_PROXY` from its service, not from your shell. To name one:

```sh
dzc settings proxy http://proxy.example.com:3128
dzc settings proxy --bypass localhost,.example.com
```

It is for pulls and pushes. Containers get it only with `dzc settings proxy --containers yes`, and then a password in
its address is readable inside them. Automatic proxy files (PAC) and SOCKS proxies are not supported.

**The company's certificate.** Add it to your computer's own trust store, and the engine trusts it. Docker's `certs.d`
folder is not read.

**A mirror of Docker Hub.** `dzc settings mirrors https://hub.example.com` is tried first, and Docker Hub after it.

**A registry without a good certificate.** `dzc settings insecure registry.local:5000`. Anybody on the way to such a
registry can change what you pull. One on `localhost` needs no setting.

**Addresses that clash.** If your VPN uses addresses that the engine gives to container networks, parts of it stop
answering. `dzc doctor` tells you. Move the engine out of the way, and make your networks again:

```sh
dzc settings addresses 10.210.0.0/16
```

`mirrors` and `insecure` take the whole list each time; `none` empties it.

## When the power fails

What a container saved survives a crash of the container, the virtual machine or doze. On a Mac, a power cut or a crash of
macOS can lose about the last half second of it, and in rare cases leave a file half-written. To rule that out, stop the
engine with `dzc engine stop`, add `"full_flush": true` to the settings file below, and start your containers again. Every
save then waits for the Mac's drive: a database that saves for one client at a time does so about twenty times slower.
There is no `dzc settings` command for it yet. On Linux it changes nothing.

## Where things are

| | Mac | Linux |
|---|---|---|
| Images, volumes, containers | `~/.doze/containers/data` | `/var/lib/doze-containers` |
| The settings | `~/.doze/containers/data/state/settings.json` | `/var/lib/doze-containers/state/settings.json` |
| The socket for `docker` | `~/.doze/containers/run/docker.sock` | `/run/doze-containers/docker.sock` |
| The engine's log (`dzc engine logs`) | `~/.doze/containers/logs/engine.log` | the journal |
| The programs | `~/.doze/containers/engine` | `/usr/libexec/doze-containers` |

`DOZE_HOME` moves `~/.doze`. If that makes the socket's path longer than macOS allows (103 bytes), the socket goes to a
folder under `$TMPDIR`; `dzc env --host` prints where it is.

On a Mac, everything in your containers' file systems and volumes is in one file, `data/vm/data.img`. Finder shows the
size it could grow to, at least 128 GB. `dzc disk` shows what it takes. It grows by itself as long as your Mac has room.
Leave it alone while the engine is up.

## Getting disk space back

```console
$ dzc disk
  images       106 MB   2 images · 12 MB not used by any container
  containers   0 B
  volumes      0 B      0 volumes
  build cache  0 B
  logs         0 B
  total        106 MB in use · 12 MB reclaimable

$ dzc clean --dry-run
  would remove 1 image, 12 MB
    docker.io/library/alpine:latest   12 MB
  would keep every volume
  nothing removed
```

`dzc clean` removes images that no container uses. `dzc clean --volumes` removes unused volumes as well, after you type a
word to confirm. The build cache stays under 10 GB and a container's log under 512 MB without your help.

## The daemon's own options

`doze-containerd`, which macOS or systemd starts for you, has flags for testing and for unusual set-ups. They are listed
at the top of [`crates/doze-containers/src/bin/daemon/main.rs`](../crates/doze-containers/src/bin/daemon/main.rs). One
matters to people who run Linux without systemd: start it as root with
`--socket-group doze-containers --idle-exit-secs never`, or it ends after half a minute without work and nothing starts
it again.
