#!/bin/sh
# Builds guest-boot/out/Image: Linux 6.18.58 from kernel.org with kernel/mini.config + kernel/run.config +
# boundary.config, in a Debian container. A copy of ../erofs-boot/build-kernel.sh with one more fragment and its
# own output, so the kernel of the earlier proofs (vz/Image-run) stays as it was. About four minutes.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$here/out"
docker run --rm --name "doze-guest-kernel-$$" -v "$here/../kernel:/cfg:ro" -v "$here/boundary.config:/cfg2/boundary.config:ro" -v "$here/out:/out" debian:12 sh -c '
set -eu
apt-get -o Acquire::Retries=5 update -qq && apt-get -o Acquire::Retries=5 install -y -qq build-essential flex bison bc libssl-dev libelf-dev curl xz-utils python3 >/dev/null
mkdir -p /build && cd /build
curl -fsSL --http1.1 --retry 8 --retry-all-errors -C - -o linux.tar.xz https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.18.58.tar.xz && tar xJf linux.tar.xz
cd linux-6.18.58
cat /cfg/mini.config /cfg/run.config /cfg2/boundary.config > /tmp/all.config
make -s ARCH=arm64 allnoconfig KCONFIG_ALLCONFIG=/tmp/all.config
for l in $(grep -E "^CONFIG_[A-Z0-9_]+=y" /tmp/all.config); do grep -qx "$l" .config || echo "NOT APPLIED: $l"; done
s=$(date +%s); make -s -j"$(nproc)" ARCH=arm64 Image
echo "build: $(( $(date +%s) - s )) s"; cp arch/arm64/boot/Image /out/Image; cp .config /out/config; ls -la /out/Image'
