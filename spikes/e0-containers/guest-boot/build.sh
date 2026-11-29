#!/bin/sh
# Builds everything ring (c) boots: the agent (a static aarch64 musl binary, cross-linked from macOS with the
# rust-lld that ships in the toolchain), its initramfs, and the Swift harness. Output in ./out.
# Uses its own target directory, so it never waits on a build of the workspace.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
out="$here/out"; mkdir -p "$out"
export CARGO_TARGET_DIR="${DOZE_GUEST_TARGET:-$repo/target-guest}"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/rust-lld"
# Built for size: the agent is not on any hot path, and "z" is 877 kB where the workspace's default 3 is 1.1 MB.
# (The profile lives in the workspace's Cargo.toml; this overrides it for this build only.)
export CARGO_PROFILE_RELEASE_OPT_LEVEL=z
(cd "$repo" && cargo build -q -p doze-guest --release --target aarch64-unknown-linux-musl)
cp "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/doze-guest" "$out/doze-guest"
ls -l "$out/doze-guest"
python3 "$here/mkinitramfs.py" "$out/doze-guest" "$out/initramfs.cpio"
if [ ! -x "$out/boot" ] || [ "$here/boot.swift" -nt "$out/boot" ]; then
  xcrun swiftc -O -swift-version 5 "$here/boot.swift" -o "$out/boot"
  codesign --force --sign - --entitlements "$here/../vz/ent.plist" "$out/boot"
fi
# The host-side file watcher of `vmtest binds-watch` (FSEvents; what the engine will do itself).
if [ ! -x "$out/fswatch" ] || [ "$here/fswatch.swift" -nt "$out/fswatch" ]; then
  xcrun swiftc -O -swift-version 5 "$here/fswatch.swift" -o "$out/fswatch"
fi
