#!/bin/sh
# Builds guest-boot/out/Image, the kernel of the agent's own VM tests (vmtest): Linux 6.18.58 from kernel.org with
# mini.config + run.config + boundary.config of crates/doze-containers/assets/kernel (the engine's kernel adds
# engine.config: `cargo xtask containers-assets`), in a Debian container. A copy of ../erofs-boot/build-kernel.sh with one more fragment and its
# own output, so the kernel of the earlier proofs (vz/Image-run) stays as it was. About four minutes.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cfg="$here/../../../crates/doze-containers/assets/kernel"
mkdir -p "$here/out"
docker run --rm --name "doze-guest-kernel-$$" -v "$cfg:/cfg:ro" -v "$here/out:/out" debian:12 sh -c '
set -eu
apt-get -o Acquire::Retries=5 update -qq && apt-get -o Acquire::Retries=5 install -y -qq build-essential flex bison bc libssl-dev libelf-dev curl xz-utils python3 >/dev/null
mkdir -p /build && cd /build
curl -fsSL --http1.1 --retry 8 --retry-all-errors -C - -o linux.tar.xz https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.18.58.tar.xz && tar xJf linux.tar.xz
cd linux-6.18.58
cat /cfg/mini.config /cfg/run.config /cfg/boundary.config > /tmp/all.config
make -s ARCH=arm64 allnoconfig KCONFIG_ALLCONFIG=/tmp/all.config
for l in $(grep -E "^CONFIG_[A-Z0-9_]+=y" /tmp/all.config); do grep -qx "$l" .config || echo "NOT APPLIED: $l"; done
s=$(date +%s); make -s -j"$(nproc)" ARCH=arm64 Image
echo "build: $(( $(date +%s) - s )) s"; cp arch/arm64/boot/Image /out/Image; cp .config /out/config; ls -la /out/Image'
