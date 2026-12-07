# 0021. The data disk grows while the VM runs, and says when it is nearly full

Status: built for the go-live item "resources on demand" (owner, 7 Dec: "yes"; `briefs/containers-build.md`).

## Context

The VM's data disk (images' writable layers, volumes, the builder's cache) was a 64 GiB sparse file holding a
64 GiB ext4, made once and never larger. A disk that filled stayed full, and the agent's `disk` event (full, room
again) reached an engine that ignored it.

Virtualization.framework reads a disk image's size when the VM starts and has no call to change it for a running
VM. Linux grows a mounted ext4 within its device (`EXT4_IOC_RESIZE_FS`, what `resize2fs` does online). The disk's
file system has no reserved descriptor blocks (`doze-ext4`, no `resize_inode`), so the kernel turns on `meta_bg` at
the first grow that needs more descriptor blocks; the agent already accepts `meta_bg` (`ext4sb.rs`).

## Decision

- **The device is set before each boot** (`disksize::grow_file`, the daemon's `vmm.rs`): the file is made larger,
  never smaller, to twice what it holds on the Mac (at least 128 GiB), but no further than what it holds plus the
  Mac's free space less a twentieth of the volume (at least 16 GiB). A sparse file's size is a number in its inode:
  nothing is written. `--disk-max-gib N` caps it.
- **The file system grows inside it while the VM runs** (`doze-guest`'s `diskgrow`, `linux/diskwatch.rs`): when
  under an eighth of it is free for containers (at least 512 MiB, at most 8 GiB), by half again (at least 8 GiB),
  up to the device. One `ioctl`; the containers writing meanwhile do not notice. A grow the kernel refuses is not
  tried again in that boot.
- **No new loop.** The disk watch was already there (`statvfs`, asleep for as long as the fastest writer would need
  to reach the next mark: once a second at the most, every 15 to 30 s on a disk with room); it now also wakes for the
  grow mark and the nearly-full mark.
- **Two needs-you notices** from the agent's `disk` events: `disk-nearly-full` under a thirty-second free (at least
  256 MiB, at most 2 GiB), which is only reached when the disk could not grow, and `disk-full`. Each says the free
  and the size, with the hint: what to remove, or free space on the Mac (the disk grows into it at the next wake), or
  raise `--disk-max-gib`. Facts: `disk_bytes`, `free_bytes`, `mac_free_bytes`. Nearly full is sent as `full: false`
  with the level, which the engine reads against the same mark (a test holds the two marks equal); no field is added
  to the protocol, but the event is now sent at a third mark, which the protocol's doc ("between the two marks nothing
  is sent") should say when the SDK is next tagged.

## Consequences

- Measured on this Mac (8 Dec), a new disk of 2 GiB (`DOZE_CONTAINERS_NEW_DISK_MB`, for measuring): the device was
  made 128 GiB at the boot; a container writing 1.7 GiB into a volume at 774 MB/s saw the file system grow from 2 to
  10 GiB under it. With `--disk-max-gib 3`: it grew to 3 GiB, then at 182 MiB free `disk-nearly-full`, then at 0
  `disk-full`; removing the files took both back.
- The data disk's file shows the device's size in `ls` and Finder (128 GiB and more); what it holds on the Mac is what
  was written, less what the trims gave back.
- What is not done: the device does not grow while the VM runs (it cannot); a disk full of a long session waits for
  the next wake to grow further. The file system never shrinks. The Mac's own free space can still run out under a
  disk that grew into it while something else filled the Mac; the device is set again at each boot from what is free
  then.
- On a Linux host there is no device: the containers' data is a directory, and only the two notices apply.
