# doze-containers for macOS (Apple silicon)

A Docker-compatible container engine that runs your images in a small VM, sleeps when nothing uses it, and wakes on
the first connection. This download is the engine and its command, `bin/dzc`.

| Path | What |
|---|---|
| `libexec/doze-containers/doze-containerd` | the daemon |
| `libexec/doze-containers/doze-vmm` | the VM helper (it alone carries the virtualization entitlement) |
| `libexec/doze-containers/Image` | the guest kernel (Linux, arm64) |
| `libexec/doze-containers/initramfs.cpio` | the agent that runs in the VM |
| `libexec/doze-containers/manifest.json` | the engine's version and commit, and each file's size and sha256 |
| `bin/dzc` | the command: `dzc` lists your containers, `dzc status` says what the engine is doing, `dzc top` is the live view, `dzc --help` the rest |

Keep the five files together: the daemon checks them against the manifest at each start and refuses a set that was
changed. `libexec/doze-containers/doze-containerd --version` says what it is.

There is no install step: the first `dzc` copies the engine to `~/.doze/containers/engine/` and puts a per-user
launchd job in place (no password) that starts it on the first docker command and lets it sleep when idle, and says
`✓ set up for you`. (`dzc install` does the same by hand.) Then use `dzc` and your own `docker`:

    bin/dzc
    eval "$(bin/dzc shell-init)"
    docker run --rm hello-world
    bin/dzc

Containers can have names, so `http://web.containers.doze` and `db.containers.doze:5432` work without `-p`. That needs
your Mac password once, so it is asked for only when you run:

    bin/dzc install

It says what it adds (a small network helper, a rule for `.doze` lookups, a certificate made on your Mac) and waits for
your yes. macOS then asks in its own window whether to trust the certificate. Say no and containers are reached at
`localhost` and their published port; `dzc doctor` turns names on later, and mends them. If you have doze, names are
set up already and nothing changes.

`dzc install` from a newer download moves to the newer engine (when no container runs) and keeps the one before
(`dzc install --previous` goes back). `dzc uninstall` removes the job and the engine, and the
names too when nothing else on the Mac uses them; your images and volumes stay unless you ask.

The programs are signed with an Apple Developer ID and notarised by Apple. If a browser downloaded them, macOS asks Apple
about each the first time it runs, so be online for that.

You bring your own `docker` command; doze-containers ships none. Source, documentation and issues:
https://github.com/doze-dev/doze-containers

Docker is a trademark of Docker, Inc. doze-containers is not affiliated with or endorsed by Docker, Inc.
