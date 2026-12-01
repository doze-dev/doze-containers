#!/bin/sh
# build.sh [aarch64|x86_64 ...]: static Linux builds of the engine (doze-containersd, dzc, doze-guest) and one
# tarball per architecture, out/doze-containers-linux-<arch>.tar.gz, with install.sh, uninstall.sh and a systemd
# unit. Cross-built on the Mac (or any host with rustup's musl targets): rust-lld links against Rust's own musl;
# the one C dependency (ring, under rustls) is compiled by clang as freestanding code (ring's
# RING_CORE_NOSTDLIBINC), so no musl C toolchain is needed. An LLVM `ar` is needed for ring's archive.
#
#   rustup target add aarch64-unknown-linux-musl x86_64-unknown-linux-musl
#   spikes/e0-containers/linux/build.sh              # both
#   DOZE_LINUX_TARGET_DIR=... CARGO_JOBS=8 build.sh x86_64
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
out="$here/out"
arches=${*:-aarch64 x86_64}
target_dir=${DOZE_LINUX_TARGET_DIR:-$repo/target-linux}
jobs=${CARGO_JOBS:-4}
host=$(rustc -vV | sed -n 's/host: //p')
lld="$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld"
clang=${CLANG:-$(command -v clang)}
ar=${LLVM_AR:-$(command -v llvm-ar || true)}
[ -n "$ar" ] || { echo "build.sh: an LLVM ar is needed (set LLVM_AR)" >&2; exit 1; }
mkdir -p "$out"
for arch in $arches; do
  triple="$arch-unknown-linux-musl"
  upper=$(echo "$triple" | tr 'a-z-' 'A-Z_'); lower=$(echo "$triple" | tr '-' '_')
  export "CARGO_TARGET_${upper}_LINKER=$lld" "CC_${lower}=$clang" "AR_${lower}=$ar" \
    "CFLAGS_${lower}=--target=$arch-unknown-linux-gnu -ffreestanding -DRING_CORE_NOSTDLIBINC=1"
  (cd "$repo" && nice -n 10 cargo build -q --release -j "$jobs" --target-dir "$target_dir" --target "$triple" \
     -p doze-containers --bin doze-containersd --bin dzc -p doze-guest --bin doze-guest)
  stage="$out/stage-$arch/doze-containers"
  rm -rf "$out/stage-$arch"; mkdir -p "$stage"
  for b in doze-containersd dzc doze-guest; do cp "$target_dir/$triple/release/$b" "$stage/"; done
  cp "$here/install.sh" "$here/uninstall.sh" "$here/doze-containers.service" "$here/doze-containers.socket" "$stage/"
  (cd "$repo" && git rev-parse --short HEAD; git status --porcelain crates | grep -q . && echo "plus uncommitted changes" || true) > "$stage/VERSION"
  COPYFILE_DISABLE=1 tar --no-xattrs -C "$out/stage-$arch" -czf "$out/doze-containers-linux-$arch.tar.gz" doze-containers
  rm -rf "$out/stage-$arch"
  ls -l "$out/doze-containers-linux-$arch.tar.gz"
done
