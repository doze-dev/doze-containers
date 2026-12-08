# doze-containers for macOS (Apple silicon)

A Docker-compatible container engine that runs your images in a small VM, sleeps when nothing uses it, and wakes on
the first connection. This download is the engine and its command, `bin/dzc`.

| Path | What |
|---|---|
| `libexec/doze-containers/doze-containersd` | the daemon |
| `libexec/doze-containers/doze-vmm` | the VM helper (it alone carries the virtualization entitlement) |
| `libexec/doze-containers/Image` | the guest kernel (Linux, arm64) |
| `libexec/doze-containers/initramfs.cpio` | the agent that runs in the VM |
| `libexec/doze-containers/manifest.json` | the engine's version and commit, and each file's size and sha256 |
| `bin/dzc` | the command: `dzc` lists your containers, `dzc status` says what the engine is doing, `dzc top` is the live view, `dzc --help` the rest |

Keep the five files together: the daemon checks them against the manifest at each start and refuses a set that was
changed. `libexec/doze-containers/doze-containersd --version` says what it is.

Nothing starts the engine for you yet (starting it at login comes in a later release). Start it by hand, kept
running while idle (by itself it exits after 30 s with nothing to do), then use `dzc` and your own `docker`:

    libexec/doze-containers/doze-containersd --home ~/.doze --idle-exit-secs never &
    eval "$(bin/dzc shell-init)"
    docker run --rm hello-world
    bin/dzc

The programs are signed ad hoc and are not notarised. A browser marks a download as quarantined, and macOS then
refuses to run them; `curl` and Homebrew do not mark it.

You bring your own `docker` command; doze-containers ships none. Source, documentation and issues:
https://github.com/doze-dev/doze-containers

Docker is a trademark of Docker, Inc. doze-containers is not affiliated with or endorsed by Docker, Inc.
