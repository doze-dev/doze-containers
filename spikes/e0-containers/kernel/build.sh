#!/bin/sh
# runs inside a Debian arm64 container: builds Image-mini and Image-mem from kernel.org 6.18.58
set -eu
apt-get update -qq && apt-get install -y -qq build-essential flex bison bc libssl-dev libelf-dev curl xz-utils python3 >/dev/null
mkdir -p /build /out && cd /build
curl -fsSL https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.18.58.tar.xz | tar xJ
cd linux-6.18.58
for v in mini mem; do
  cfg=/tmp/$v.all; cp /cfg/mini.config $cfg; [ $v = mem ] && cat /cfg/mem.config >> $cfg
  make -s ARCH=arm64 mrproper
  make -s ARCH=arm64 allnoconfig KCONFIG_ALLCONFIG=$cfg
  for l in $(grep -E '^CONFIG_[A-Z0-9_]+=y' $cfg); do grep -qx "$l" .config || echo "NOT APPLIED: $l"; done
  s=$(date +%s); make -s -j"$(nproc)" ARCH=arm64 Image
  echo "$v build: $(( $(date +%s) - s )) s"; cp arch/arm64/boot/Image /out/Image-$v; cp .config /out/config-$v
  ls -la /out/Image-$v
done
