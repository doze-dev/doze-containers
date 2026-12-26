# Security

This page is about what a container can reach on your computer, and who can tell the engine what to do. To report a
vulnerability, see [SECURITY.md](../SECURITY.md).

## Who may use the engine

Whoever can open the engine's socket can start a container with any folder the engine can read.

- **On a Mac** the engine runs as you, and only you can open the socket.
- **On Linux** it runs as root, and the group `doze-containers` can open the socket. Adding somebody to that group is
  the same as giving them root.

Nothing listens on the network for the engine itself. Only the ports you publish do, and `-p 8088:80` publishes to your
whole network. Write `127.0.0.1:8088:80` to keep one to yourself.

## What holds a container

A container has its own processes, files, network and host name, a limit on its system calls (Docker's default seccomp
profile), Docker's default capabilities, and no devices beyond the usual ones such as `/dev/null`.

Root in a container is root in the system it runs on, limited by the above; there is no user namespace. On a Mac that
system is the virtual machine, so a program that broke out of its container would still have to leave the virtual
machine. On Linux it is your computer, as with Docker.

There is no AppArmor and no SELinux confinement. `--security-opt apparmor=…` and `label=…` are accepted and do nothing.

These take the walls away, as they do elsewhere:

| | |
|---|---|
| `--privileged` | no seccomp and all capabilities. On a Mac the container can then reach the virtual machine's disk, with every volume on it, and can write to every folder that any running container has, read-only ones included |
| `--security-opt seccomp=unconfined` | all system calls |
| `-v /var/run/docker.sock:…` | the container can use the engine as you do |
| `-v "$HOME:…"` | the container can change your whole home folder |

## What any container can reach

- **The internet and your local network**, through your computer.
- **Every port of your computer**, by `host.docker.internal`. On a Mac this includes programs that listen only on
  `127.0.0.1`, such as a development database without a password. `--network none` closes both.
- **The folders you gave it**, and nothing else of yours. A link that points out of such a folder is followed inside the
  container, not on your computer. Write `:ro` when it only has to read.

## Logins and secrets

`docker login` keeps your password where your `docker` command keeps it. The engine gets it with each pull or push and
does not write it to disk. A proxy's password is kept in the settings file, which only you can read, and is shown as
`***`.

Environment variables of a container, passwords among them, are kept with the container on disk, and
`docker inspect` prints them.

## Checking a download

Each release has a `SHA256SUMS`. Every engine also has a `manifest.json` with the size and checksum of each of its
files, and refuses to start when a size does not match. The programs are signed, but not with an Apple developer
certificate, and are not notarised.
