#!/bin/bash
# diskfull-probe.sh: what the kernel does with ext4's reserved blocks under overlayfs, without the engine (ring b's
# `a_full_data_disk_is_the_containers_trouble_and_not_the_agents` on kernel 7.0). As root in a test VM.
# A 96 MiB ext4 image mounted as the agent mounts its data disk (resuid/resgid 65533: the reserve is for
# CAP_SYS_RESOURCE only), filled by a process without CAP_SYS_RESOURCE; then a write of a new file:
#   1. straight to the ext4, without the capability (the reserve must refuse it)
#   2. through an overlay mounted by root with every capability, by a writer without it (a container on our layer)
#   3. the same through an overlay mounted by a process that put CAP_SYS_RESOURCE down first
#   4. through the overlay of 2, by root with the capability
# Each prints written or refused, with the free blocks before and after. The disk is filled until a sync gives
# nothing back: ext4 returns, after the writeback, blocks it had held for a delayed allocation's metadata.
set -u
img=/var/tmp/dfp.img; m=/run/dfp
umount $m/merged2 $m/merged 2>/dev/null; umount $m 2>/dev/null; rm -f $img
truncate -s 96M $img && mkfs.ext4 -q -F $img && mkdir -p $m && mount -o loop,resuid=65533,resgid=65533 $img $m || exit 1
mkdir -p $m/lower $m/upper $m/work $m/merged $m/upper2 $m/work2 $m/merged2 && echo base > $m/lower/f
mount -t overlay overlay -o lowerdir=$m/lower,upperdir=$m/upper,workdir=$m/work $m/merged
setpriv --inh-caps=-sys_resource --bounding-set=-sys_resource -- \
  mount -t overlay overlay -o lowerdir=$m/lower,upperdir=$m/upper2,workdir=$m/work2 $m/merged2
nocap() { setpriv --inh-caps=-sys_resource --bounding-set=-sys_resource -- "$@"; }
free() { stat -f -c '%a avail / %f free blocks' $m; }
nocap dd if=/dev/zero of=$m/fill bs=1M 2>/dev/null
echo "dd stopped (no space): $(free); after sync: $(sync; free)"
# What the writeback gave back (ext4 reserves blocks for the metadata of delayed allocations and returns what it
# did not use once the data is written): filled again, in blocks, until a sync gives nothing back.
for i in 1 2 3 4 5 6 7 8; do
  [ "$(stat -f -c %a $m)" = 0 ] && break
  nocap dd if=/dev/zero of=$m/fill.$i bs=4k 2>/dev/null; sync
  echo "filled again ($i): $(free)"
done
try() { local label=$1; shift; local before; before=$(free)
  if "$@" 2>/dev/null; then r=written; else r=refused; fi; sync; echo "$label: $r ($before -> $(free))"; }
echo "kernel $(uname -r); full: $(free)"
try "1. ext4 directly, no CAP_SYS_RESOURCE" nocap sh -c "echo y > $m/direct"
try "2. overlay mounted with every capability, writer without" nocap sh -c "echo y > $m/merged/new"
try "3. overlay mounted without CAP_SYS_RESOURCE, writer without" nocap sh -c "echo y > $m/merged2/new"
try "4. overlay of 2, writer with CAP_SYS_RESOURCE" sh -c "echo y > $m/merged/new4"
umount $m/merged2 $m/merged; umount $m; rm -f $img
# What a fill leaves, by the size of its writes (buffered and direct): the room left to writers without the
# capability once `dd` is refused. 6.8 fills to 0 with any size; 7.0 (3 Dec) leaves up to 20 blocks with writes of
# 256 KiB and more, 4 with 64 KiB, 0 with 16 KiB: a buffered write is reserved in pieces of its folio's size
# (ext4's large folios, from 6.16) and refused when the rest is smaller. Direct writes of 1 MiB leave blocks on both
# kernels (19 on 7.0, 52 on 6.8): each is allocated whole.
truncate -s 96M $img && mkfs.ext4 -q -F $img && mount -o loop,resuid=65533,resgid=65533 $img $m || exit 1
for bs in 1M 256k 64k 16k 4k; do
  rm -f $m/f; sync; nocap dd if=/dev/zero of=$m/f bs=$bs 2>/dev/null; sync
  echo "buffered writes of $bs: $(stat -f -c %a $m) blocks left to writers without CAP_SYS_RESOURCE"
done
rm -f $m/f; sync; nocap dd if=/dev/zero of=$m/f bs=1M oflag=direct 2>/dev/null
echo "direct writes of 1M: $(stat -f -c %a $m) blocks left"
umount $m; rm -f $img
