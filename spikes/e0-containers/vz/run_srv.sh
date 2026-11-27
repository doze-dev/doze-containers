#!/bin/sh
cd "$(dirname "$0")"
for v in valkey valkey-quiet; do
  echo "== initramfs: $v"
  ./vzharness ./Image ./initramfs-$v.cpio 2048 srv 0.2,25 5 2>&1 | grep --line-buffered -v "^task begin\|^making\|^config ok"
done
echo ALL_DONE
