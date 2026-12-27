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

## Who can read what is in your containers

Only you. The images, the volumes, what a container was started with and what it printed are in `~/.doze/containers`, in
folders that no other account of the computer can open. The files in them have ordinary modes: the folder is what keeps
others out. Volumes are not encrypted beyond what your disk is.

- An engine that finds these folders open closes them when it starts, without stopping anything. Older engines left them
  open to read on a Mac.
- The engine never follows a link to do this, and leaves a folder alone that belongs to somebody else or has files in it
  that are not its own. Its log then says which folder stays open. If you moved the data to another disk and put a link
  in its place, close that folder yourself: `chmod 700`.
- Access that you gave another account by an access control list (`chmod +a` on a Mac) stays.
- On Linux the data is root's, in `/var/lib/doze-containers`. The group `doze-containers` gets the socket and not the
  files.

An administrator of the computer can read everything, as always.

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

Environment variables of a container, passwords among them, are kept on disk in the folders above, not encrypted, and
`docker inspect` prints them.

## Checking a download

Each release has a `SHA256SUMS`. Every engine also has a `manifest.json` with the size and checksum of each of its
files, and refuses to start when a size does not match. The programs are signed, but not with an Apple developer
certificate, and are not notarised.
