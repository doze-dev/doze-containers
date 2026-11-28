#!/bin/sh
# Builds engine/out/Image: the kernel of guest-boot (kernel/mini.config + kernel/run.config +
# guest-boot/boundary.config) plus engine.config, in a Debian container on the local Docker engine. A copy of
# ../guest-boot/build-kernel.sh with one more fragment and its own output. About four minutes.
# DOZE_ENGINE_CONFIG=file picks another fragment in place of engine.config (the spike's is engine.config; the one
# the engine ships with is chosen.config, which holds only what LAYERS.md chose).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
fragment=${DOZE_ENGINE_CONFIG:-$here/engine.config}
image=${DOZE_ENGINE_IMAGE:-Image}
mkdir -p "$here/out"
docker run --rm --name "doze-engine-kernel-$$" -v "$here/../kernel:/cfg:ro" -v "$here/../guest-boot/boundary.config:/cfg2/boundary.config:ro" -v "$fragment:/cfg3/engine.config:ro" -v "$here/out:/out" -e IMAGE="$image" debian:12 sh -c '
set -eu
apt-get -o Acquire::Retries=5 update -qq && apt-get -o Acquire::Retries=5 install -y -qq build-essential flex bison bc libssl-dev libelf-dev curl xz-utils python3 >/dev/null
mkdir -p /build && cd /build
curl -fsSL --http1.1 --retry 8 --retry-all-errors -C - -o linux.tar.xz https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.18.58.tar.xz && tar xJf linux.tar.xz
cd linux-6.18.58
cat /cfg/mini.config /cfg/run.config /cfg2/boundary.config /cfg3/engine.config > /tmp/all.config
make -s ARCH=arm64 allnoconfig KCONFIG_ALLCONFIG=/tmp/all.config
for l in $(grep -E "^CONFIG_[A-Z0-9_]+=y" /tmp/all.config); do grep -qx "$l" .config || echo "NOT APPLIED: $l"; done
s=$(date +%s); make -s -j"$(nproc)" ARCH=arm64 Image
echo "build: $(( $(date +%s) - s )) s"; cp arch/arm64/boot/Image /out/$IMAGE; cp .config /out/$IMAGE.config; ls -la /out/$IMAGE'
