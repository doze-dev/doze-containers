# How a running guest gets a new layer image

Virtualization.framework attaches virtio block devices only when a VM starts; images are pulled while it runs.
Measured 2026-11-29 on our kernel (Linux 6.18.58, `engine.config` on top of guest-boot's fragments), Apple
silicon, macOS 27.0, a 2-CPU 1024 MB guest. **The machine was shared with other builds (load average 7 to 10), so
every time is an upper bound and the spread between runs of the same thing is as large as the differences between
the ways.** Three runs each unless said.

The layer is `postgres:16`'s biggest (347,488,256 bytes as `doze-oci` converted it; 5,995 entries, 344 MB of file
content). "Cold" is after `echo 3 > /proc/sys/vm/drop_caches` in the guest; the host had the file in its own cache
every time (it had just been written, as a layer that was just pulled has).

Run it again: `build-kernel.sh`, then `spike/measure.sh blk|virtiofs|virtiofs-dio|loop|nbd|usb|pool`
(`spike/spike.swift` is the VM, `spike/sp.c` the guest's helper, `spike/init.sh` its `/init`).

## The table

| Way | New layer visible and mounted | Cold `cat` of every file | Cold `lstat` walk (5,995) | Guest page cache after the read | VM footprint before / after the read | Agent needs |
|---|---|---|---|---|---|---|
| **baseline**: virtio-blk attached at boot | not possible while running (0.7 to 2.3 ms to mount at boot) | 198, 377, 479 ms (1,656 / 870 / 684 MB/s) | 72 to 366 ms | 343 MB | 73 / 440 MB | nothing (`LayerSource::Device`) |
| (a) virtio-fs share, EROFS from the file | **0.7 to 1.7 ms** (the file is there as soon as the host renames it into the directory) | 268, 338, 523 ms (1,223 / 970 / 627 MB/s) | 57 to 135 ms | **674 MB: counted twice** (the virtio-fs file's pages and EROFS's own) | 66 / **750 MB** | the share mounted |
| **(a, chosen)** the same with the mount option `directio` | **0.8 to 1.6 ms** | 246, 254, 326 ms (1,333 / 1,291 / 1,006 MB/s) | 69 to 144 ms | 353 MB | 66 / **428 MB** | the share mounted; `directio` |
| (a') the same file through a loop device | 0.7 to 2.0 ms | 211, 344, 611 ms | 15 ms (one run) | 674 MB: twice | not taken | a loop device per layer |
| (b) NBD served by the host over vsock | **does not work**: `NBD_SET_SOCK` on an `AF_VSOCK` socket is refused, `block nbd0: Unsupported socket: should be TCP or UNIX.` | | | | | |
| (c) USB mass-storage hot-attach (`VZUSBMassStorageDevice` on XHCI; this macOS has it) | **1,381 to 1,388 ms** per device (enumeration) | 487, 516, 548 ms (673 / 635 / 598 MB/s) | 185 to 460 ms | 343 MB | 66 / 446 MB | finding which `/dev/sdX` is which layer |
| (d) one pool disk the host writes into, `dm-linear` over a range | 44, 44, 157 ms, of which the host's copy of the 347 MB into the pool is all but 3 ms | 208, 223, 372 ms (1,576 / 1,470 / 881 MB/s) | 70 to 92 ms | 343 MB | 71 / 441 MB | a device-mapper ioctl per layer; a new `LayerSource` kind |

Also measured for the chosen way (one run each):

- A file created in the share while the guest runs (written as `.tmp`, renamed): mounted 4.6 ms after the host's
  rename returned. No remount of the share, no notification.
- The 13 layers of `postgres:16`, each a new file: 13 mounts in 24.6 ms (1.9 ms each), the overlay over them 1.6 ms,
  an `lstat` walk of the stacked image (10,278 entries) 217 ms cold.
- The host removes a layer file that is mounted: the guest keeps reading it (the framework holds the file open),
  and its name is gone from the share. So garbage collection on the host cannot break a running container, and
  must still not remove a layer a stopped container will need.
- The guest gives nothing back: after `drop_caches` the guest shows 950 MB free and the VM's footprint stays where
  the read left it (428 to 446 MB, every way). This is not about layers; it is the warm-footprint gate's problem
  (PLAN 4.2) and is listed in the engine's NOTES.md.

## What each means when the engine restarts while containers run

The engine daemon may exit while the VM stays warm, so whatever serves layers must not live in the daemon.

- Baseline, (a), (c), (d): the device or share belongs to the VM's own process (the VMM helper, which outlives the
  daemon). Nothing happens to a running container.
- (b), had it worked, would have needed its server in the helper too; a server in the daemon would turn a daemon
  restart into I/O errors under every container.
- (a) only: a NEW layer needs nothing from the helper at all. The daemon writes a file into a directory. For (c)
  and (d) the helper needs an admin operation per layer (attach; write at an offset), and for (d) the daemon and
  the guest must agree on an allocation table that survives both.

## The choice: (a) with `directio`

A read-only virtio-fs share of the engine's directory of converted layers, each layer mounted by the agent as a
file-backed EROFS (`mount -t erofs -o directio FILE DIR`, Linux 6.12 and later; no loop device).

Why:

1. It is the only way where a new layer costs the running system nothing: no attach, no copy, no table. Visible
   in about a millisecond, against 44 ms and a second copy of the bytes for (d) and 1.4 s for (c).
2. Read speed is the same as the boot-time block device within this machine's noise (246 to 326 ms against 198
   to 479 ms for the 344 MB), and so is the stat walk.
3. With `directio` memory is the same as a block device: one copy in the guest. Without it, it is twice, which is
   why the option is part of the choice and not a tuning.
4. The VM boots with no layer disks. guest-boot measured 149 ms to `ready` with one layer disk and 310 ms with
   nineteen; the cold-wake gate (400 ms) is spent on the nineteen otherwise. A container's layers are mounted
   when it is prepared (1.9 ms each).
5. The engine's layer cache stays ordinary files in an ordinary directory: garbage collection is `unlink`, the
   disk usage is `stat`, and a power cut is what `doze-fs` already models.
6. The agent already has the kind (`LayerSource::File`); the protocol does not change.

Against it, and accepted:

- Every layer file is visible to the guest, so a privileged container (which is not a boundary: it can already
  read every disk) can read layers of images it does not run. The share is read-only.
- virtio-fs on Virtualization.framework has no DAX, so the guest's page cache holds what it reads (as with a
  block device).
- (d) read fastest in two of three runs. If layer read speed ever matters more than the rest, (d) is the one to
  come back to; it needs an allocator on the host and device-mapper in the guest, and its copy can be avoided by
  converting straight into the pool.

Not chosen: (c) is too slow to attach and (b) is refused by the kernel. NBD over TCP through the VM's NAT
interface, or a Unix-socket NBD with a relay process in the guest, would work and were not measured: both put a
copy and a server of ours on every block read.

## What the agent needs (the request to its author)

Two small things; `agent-virtiofs.patch` in this directory is both, against `crates/doze-guest` as of this
date, and `build-agent.sh` builds a patched copy for the engine's VM runs until they are in the agent proper.

1. **Mount the share at boot.** If a virtio-fs device with the tag `doze-layers` exists, mount it read-only
   (`nosuid,nodev`) at `/layers` in the agent's root, and say so with the feature `layers-share` in `ready`. The
   engine names a layer as `LayerSource::File { path: "/layers/<name>.erofs" }`.
2. **`directio` on a file-backed EROFS mount** (try with it; on `EINVAL` from a kernel without the option, mount
   without).

Kernel options this adds to the guest (`chosen.config`): `CONFIG_FUSE_FS`, `CONFIG_VIRTIO_FS`,
`CONFIG_EROFS_FS_BACKED_BY_FILE`. The kernel with only these is the one the engine boots
(`DOZE_ENGINE_CONFIG=chosen.config DOZE_ENGINE_IMAGE=Image-engine ./build-kernel.sh`).

## Not measured

- A quiet machine. Every number above.
- A host that does not have the layer in its cache (a cold host after a reboot).
- Many containers reading different layers at once; a layer larger than the guest's memory.
- `directio` on kernels between 6.12 and 6.18 (the option is newer than file-backed mounts).
- (d) with the converter writing straight into the pool.
- Layers with compression (`doze-oci` writes none).
