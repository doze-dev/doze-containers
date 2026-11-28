# Our images, our kernel, our VM

The proof that the pieces built so far meet: `doze-oci` pulls an image and converts each layer to an EROFS image; a
7 MB kernel of ours (`kernel/mini.config` + `kernel/run.config`, Linux 6.18.58) boots under Virtualization.framework
with those images attached as read-only virtio disks; a 30-line init mounts them, stacks them with overlayfs under a
writable tmpfs, and runs the image's own program. No Docker, no containerd, no runc, no unpacking.

```
./build-kernel.sh                      # vz/Image-run, in a Debian container (about a minute of compiling)
./build-initramfs.sh                   # vz/initramfs-run.cpio: a static busybox and init.sh
xcrun swiftc -O -swift-version 5 boot.swift -o boot && codesign --force --sign - --entitlements ../vz/ent.plist boot
./run.sh postgres <dir of NN.erofs>    # the output of doze-oci's image_to_erofs example (see ../erofs-oracle)
```

Result on 2026-11-28 (Apple silicon, macOS 27), time from `VZVirtualMachine.start` to the program's last line:

| Image | Layers as disks | What ran | Time |
|---|---|---|---|
| `alpine:3.20` | 1 | `cat /etc/alpine-release; apk --version` | 171 ms |
| `node:22-slim` | 5 | `node -e` printing its version and its modules | 193 ms |
| `postgres:16` | 13 | `initdb`, start the server, `psql -c "select version(), 6*7"` (answer: 42) | 670 ms |

One run each: these are existence proofs, not benchmarks. Not shown here: namespaces and cgroups (the kernel has them
built in; nothing uses them yet), networking beyond loopback, volumes, a guest agent, or any of it on Linux or Windows.
