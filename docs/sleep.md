# Sleep and wake

A container that nobody uses can stop, give its memory back, and start again when something connects to it. Its port
stays open the whole time, so whoever connects only waits a little.

## Try it

```console
$ dzc run -d --name web -p 8088:80 -l dev.doze.sleep=60 nginx:alpine

$ dzc sleep web
  · web went to sleep
  asleep is not off: a connection wakes it

$ dzc
      NAME   STATE    IMAGE          ADDRESS          MEM      IN STATE   PART OF
  ·   web    asleep   nginx:alpine   localhost:8088   [6 MB]   0s         -
  1 container · 0 awake · 1 asleep

$ curl -s -o /dev/null -w '%{http_code} in %{time_total} s\n' localhost:8088
200 in 0.023265 s
```

The number in brackets is what it held before it slept. `dzc rm -f web` removes it.

## A container sleeps only if you say so

One that you start with `dzc`, `docker` or Compose stays up until a label says how long it may be idle:

```yaml
services:
  db:
    image: postgres:18
    ports: ["5432:5432"]
    environment: { POSTGRES_PASSWORD: app }
    labels:
      dev.doze.sleep: "120"      # seconds without use, or "never"
```

The engine cannot tell an idle container from one that works on its own. **Do not give the label to something that
reads a queue or runs jobs on a timer**: only connections and commands count as use, not work inside the container.
Inside a [doze](https://github.com/doze-dev/doze) project it is the other way round. There a container sleeps after two
idle minutes unless the project's file says otherwise.

## What happens

1. **Idle.** The time in the label has passed with no open connection, no command from `exec`, and nobody attached.
2. **Dozing.** The processes are frozen where they are, for up to 30 seconds. They hold their memory and use
   no processor. If something connects now, it does not notice.
3. **Asleep.** The program gets its normal stop signal and ends, and its memory is given back. Its files stay.

Waking is a normal start of the same container, so what the program kept only in memory is gone. A cache that must not
forget has to save to disk.

A connection to a published port wakes it, and so do `docker exec`, `attach`, `start` and `restart`. Reading its logs or
its details does not. If it fails to wake, the list says so, and nothing tries again until you do.

An open connection counts as use even when it is silent. An app that keeps a pool of database connections keeps the
database awake.

## A whole project

Containers on a network of their own, such as a Compose project's, sleep and wake together. While one is in use none of
them sleeps, and a connection to one wakes them all, with what it depends on first. They have to: a sleeping container
is not on the network, so its neighbours could not wake it. `dzc sleep <name>` is about that one container and leaves the
others awake.

So **one service without the label keeps the whole project awake**. Give it to each of them, including those without a
port.

```console
$ dzc
      NAME           STATE    IMAGE                    ADDRESS          MEM        IN STATE   PART OF
  ·   shop-cache-1   asleep   valkey/valkey:9-alpine   -                [15 MB]    9s         shop · compose
  ·   shop-db-1      asleep   postgres:18-alpine       localhost:5432   [107 MB]   9s         shop · compose
  ·   shop-web-1     asleep   nginx:alpine             localhost:8080   [13 MB]    9s         shop · compose
  3 containers · 0 awake · 3 asleep
```

## When it is ready

A connection to a container that is starting is held until the program can answer. Without a label, that is when one of
its published ports listens. Some programs listen too early, and for them you can name something better:

| `dev.doze.ready` | Ready when |
|---|---|
| `port` | all of its published TCP ports listen |
| `health` | its health check passes |
| `exec:pg_isready -h 127.0.0.1` | this command, run in the container, succeeds |
| `http:8080/healthz` | this page answers with a 2xx or 3xx status (`http:/healthz` for its own port) |
| `log:ready to accept connections` | it prints a line with this text |

Connections are held for two minutes at most. `dev.doze.ready-within=600s` changes that, up to an hour. Write the unit,
`s` or `ms`: a bare number is milliseconds there, and `docker run` warns when it looks like seconds. A container that is late is not stopped. Its log says what was missing, and it works
once it is ready.

## Asleep and stopped

| | `dzc sleep web` | `dzc stop web` |
|---|---|---|
| Its memory | given back | given back |
| Its port | answers, and wakes it | closed |
| `docker ps` says | `Up`, with the label `dev.doze.state=sleeping` | nothing; it is in `docker ps -a` |

Docker has no word for asleep. That is why `docker rm` wants `-f` for a sleeping container, as for a running one.
`dzc sleep` refuses a container without a published port, since nothing could wake it.

## The virtual machine

On a Mac, containers run in one small Linux virtual machine, and that sleeps too. It shuts down 30 minutes after the last
container ended or fell asleep. If it holds much more memory than when it started, it goes after one minute, and if macOS
is short of memory it goes sooner still.

The next connection starts it again. On an M5 Max, the first request to a sleeping nginx took about 0.02 s with the
virtual machine up and 0.2 to 0.25 s with it asleep.

`dzc settings warm 5m` changes the 30 minutes (`off` and `always` work too). `dzc sleep` without a name puts the virtual
machine to sleep now. If containers are awake it asks first, and in a script it refuses. `dzc sleep --force` stops them:
**stops, not puts to sleep**, so their ports are closed until you start them.

Half a minute after there is nothing left to do, the engine's own process ends too, unless it holds a port for a sleeping
container. With everything asleep it takes some 10 to 30 MB.
