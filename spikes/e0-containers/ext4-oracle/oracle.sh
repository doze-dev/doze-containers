#!/bin/bash
# oracle.sh [inside|vm|agent|all]: checks doze-ext4's images against real e2fsprogs and two real Linux kernels.
#
#   inside: in a privileged container on the Docker engine's kernel (inside/run.sh): e2fsck, a byte comparison with
#           mke2fs, mounts, a workload, a full disk, and the disk cut away mid-write two dozen times.
#   vm:     on our own kernel (guest-boot/out/Image) under Virtualization.framework, with the image as a read-write
#           virtio disk; then e2fsck on the host side.
#
#   agent:  the guest agent's own tests (vmtest clean-stop and volumes) on data disks made by our mkdisk.
#
# Needs a Docker engine that allows --privileged (Colima), the Rust target aarch64-unknown-linux-musl, and for `vm`
# an Apple silicon Mac with guest-boot/out/Image built. Prints a table and exits non-zero if any check failed.
set -euo pipefail
what=${1:-all}
here=$(cd "$(dirname "$0")" && pwd); repo=$(cd "$here/../../.." && pwd)
work="$here/work"; stage="$work/stage"; out="$work/out"
mkdir -p "$stage" "$out"; rm -f "$out"/*.txt
image=doze-ext4-oracle
docker image inspect $image >/dev/null 2>&1 || docker build -q -t $image "$here" >/dev/null

build() {
  ( cd "$repo"
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/rust-lld"
    cargo build -q --release -p doze-ext4 --example mkdisk --target aarch64-unknown-linux-musl
    cargo build -q --release -p doze-ext4 --example mkdisk )
  rm -rf "$stage"; mkdir -p "$stage"
  cp "$here"/inside/* "$stage/"; cp "$repo/target/aarch64-unknown-linux-musl/release/examples/mkdisk" "$stage/mkdisk"
}

inside() {
  # The images live in the container's own file system (the engine's disk), not on a mount from the host.
  docker run --rm --name "doze-ext4-oracle-$$" --privileged -v "$stage:/stage:ro" -v "$out:/out" $image bash /stage/run.sh
}

vm() {
  local kernel="$here/../guest-boot/out/Image" mkdisk="$repo/target/release/examples/mkdisk" disk="$work/vm.img"
  [ -f "$kernel" ] || { printf 'FAIL\tf our kernel\tboot\tno kernel at %s (run guest-boot/build-kernel.sh)\n' "$kernel" >> "$out/results.txt"; return; }
  if [ ! -x "$work/boot" ] || [ "$here/vm/boot.swift" -nt "$work/boot" ]; then
    xcrun swiftc -O -swift-version 5 "$here/vm/boot.swift" -o "$work/boot"
    codesign --force --sign - --entitlements "$here/../vz/ent.plist" "$work/boot"
  fi
  # The initramfs: a static busybox and vm/init.sh, uncompressed (the kernel has no gzip).
  docker run --rm --name "doze-ext4-initramfs-$$" -v "$here/vm:/src:ro" -v "$work:/out" alpine:3.20 sh -c '
    set -eu; apk add -q busybox-static cpio >/dev/null
    mkdir -p /i/bin /i/proc /i/sys /i/dev && cp /bin/busybox.static /i/bin/busybox && cp /src/init.sh /i/init && chmod +x /i/init
    cd /i && find . | cpio -o -H newc 2>/dev/null > /out/initramfs.cpio'
  rm -f "$disk"
  DOZE_EXT4_UUID=0f1e2d3c-4b5a-4978-8695-a4b3c2d1e0ff DOZE_EXT4_TIME=1700000000 "$mkdisk" "$disk" 8G doze-data > "$out/vm-mkdisk.txt"
  local before; before=$(du -k "$disk" | cut -f1)
  "$work/boot" "$kernel" "$work/initramfs.cpio" 1024 "" "$disk" > "$out/vm-console.txt" 2>&1 || true
  local guest; guest=$(sed -n 's/^GUEST-KERNEL //p' "$out/vm-console.txt" | tr -d '\r')
  grep -E "^GUEST-(PASS|FAIL)" "$out/vm-console.txt" | tr -d '\r' | while read -r verdict detail; do
    printf '%s\tf our kernel\tLinux %s\t%s\n' "${verdict#GUEST-}" "$guest" "$detail" >> "$out/results.txt"
  done
  grep -q DOZE-DONE "$out/vm-console.txt" || printf 'FAIL\tf our kernel\tboot\tthe guest did not finish: %s\n' "$(tail -2 "$out/vm-console.txt" | tr '\n' ' ')" >> "$out/results.txt"
  # And the image it left, checked from the host side by real e2fsck.
  if docker run --rm --name "doze-ext4-vmfsck-$$" -v "$work:/w:ro" $image e2fsck -fn /w/vm.img > "$out/vm-fsck.txt" 2>&1; then verdict=PASS; else verdict=FAIL; fi
  printf '%s\tf our kernel\tLinux %s\te2fsck -fn on the host side afterwards: %s (%s KiB on disk when made, %s KiB after)\n' \
    $verdict "$guest" "$(tail -1 "$out/vm-fsck.txt")" "$before" "$(du -k "$disk" | cut -f1)" >> "$out/results.txt"
  docker run --rm -v "$work:/w:ro" $image dumpe2fs -h /w/vm.img 2>/dev/null | grep -E "^(Journal features|Filesystem state|Last mount time|Mount count|Lifetime writes)" > "$out/vm-dumpe2fs.txt" || true
  rm -f "$disk"
}

# The guest agent's own acceptance tests (crates/doze-guest), with our mkdisk in place of the mke2fs their
# mkdata.sh runs: agent/docker stands in for `docker` on PATH for that one call. The agent reads the superblock,
# refuses what it does not know, and mounts with its own options on our kernel.
agent() {
  local guest="$here/../guest-boot" mkdisk="$repo/target/release/examples/mkdisk" disk="$work/agent.img" log="$out/agent-shim.txt"
  : > "$log"
  rm -f "$disk"; DOZE_EXT4_RESERVED=1 DOZE_EXT4_JOURNAL_BLOCKS=16384 "$mkdisk" "$disk" 64G doze-data > "$out/agent-mkdisk.txt"
  if "$guest/mkdata.sh" --fsck "$disk" > "$out/agent-fsck.txt" 2>&1; then verdict=PASS; else verdict=FAIL; fi
  printf '%s\tg agent\tmkdata.sh --fsck\ta 64 GiB image from mkdisk: %s\n' $verdict "$(tail -1 "$out/agent-fsck.txt")" >> "$out/results.txt"
  rm -f "$disk"
  for scenario in clean-stop volumes; do
    before=$(wc -l < "$log")
    if ( cd "$repo" && DOZE_EXT4_REAL_DOCKER="$(command -v docker)" DOZE_EXT4_MKDISK="$mkdisk" DOZE_EXT4_SHIM_LOG="$log" PATH="$here/agent:$PATH" \
         cargo run -q --release -p doze-guest --example vmtest -- $scenario ) > "$out/agent-$scenario.txt" 2>&1; then verdict=PASS; else verdict=FAIL; fi
    made=$(( ($(wc -l < "$log") - before) / 12 ))
    [ "$made" -ge 1 ] || verdict=FAIL   # the test must have run on an image of ours
    printf '%s\tg agent\tvmtest %s\t%s data disk(s) made by mkdisk; %s\n' $verdict $scenario "$made" "$(grep -i e2fsck "$out/agent-$scenario.txt" | tail -1 | cut -c1-200)" >> "$out/results.txt"
  done
}

build
case $what in
  inside) inside ;;
  vm) : > "$out/results.txt"; vm ;;
  agent) : > "$out/results.txt"; agent ;;
  all) inside; vm; agent ;;
  *) echo "usage: oracle.sh [inside|vm|agent|all]"; exit 64 ;;
esac

echo; echo "== results"; [ -f "$out/versions.txt" ] && cat "$out/versions.txt"
awk -F'\t' '{ n[$2 "\t" $1]++; if (!($2 in seen)) { seen[$2] = 1; order[++sections] = $2 } } $1 == "FAIL" { bad[++f] = $0 }
  END { for (i = 1; i <= sections; i++) { k = order[i]; printf "%-14s %4d passed %4d failed\n", k, n[k "\tPASS"], n[k "\tFAIL"] }
        for (i = 1; i <= f; i++) print bad[i]; exit f > 0 }' "$out/results.txt"
