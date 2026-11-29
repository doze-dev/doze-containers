#!/bin/sh
# Builds out/doze-guest and out/initramfs.cpio: the agent as of the last commit (crates/doze-guest and the crates it
# needs), unpatched: the two changes LAYERS.md asked for are in the agent proper since 33bb48112. The copy is in out/agent-ws, a workspace of its own, so a
# half-edited agent in the real tree does not break a later engine run: build once, keep the binary.
# Nothing in crates/doze-containers' tests uses this.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
ws="$here/out/agent-ws"
rm -rf "$ws/crates"; mkdir -p "$ws/crates"
# From the last commit (DOZE_AGENT_REV, default HEAD), not the working tree: the agent's author works in the tree.
rev=${DOZE_AGENT_REV:-HEAD}
(cd "$repo" && git archive "$rev" crates/doze-guest crates/doze-containers-proto crates/doze-runspec crates/doze-oci crates/doze-fs) | tar -x -C "$ws"
(cd "$repo" && git rev-parse "$rev") > "$here/out/agent.rev"
(cd "$repo" && git show "$rev:Cargo.toml") > "$ws/Cargo.root.toml"
python3 - "$ws/Cargo.root.toml" "$ws/Cargo.toml" <<'PY'
import sys, re
src = open(sys.argv[1]).read()
keep = []
for name in ["workspace.package", "workspace.lints.rust", "workspace.lints.clippy"]:
    m = re.search(r"^\[" + re.escape(name) + r"\]\n(.*?)(?=^\[)", src, re.S | re.M)
    keep.append(f"[{name}]\n{m.group(1)}")
open(sys.argv[2], "w").write('[workspace]\nresolver = "3"\nmembers = ["crates/*"]\n\n' + "\n".join(keep) +
    '\n[profile.release]\nlto = "fat"\ncodegen-units = 1\nstrip = true\npanic = "abort"\nopt-level = "z"\n')
PY
(cd "$repo" && git show "$rev:Cargo.lock") > "$ws/Cargo.lock"
cp "$repo/clippy.toml" "$ws/" 2>/dev/null || true
export CARGO_TARGET_DIR="$here/out/agent-target"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/rust-lld"
(cd "$ws" && cargo build -q -p doze-guest --release --target aarch64-unknown-linux-musl --offline)
cp "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/doze-guest" "$here/out/doze-guest"
python3 "$here/../guest-boot/mkinitramfs.py" "$here/out/doze-guest" "$here/out/initramfs.cpio"
ls -l "$here/out/doze-guest"
