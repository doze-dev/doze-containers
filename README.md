# doze-containers

[![ci](https://github.com/doze-dev/doze-containers/actions/workflows/ci.yml/badge.svg?event=merge_group)](https://github.com/doze-dev/doze-containers/actions/workflows/ci.yml)

A container engine for your Mac or Linux computer that answers Docker's API, so `docker`, Compose and Testcontainers
work with it. A container that nobody uses can go to sleep and give its memory back. Its port stays open, and the next
connection starts it again. The download for a Mac is 10 MB, with no window and nothing in the menu bar: you use it from
the terminal, with its own command, `dzc`, or with the `docker` command you have.

It is for development. Do not run production on it.

![dzc top: a Compose project of three containers awake, two other containers asleep with the memory they gave back](docs/images/dzc-top.png)

*`dzc top`, the live view. The numbers in brackets are what the sleeping containers held before.*

## Install

On a Mac with Apple silicon and macOS 26:

```sh
brew install doze-dev/tap/doze-containers
```

On Linux, take the `.deb`, the `.rpm` or the `.tar.gz` from the
[releases](https://github.com/doze-dev/doze-containers/releases). [Running it](docs/running.md) has the steps, and how
to do without Homebrew.

There is nothing to start. The first `dzc` tells macOS about the engine, without a password, and from then on macOS
starts it when something connects.

## Run something

```console
$ dzc run -d --name web -p 8088:80 -l dev.doze.sleep=60 nginx:alpine
  ● web started
  Next: dzc logs -f web   ·   dzc stop web
```

It is at `http://localhost:8088`. The label says that it may sleep after 60 seconds without use. To see that at once:

```console
$ dzc sleep web
  · web went to sleep
  asleep is not off: a connection wakes it

$ dzc
      NAME   STATE    IMAGE          ADDRESS          MEM       IN STATE   PART OF
  ·   web    asleep   nginx:alpine   localhost:8088   [13 MB]   0s         -
  1 container · 0 awake · 1 asleep

$ curl -s -o /dev/null -w '%{http_code} in %{time_total} s\n' localhost:8088
200 in 0.023097 s
```

`dzc rm -f web` removes it.

Without the label a container stays up, as it would with any other engine. [Sleep and wake](docs/sleep.md) says what
counts as use, and what a Compose project needs.

## Use it with `docker`

`docker` is not part of the download. If you have it, point it here:

```sh
eval "$(dzc shell-init)"
docker compose up -d
```

This changes the shell you type it in and nothing else, so another engine on the same computer is left alone.

## With doze or without

This is the engine inside [doze](https://github.com/doze-dev/doze). There it also has a window, names such as
`http://web.containers.doze` instead of ports, and containers that sleep without being told. By itself it has the
terminal, `localhost`, and the label. Both use the same engine and the same containers, so you can add doze later.

## Read on

- [Running it](docs/running.md): Linux, Compose, builds, tests, updating, removing
- [Troubleshooting](docs/troubleshooting.md), which starts with `dzc doctor`
- [What it does not do](docs/running.md#what-it-does-not-do), and [Docker's API, call by
  call](docs/port/containers/COMPATIBILITY.md)
- [How it works](docs/architecture.md)
- [Every page](docs/README.md)

To change the code, start with [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence and trademarks

Apache License 2.0: see `LICENSE` and `NOTICE`.

Docker is a trademark of Docker, Inc. doze-containers is not affiliated with, endorsed by or sponsored by Docker, Inc.
