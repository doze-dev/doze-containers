#!/bin/sh
cd "$(dirname "$0")"
for p in none light heavy; do
  echo "== prewarm: $p (kernel mini)"
  PREWARM=$p ./vzharness ./Image-mini ./initramfs-valkey-quiet.cpio 2048 srv 25 6 2>&1 | grep --line-buffered -v "^task begin\|^making\|^config ok"
done
echo ALL_DONE
