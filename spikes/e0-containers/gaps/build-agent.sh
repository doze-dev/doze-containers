#!/bin/sh
# build-agent.sh OUT_DIR: engine/build-agent.sh's build (same workspace, profile and initramfs), but from the WORKING
# TREE, into a workspace and target directory of this pass's own (gaps/work). Writes OUT_DIR/doze-guest and
# OUT_DIR/initramfs.cpio.
set -eu
gaps=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$gaps/../../.." && pwd)
out=${1:?usage: build-agent.sh OUT_DIR}
ws="$gaps/work/agent-ws"
rm -rf "$ws/crates"; mkdir -p "$ws/crates" "$out"
for c in doze-guest doze-containers-proto doze-runspec doze-oci doze-fs; do
  rsync -a --exclude target "$repo/crates/$c" "$ws/crates/"
done
python3 - "$repo/Cargo.toml" "$ws/Cargo.toml" <<'PY'
import sys, re
src = open(sys.argv[1]).read()
keep = []
for name in ["workspace.package", "workspace.lints.rust", "workspace.lints.clippy"]:
    m = re.search(r"^\[" + re.escape(name) + r"\]\n(.*?)(?=^\[)", src, re.S | re.M)
    keep.append(f"[{name}]\n{m.group(1)}")
open(sys.argv[2], "w").write('[workspace]\nresolver = "3"\nmembers = ["crates/*"]\n\n' + "\n".join(keep) +
    '\n[profile.release]\nlto = "fat"\ncodegen-units = 1\nstrip = true\npanic = "abort"\nopt-level = "z"\n')
PY
cp "$repo/Cargo.lock" "$ws/Cargo.lock"
cp "$repo/clippy.toml" "$ws/" 2>/dev/null || true
export CARGO_TARGET_DIR="$gaps/work/agent-target"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/rust-lld"
(cd "$ws" && nice -n 10 cargo build -j 4 -q -p doze-guest --release --target aarch64-unknown-linux-musl --offline)
cp "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/doze-guest" "$out/doze-guest"
python3 "$gaps/../guest-boot/mkinitramfs.py" "$out/doze-guest" "$out/initramfs.cpio"
ls -l "$out/doze-guest" "$out/initramfs.cpio"
