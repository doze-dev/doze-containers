#!/bin/sh
cd "$(dirname "$0")"
for k in Image-mini Image-mem; do
  echo "== kernel: $k (quiet guest)"
  ./vzharness ./$k ./initramfs-valkey-quiet.cpio 2048 boot 3 2>&1 | grep --line-buffered -i "boot\|ready" | head -4
  ./vzharness ./$k ./initramfs-valkey-quiet.cpio 2048 srv 0.2,25 5 2>&1 | grep --line-buffered -v "^task begin\|^making\|^config ok"
done
echo ALL_DONE
