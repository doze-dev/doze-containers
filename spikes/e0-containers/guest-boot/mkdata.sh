#!/bin/sh
# mkdata.sh IMAGE [SIZE]     makes a data disk image for the tests: a sparse file with an empty ext4 file system
# mkdata.sh --fsck IMAGE     checks one (e2fsck -fn: reads only, changes nothing)
#
# The agent never formats; the host does. Until doze-ext4 (the formatter of our own) exists, this is real mke2fs,
# from Alpine's e2fsprogs, in a container on the local Docker engine. The image must be somewhere the engine can
# see (under the home directory, with Colima). The feature list is given in full (`none` first), so that what
# comes out does not depend on the mke2fs.conf of whoever runs it; crates/doze-guest/NOTES.md, "What the data
# disk must be", says why each choice is what it is.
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
docker run --rm --name "doze-guest-mkfs-$$" -v "$(dirname "$image"):/w" "$tools" sh -euc "
truncate -s $size /w/$(basename "$image")
mke2fs -q -t ext4 -L doze-data -b 4096 -I 256 -m 1 -J size=64 -O $features \
  -E lazy_itable_init=1,lazy_journal_init=1,nodiscard /w/$(basename "$image")
mke2fs -V 2>&1 | head -1"
ls -l "$image" | awk '{print "apparent size: " $5 " bytes"}'
du -k "$image" | awk '{print "allocated on the host: " $1 " kB"}'
