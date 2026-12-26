#!/bin/sh
# mkdata.sh IMAGE [SIZE]     makes a data disk image for the tests: a sparse file with an empty ext4 file system
# mkdata.sh --fsck IMAGE     checks one (e2fsck -fn: reads only, changes nothing)
#
# The agent never formats; the host does, with our own formatter: crates/doze-ext4 (its `mkdisk` example), a
# 64 MiB journal and 1% reserve, label doze-data. DOZE_MKDATA names another formatter to run in its place, as
#   $DOZE_MKDATA IMAGE SIZE
# and DOZE_MKDATA=mke2fs is the cross-check: real mke2fs from Alpine's e2fsprogs, in a container on the local
# Docker engine, with the feature list given in full (`none` first) so that what comes out does not depend on
# anyone's mke2fs.conf. The checker is always real e2fsck, in that container; the image must be somewhere the
# engine can see (under the home directory, with Colima). The choices: a journal, because nothing in the guest can
# run fsck; filetype, which overlayfs needs; 4096-byte blocks and 256-byte inodes, which the agent checks for.
set -eu
features=none,has_journal,ext_attr,dir_index,filetype,extent,64bit,flex_bg,sparse_super,large_file,huge_file,dir_nlink,extra_isize,metadata_csum
# Alpine with e2fsprogs, built once and kept as a local image, so that making a disk needs no network.
tools=doze-guest-e2fsprogs:local
if ! docker image inspect "$tools" >/dev/null 2>&1; then
  printf 'FROM alpine:3\nRUN apk add --no-cache e2fsprogs\n' | docker build -q -t "$tools" - >/dev/null
fi
if [ "$1" = "--fsck" ]; then
  image=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
  # The engine's VM caches what it has read of a shared file, and would check the image as it was when it was
  # made. A clone under a new name (free on APFS) is a file it has never seen.
  copy="$image.fsck-$$"
  cp -c "$image" "$copy" 2>/dev/null || cp "$image" "$copy"
  status=0
  docker run --rm --name "doze-guest-fsck-$$" -v "$(dirname "$image"):/w" "$tools" e2fsck -fn "/w/$(basename "$copy")" || status=$?
  rm -f "$copy"
  exit $status
fi
mkdir -p "$(dirname "$1")"
image=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
size=${2:-64G}
rm -f "$image"
report() {
  ls -l "$image" | awk '{print "apparent size: " $5 " bytes"}'
  du -k "$image" | awk '{print "allocated on the host: " $1 " kB"}'
}
case "${DOZE_MKDATA:-}" in
  "")
    repo=$(cd "$(dirname "$0")/../../.." && pwd)
    # A journal of 64 MiB, as on the real disk; an image too small to hold one gets the formatter's own choice.
    blocks=16384
    case "$size" in *M|*K) [ "${size%?}" -ge 512 ] 2>/dev/null && [ "${size#"${size%?}"}" = M ] || blocks= ;; esac
    (cd "$repo" && env DOZE_EXT4_RESERVED=1 ${blocks:+DOZE_EXT4_JOURNAL_BLOCKS=$blocks} \
      cargo run -q --release -p doze-ext4 --example mkdisk -- "$image" "$size" doze-data | grep -E '^(features|journal|blocks)' || true)
    echo "doze-ext4 (crates/doze-ext4, example mkdisk)"
    report; exit 0 ;;
  mke2fs) ;;
  *) $DOZE_MKDATA "$image" "$size"; report; exit 0 ;;
esac
docker run --rm --name "doze-guest-mkfs-$$" -v "$(dirname "$image"):/w" "$tools" sh -euc "
truncate -s $size /w/$(basename "$image")
mke2fs -q -t ext4 -L doze-data -b 4096 -I 256 -m 1 -J size=64 -O $features \
  -E lazy_itable_init=1,lazy_journal_init=1,nodiscard /w/$(basename "$image")
mke2fs -V 2>&1 | head -1"
report
