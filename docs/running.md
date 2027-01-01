# Running it

The engine runs your containers, and starts by itself when something connects to it. You talk to it with `dzc`, which
comes with it, or with your own `docker` command.

## On a Mac

You need Apple silicon and macOS 26 or newer.

```sh
brew install doze-dev/tap/doze-containers
dzc
```

The first `dzc` sets the engine up: it copies it to `~/.doze/containers/engine` and gives macOS a job that starts it
when something connects. It asks for no password. `dzc install --dry-run` shows those steps without doing them.

Without Homebrew, fetch the archive with `curl`:

```sh
curl -LO https://github.com/doze-dev/doze-containers/releases/download/engine/v0.1.13/doze-containers-0.1.13-darwin-arm64.tar.gz
tar -xzf doze-containers-0.1.13-darwin-arm64.tar.gz
./doze-containers/bin/dzc
```

Apple has notarised the programs. The first time you run one, macOS asks Apple about it, so be online. Keep `bin` and
`libexec` side by side: `dzc` looks for the engine there.

If you have [doze](https://github.com/doze-dev/doze), you already have this engine. There is one per computer, and both
use it.

## On Linux

You need systemd, x86-64 or arm64, and a kernel with cgroup v2, overlayfs, EROFS and nftables. Containers run on your
own kernel, without a virtual machine, so the engine is a service that runs as root.

Take the package from the [releases](https://github.com/doze-dev/doze-containers/releases) and install it:

```sh
sudo apt install ./doze-containers_0.1.13_amd64.deb          # Debian, Ubuntu
sudo dnf install ./doze-containers-0.1.13-1.x86_64.rpm       # Fedora, RHEL
sudo usermod -aG doze-containers $USER                       # then log out and in
```

For any other distribution there is a `.tar.gz`: unpack it and run its `dzc install`, which asks for your password once.
Membership of the group is as good as root ([Security](security.md#who-may-use-the-engine)).

**Before you shut a Mac down,** stop a container that needs more than a second or two to end (`dzc stop db`, or
`dzc sleep --force` for all). When macOS shuts down or restarts, it asks a program like the virtual machine's to end, waits
about 3 seconds and kills it, and no program can ask for more. Containers get their own stop signal at once, and up to
8 seconds if macOS leaves them that long, but not the longer time that `--stop-timeout` gives them. A database that is
cut off there loses nothing it had committed: it recovers at its next start, as after a crash.

After a reboot a container that slept wakes at its next connection. One that ran does not start by itself, not even with
`--restart always`: start it with `dzc start`.

## A first container

```console
$ dzc run --rm alpine echo hello
  alpine is not here yet; pulling it
hello

$ dzc run -d --name web -p 8088:80 nginx:alpine
  ● web started
  Next: dzc logs -f web   ·   dzc stop web

$ dzc
      NAME   STATE   IMAGE          ADDRESS          MEM     IN STATE   PART OF
  ●   web    awake   nginx:alpine   localhost:8088   13 MB   40s        -
  1 container · 1 awake
```

For its first moment it says `waking`. `dzc rm -f web` removes it.

`dzc` has the everyday verbs, spelled as Docker spells them: `run`, `ps`, `logs`, `exec`, `start`, `stop`, `restart`,
`rm`, `pull`, `images`, `inspect`. `dzc --help` lists the rest. Every command takes `-o json` for scripts. `dzc run` has
the common options only; for `--network`, `--memory` and the others, use `docker run`.

`dzc top` is the same list as a full-screen view that follows what happens. Press `?` in it for the keys.

## With `docker` and Compose

The engine answers Docker's API, versions 1.44 to 1.54, but brings no `docker` command. Install that yourself
(`brew install docker docker-compose docker-buildx`), then say where the engine is:

```console
$ eval "$(dzc shell-init)"

$ docker version --format '{{.Server.Version}}'
29.0.0-doze.0.1.13
```

Put the `eval` line in `~/.zshrc` or `~/.bashrc` to have it in every shell. For fish it is
`dzc shell-init --shell fish | source`. There are other ways, for when a variable will not do:

| | |
|---|---|
| `dzc context` | adds a Docker context called `doze`. Your current context stays; use `docker --context doze …` |
| `dzc env` | prints `DOCKER_HOST=…` for a `.env` file |
| `dzc default` | points `/var/run/docker.sock` at this engine, for programs that look only there. Asks for your password, and refuses if another engine has the path. `--undo` puts it back |

Compose works as it does elsewhere:

```console
$ docker compose up -d

$ dzc
      NAME            STATE   IMAGE                    ADDRESS          MEM     IN STATE   PART OF
  ●   hello-cache-1   awake   valkey/valkey:9-alpine   -                15 MB   1s         hello · compose
  ●   hello-web-1     awake   hello-web                localhost:8080   45 MB   1s         hello · compose
  2 containers · 2 awake
```

## Building images

`docker build`, `docker buildx build` and `docker compose build` use BuildKit. The engine runs it as a container of its
own, pulls it at your first build (about 250 MB on disk), and stops it a minute after the last one. While it runs,
it counts as a container that is awake, so `dzc sleep` asks or refuses. The cache is kept to 10 GB.

On a Mac, images for `linux/amd64` run and build through Rosetta. Install that once with
`softwareupdate --install-rosetta`. The engine looks for it when its virtual machine starts, so then stop your containers
and run `dzc sleep`.
An arm64 image is a good deal faster wherever there is one.

## In tests

Testcontainers finds the engine through `DOCKER_HOST`, which `eval "$(dzc shell-init)"` sets for one shell, or through
`dzc default`. Its clean-up container works as usual.

## Updating

`brew upgrade doze-containers`, or unpack a newer archive, and then:

```sh
dzc install
```

It moves to the newer engine when no container runs, and keeps the one before. If containers run, it says so and changes
nothing yet: run `dzc sleep --force`, then `dzc install` again, and start your containers with `dzc start`.
`dzc install --previous` goes back to the one before.
Going back to 0.1.11 is refused while there is a [volume that is a folder of yours](files-and-networks.md) or a container
whose record is damaged; [how it works](architecture.md) says what to do.
On Linux, install the newer package. An engine with containers in it goes on with the old programs until it is idle.

## Removing it

```sh
dzc uninstall
brew uninstall doze-containers
```

Your images, volumes and containers stay on the disk. `dzc uninstall --delete-data` deletes them too, after you type a
word to confirm. On Linux, remove the package. `apt purge` also deletes the data, unless a disk is mounted in it: then it
keeps the data, says so and names the commands to delete it. `dnf` never deletes it. To do it by hand, look first with
`findmnt -R /var/lib/doze-containers` that no disk is mounted there, because `rm` would empty that disk too. Then delete
the folder and the group `doze-containers`.

## What it does not do

- Swarm, plugins and `docker search` are refused with a message that says so.
- Networks are Docker's `bridge`, `host`, `none` and `container:<name>`. There is no `macvlan` or `overlay`.
- A container gets no device and no graphics card of your computer. `--device` is refused. `--gpus all`, and a Compose
  file that reserves a graphics card, are accepted and do nothing; `docker run` prints a warning that says so.
- A container does not share your computer's processes, host name or cgroups, or another container's: `--pid host`,
  `--uts host` and `--cgroupns host` are refused.
- `--ipc host` gives a container a `/dev/shm` of its own with half the memory containers have (`--shm-size` sets
  another size), which is what a browser or PyTorch asks it for. Nothing is shared with your computer, and `docker run`
  prints a warning that says so. `--ipc container:NAME` is refused.
- `seccomp=unconfined` works; a seccomp profile of your own is refused.
- On a Mac, a database cannot keep its data in a folder of yours. Use a named volume
  ([why](files-and-networks.md#your-folders-on-a-mac)).
- There is no version for Windows or for Macs with Intel processors.

[Docker's API, call by call](port/containers/COMPATIBILITY.md) has the full list, with
[each option of `docker run`](port/containers/COMPATIBILITY.md#container-options).
