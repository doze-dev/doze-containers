#!/bin/sh
# Builds vz/Image-run (mini.config + run.config) from kernel.org in a Debian container. About four minutes.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
docker run --rm -v "$here/kernel:/cfg:ro" -v "$here/vz:/out" debian:12 sh -c '
set -eu
apt-get -o Acquire::Retries=5 update -qq && apt-get -o Acquire::Retries=5 install -y -qq build-essential flex bison bc libssl-dev libelf-dev curl xz-utils python3 >/dev/null
mkdir -p /build && cd /build
curl -fsSL --http1.1 --retry 8 --retry-all-errors -C - -o linux.tar.xz https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.18.58.tar.xz && tar xJf linux.tar.xz
cd linux-6.18.58
cat /cfg/mini.config /cfg/run.config > /tmp/run.all
make -s ARCH=arm64 allnoconfig KCONFIG_ALLCONFIG=/tmp/run.all
for l in $(grep -E "^CONFIG_[A-Z0-9_]+=y" /tmp/run.all); do grep -qx "$l" .config || echo "NOT APPLIED: $l"; done
s=$(date +%s); make -s -j"$(nproc)" ARCH=arm64 Image
echo "build: $(( $(date +%s) - s )) s"; cp arch/arm64/boot/Image /out/Image-run; cp .config /out/config-run; ls -la /out/Image-run'
