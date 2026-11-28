#!/bin/bash
# The part of the oracle that runs inside a privileged container on a real Linux kernel, with real e2fsprogs.
# /stage holds this directory and mkdisk (ours, built for Linux); results go to /out/results.txt, one line a check:
#   PASS|FAIL <tab> section <tab> case <tab> detail
set -u
export E2FSPROGS_FAKE_TIME=1700000000 DM_DISABLE_UDEV=1
UUID=0f1e2d3c-4b5a-4978-8695-a4b3c2d1e0ff
W=/work; mkdir -p $W /mnt/ours /out; cd $W
: > /out/results.txt
for i in $(seq 0 63); do [ -e /dev/loop$i ] || mknod /dev/loop$i b 7 $i; done

result() { printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" | tee -a /out/results.txt; }
check() { # check <section> <case> <detail> <command...>: PASS if the command succeeds
  local section=$1 name=$2 detail=$3; shift 3
  if "$@" > $W/last.out 2>&1; then result PASS "$section" "$name" "$detail"; else result FAIL "$section" "$name" "$detail: $(tail -3 $W/last.out | tr '\n\t' '  ' | cut -c1-300)"; fi
}
# ours <file> <size> [inode ratio] [reserved %] [journal blocks] [time]: formats with our crate; sets SEED
ours() {
  local out
  out=$(DOZE_EXT4_UUID=$UUID DOZE_EXT4_TIME=${6:-1700000000} DOZE_EXT4_INODE_RATIO=${3:-8192} DOZE_EXT4_RESERVED=${4:-0} \
        DOZE_EXT4_JOURNAL_BLOCKS=${5:-} DOZE_EXT4_ROOT_UID=${ROOT_UID:-0} DOZE_EXT4_ROOT_GID=${ROOT_GID:-0} /stage/mkdisk "$1" "$2" doze-data) || { echo "mkdisk failed: $out"; return 1; }
  SEED=$(echo "$out" | sed -n 's/hash_seed=//p'); MICROS=$(echo "$out" | sed -n 's/format_micros=//p'); WRITTEN=$(echo "$out" | sed -n 's/bytes_written=//p')
}
# theirs <file> <size> <-E mode> [inode ratio] [reserved %] [journal blocks]: the same options given to real mke2fs
theirs() {
  local j=()
  [ -n "${6:-}" ] && j=(-J size=$(( $6 / 256 )))
  MKE2FS="mke2fs -q -F -t ext4 -b 4096 -I 256 -m ${5:-0} -i ${4:-8192} -e remount-ro -U $UUID -L doze-data -O ^resize_inode,^orphan_file,^metadata_csum_seed ${j[*]} -E $3,nodiscard,root_owner=${ROOT_UID:-0}:${ROOT_GID:-0},hash_seed=$SEED"
  $MKE2FS "$1" "$2" > /dev/null
}
fsck_clean() { e2fsck -fn "$1"; }   # exit status 0: no complaint of any kind
# A line of our own in the kernel log, never the same twice (the log outlives the container): what follows it is ours.
marker() { MARK="doze-ext4-oracle $(date +%s%N) $(cat /proc/sys/kernel/random/uuid)"; echo "$MARK" > /dev/kmsg; }
# kernel_quiet <device name>: no ext4 or jbd2 message about the device since the marker that is not a plain mount
kernel_log() { dmesg | sed -n "/$MARK/,\$p" | grep -E "(EXT4-fs|JBD2|jbd2).*\(?$1\b" ; }
kernel_quiet() { ! kernel_log "$1" | grep -Eiv "mounted filesystem|unmounting filesystem|recovery complete" | grep . ; }
loop_of() { LOOP=$(losetup -f --show "$1"); DEV=$(basename "$LOOP"); }

echo "== versions"
{ mke2fs -V 2>&1 | head -1; uname -srm; } | tee /out/versions.txt

# ---------------------------------------------------------------------------------------------------------------
echo "== (a) e2fsck -fn on our image and (b) our bytes against mke2fs's, for a table of sizes and options"
# size, bytes per inode, reserved %, journal blocks ("-": the default)
while read -r size ratio reserved journal; do
  [ -z "$size" ] && continue; [ "$journal" = - ] && journal=""
  name="$size i=$ratio m=$reserved j=${journal:-default}"
  rm -f ours.img ref.img
  ours ours.img "$size" "$ratio" "$reserved" "$journal" || { result FAIL fsck "$name" "mkdisk failed"; continue; }
  check "a fsck" "$name" "e2fsck -fn: clean" fsck_clean ours.img
  theirs ref.img "$size" assume_storage_prezeroed=1 "$ratio" "$reserved" "$journal"
  check "b bytes" "$name" "identical to mke2fs -E assume_storage_prezeroed=1" python3 /stage/sparsecmp.py ref.img ours.img
  if [ "$(stat -c %s ours.img)" -le $((1 << 41)) ]; then
    dumpe2fs ours.img > ours.dump 2>/dev/null; dumpe2fs ref.img > ref.dump 2>/dev/null
    check "b dumpe2fs" "$name" "dumpe2fs: $(wc -l < ours.dump) lines, no field differs" diff ref.dump ours.dump
  fi
done < /stage/cases.txt
rm -f ours.img ref.img ours.dump ref.dump

echo "== (b) against the lazy command: mke2fs -E lazy_itable_init=1,lazy_journal_init=1"
for size in 64M 1G 64G; do
  rm -f ours.img ref.img   # mke2fs does not empty a file that is there: what an earlier image left would stay
  ours ours.img $size; theirs ref.img $size lazy_itable_init=1,lazy_journal_init=1
  echo "$MKE2FS" > /out/mke2fs-lazy-command.txt
  check "b lazy" "$size" "differs only in each group's ITABLE_ZEROED flag and so its checksum" python3 /stage/sparsecmp.py ref.img ours.img gd.flags gd.checksum
  dumpe2fs ours.img 2>/dev/null | sed 's/ csum 0x[0-9a-f]*//; s/, ITABLE_ZEROED\]/]/; s/ \[ITABLE_ZEROED\]//' > ours.dump
  dumpe2fs ref.img 2>/dev/null | sed 's/ csum 0x[0-9a-f]*//' > ref.dump
  check "b lazy" "$size dumpe2fs" "dumpe2fs equal once ITABLE_ZEROED and the descriptor checksums are set aside" diff ref.dump ours.dump
done
rm -f ours.img ref.img; ours ours.img 64G; theirs ref.img 64G assume_storage_prezeroed=1; echo "$MKE2FS" > /out/mke2fs-command.txt
rm -f ours.img ref.img ours.dump ref.dump

ROOT_UID=100000 ROOT_GID=70000
ours ours.img 1G; theirs ref.img 1G assume_storage_prezeroed=1
check "b bytes" "1G root owned by 100000:70000" "identical to mke2fs -E root_owner=100000:70000" python3 /stage/sparsecmp.py ref.img ours.img
unset ROOT_UID ROOT_GID; rm -f ours.img ref.img

echo "== (a) where we differ from mke2fs on purpose, and what it cannot be asked for"
ours ours.img 1049600K 4096 && check "a fsck" "1049600K i=4096 (mke2fs would use 32560-block groups)" "e2fsck -fn: clean" fsck_clean ours.img
ours ours.img 1G 8192 0 "" 2500000000 && check "a fsck" "1G made in 2049" "e2fsck -fn: clean" fsck_clean ours.img
loop_of ours.img; mount -t ext4 $LOOP /mnt/ours
check "c mount" "1G made in 2049" "the root directory's time reads back as 2049" test "$(stat -c %Y /mnt/ours)" = 2500000000
umount /mnt/ours; losetup -d $LOOP; rm -f ours.img

# ---------------------------------------------------------------------------------------------------------------
echo "== (c) no lazy initialisation: a 64 GiB image mounted and left alone does not grow"
ours big.img 64G; before=$(du -k big.img | cut -f1)
result PASS "c sparse" "64G" "formatted in $MICROS us; $WRITTEN bytes written; $before KiB on disk"
marker; loop_of big.img; mount -t ext4 $LOOP /mnt/ours; sleep 20
sync; umount /mnt/ours; losetup -d $LOOP; after=$(du -k big.img | cut -f1)
check "c sparse" "64G" "mounted 20 s, unmounted: $before KiB -> $after KiB on disk (the kernel zeroed no inode table)" test $((after - before)) -lt 1024
check "c dmesg" "64G" "kernel log for $DEV: $(kernel_log $DEV | sed 's/^\[[^]]*\] //' | tr '\n' ' ' | cut -c1-160)" kernel_quiet $DEV
check "a fsck" "64G after a mount" "e2fsck -fn: clean" fsck_clean big.img
rm -f big.img

echo "== (c) the workload on Linux $(uname -r)"
ours work.img 8G; marker; loop_of work.img
check "c mount" "8G" "mount -t ext4" mount -t ext4 $LOOP /mnt/ours
check "c workload" "8G write" "50,000 small files in a deep tree, a 2 GiB file, hard links, symlinks, xattrs, a file with holes" python3 /stage/workload.py make /mnt/ours $W/state.json 50000
check "c workload" "8G read back" "$(python3 /stage/workload.py verify /mnt/ours $W/state.json | tail -1)" python3 /stage/workload.py verify /mnt/ours $W/state.json
check "c workload" "8G delete half" "every second file and link removed, then sync" sh -c "python3 /stage/workload.py delete /mnt/ours $W/state.json && sync"
check "c workload" "8G unmount" "umount" umount /mnt/ours
check "c dmesg" "8G" "kernel log for $DEV: $(kernel_log $DEV | sed 's/^\[[^]]*\] //' | tr '\n' ' ' | cut -c1-200)" kernel_quiet $DEV
losetup -d $LOOP
# The journal's own features are the kernel's to set: it does at the first transaction.
check "c journal" "8G" "the kernel turned on the journal's features: $(dumpe2fs -h work.img 2>/dev/null | sed -n 's/^Journal features: *//p')" sh -c "dumpe2fs -h work.img 2>/dev/null | grep -q 'Journal features:.*journal_64bit.*journal_checksum_v3'"
check "c fsck" "8G after the workload" "e2fsck -fn: $(e2fsck -fn work.img 2>&1 | tail -1)" fsck_clean work.img
marker; loop_of work.img; mount -t ext4 $LOOP /mnt/ours
check "c workload" "8G after a remount" "$(python3 /stage/workload.py verify /mnt/ours $W/state.json | tail -1)" python3 /stage/workload.py verify /mnt/ours $W/state.json
umount /mnt/ours; losetup -d $LOOP
check "c dmesg" "8G remount" "kernel log quiet" kernel_quiet $DEV
rm -f work.img

echo "== (c) as the guest agent mounts it: discard,noinit_itable,resuid=65533,resgid=65533, nosuid, nodev"
# What the agent's own disk is: 1% reserved, a 64 MiB journal. Files are made and removed, then e2fsck.
ours agent.img 8G 8192 1 16384; marker; loop_of agent.img
check "c agent" "8G mount" "mount -o discard,noinit_itable,resuid=65533,resgid=65533,nosuid,nodev" mount -t ext4 -o discard,noinit_itable,resuid=65533,resgid=65533,nosuid,nodev $LOOP /mnt/ours
mkdir -p /mnt/ours/containers /mnt/ours/volumes /mnt/ours/agent
for i in $(seq 1 2000); do echo "file $i" > /mnt/ours/containers/f$i; done
dd if=/dev/urandom of=/mnt/ours/volumes/blob bs=1M count=300 2>/dev/null; sync; grown=$(du -k agent.img | cut -f1)
rm -f /mnt/ours/containers/f*[02468] /mnt/ours/volumes/blob; sync; fstrim /mnt/ours 2>/dev/null
check "c agent" "8G write and remove" "2000 files and 300 MiB written, half the files and the 300 MiB removed" test "$(ls /mnt/ours/containers | wc -l)" = 1000
check "c agent" "8G reserve" "statfs: $(stat -f -c '%f free, %a available' /mnt/ours) blocks: the 1% is held back" test $(( $(stat -f -c %f /mnt/ours) - $(stat -f -c %a /mnt/ours) )) -ge 20000
umount /mnt/ours; losetup -d $LOOP
check "c agent" "8G discard" "the image gave the 300 MiB back to the host: $grown KiB on disk with it, $(du -k agent.img | cut -f1) KiB after" test $(du -k agent.img | cut -f1) -lt $((grown - 250000))
check "c agent" "8G dmesg" "kernel log quiet but for the mount" kernel_quiet $DEV
check "c agent" "8G fsck" "e2fsck -fn: $(e2fsck -fn agent.img 2>&1 | tail -1)" fsck_clean agent.img
rm -f agent.img

# ---------------------------------------------------------------------------------------------------------------
echo "== (e) filling it up"
ours full.img 256M; free0=$(dumpe2fs -h full.img 2>/dev/null | sed -n 's/^Free blocks: *//p')
marker; loop_of full.img; mount -t ext4 $LOOP /mnt/ours
dd if=/dev/zero of=/mnt/ours/fill bs=1M > dd.out 2>&1; grep -q "No space left" dd.out; nospace=$?
n=0; while head -c 3000 /dev/zero > /mnt/ours/small-$n 2>/dev/null; do n=$((n+1)); done
check "e enospc" "256M" "dd stopped with ENOSPC after $(stat -c %s /mnt/ours/fill) bytes, then $n more 3000-byte files fitted" test $nospace = 0
check "e enospc" "256M df" "statfs: $(stat -f -c '%b blocks, %f free, %a available' /mnt/ours)" test "$(stat -f -c %a /mnt/ours)" = 0
# What is still free is the kernel's own reserve (2% of the blocks, at most 4096): nobody can have it.
kept=$(cat /sys/fs/ext4/$DEV/reserved_clusters)
sync; umount /mnt/ours; losetup -d $LOOP
check "e fsck" "256M full" "e2fsck -fn: $(e2fsck -fn full.img 2>&1 | tail -1)" fsck_clean full.img
check "e counts" "256M full" "free blocks in the superblock: $(dumpe2fs -h full.img 2>/dev/null | sed -n 's/^Free blocks: *//p') of $free0 when made, all of them the kernel's reserve of $kept" test "$(dumpe2fs -h full.img 2>/dev/null | sed -n 's/^Free blocks: *//p')" = "$kept"
loop_of full.img; mount -t ext4 $LOOP /mnt/ours; rm -f /mnt/ours/fill /mnt/ours/small-*; sync; umount /mnt/ours; losetup -d $LOOP
free1=$(dumpe2fs -h full.img 2>/dev/null | sed -n 's/^Free blocks: *//p')
check "e counts" "256M emptied" "free blocks back to $free1 of $free0 (the root directory keeps the blocks it grew by)" test $((free0 - free1)) -lt 64
check "e fsck" "256M emptied" "e2fsck -fn: clean" fsck_clean full.img
check "e dmesg" "256M" "kernel log quiet but for the mounts" kernel_quiet $DEV
# inodes: 64 MiB at 4 MiB per inode is 16 inodes, 11 of them taken
ours full.img 64M 4194304; loop_of full.img; mount -t ext4 $LOOP /mnt/ours
n=0; while : > /mnt/ours/f$n 2>/dev/null; do n=$((n+1)); done
umount /mnt/ours; losetup -d $LOOP
check "e inodes" "64M with 16 inodes" "$n files could be made before ENOSPC (16 inodes less the 11 in use)" test $n = 5
check "e fsck" "64M out of inodes" "e2fsck -fn: clean" fsck_clean full.img
rm -f full.img

# ---------------------------------------------------------------------------------------------------------------
echo "== (d) the disk cut out from under the kernel in the middle of writes"
# The image is a loop device under a device-mapper target; the cut swaps the target for `error`, so that not one
# more write reaches the image: what the image file holds then is what a host crash at that instant leaves.
RANDOM=20261128; cuts=24; replayed=0
for cut in $(seq 1 $cuts); do
  if [ $((cut % 6)) = 1 ]; then rm -f crash.img crash.log; ours crash.img 2G; : > crash.log; fi
  marker; loop_of crash.img; sectors=$(blockdev --getsz $LOOP); dm=doze-ext4-crash-$$
  dmsetup create $dm --table "0 $sectors linear $LOOP 0"
  mount -t ext4 /dev/mapper/$dm /mnt/ours || { result FAIL "d crash" "cut $cut" "mount before the cut failed"; dmsetup remove $dm; losetup -d $LOOP; continue; }
  python3 /stage/crash_writer.py /mnt/ours $W/crash.log $cut > writer.out 2>&1 &
  writer=$!
  delay="$((RANDOM % 4)).$((RANDOM % 10))$((RANDOM % 10))"; sleep "$delay"
  dmsetup suspend --noflush --nolockfs $dm; dmsetup load $dm --table "0 $sectors error"; dmsetup resume $dm
  sleep 0.3; kill -9 $writer 2>/dev/null; wait $writer 2>/dev/null
  umount /mnt/ours 2>/dev/null || umount -l /mnt/ours
  dmsetup remove --retry $dm; losetup -d $LOOP
  needs=$(dumpe2fs -h crash.img 2>/dev/null | grep -c needs_recovery)
  # A copy of the image as the crash left it is what gets mounted: the journal is replayed there.
  cp --sparse=always crash.img copy.img
  marker; loop_of copy.img
  if mount -t ext4 $LOOP /mnt/ours; then
    recovered=$(kernel_log $DEV | grep -c "recovery complete"); replayed=$((replayed + recovered))
    lost=0; total=0
    while read -r name sum; do
      total=$((total+1)); [ "$(sha256sum < /mnt/ours/durable/$name 2>/dev/null | cut -d' ' -f1)" = "$sum" ] || lost=$((lost+1))
    done < crash.log
    umount /mnt/ours; losetup -d $LOOP
    e2fsck -fn copy.img > fsck.out 2>&1; rc=$?
    detail="cut after $delay s; journal needed recovery: $needs; replayed: $recovered; flushed files intact: $((total-lost))/$total; e2fsck -fn: $(tail -1 fsck.out)"
    if [ $rc = 0 ] && [ $lost = 0 ]; then result PASS "d crash" "cut $cut" "$detail"; else result FAIL "d crash" "cut $cut" "$detail"; fi
    mv copy.img crash.img   # the next cut goes on from the recovered image
  else
    losetup -d $LOOP; result FAIL "d crash" "cut $cut" "the image did not mount after the cut: $(dmesg | tail -3 | tr '\n' ' ')"
  fi
done
check "d crash" "all" "$replayed of $cuts mounts replayed a journal" test $replayed -ge 20
rm -f crash.img copy.img

echo "== done: $(grep -c ^PASS /out/results.txt) passed, $(grep -c ^FAIL /out/results.txt) failed"
