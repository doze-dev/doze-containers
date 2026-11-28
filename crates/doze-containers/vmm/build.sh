#!/bin/sh
# build.sh OUT_DIR: builds the VMM helper (doze-vmm) from vmm.swift and signs it with the virtualization
# entitlement (ad hoc; the product signs it with the developer identity, as the rest of Doze is).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=${1:?usage: build.sh OUT_DIR}
mkdir -p "$out"
if [ ! -x "$out/doze-vmm" ] || [ "$here/vmm.swift" -nt "$out/doze-vmm" ]; then
  xcrun swiftc -O -swift-version 5 "$here/vmm.swift" -o "$out/doze-vmm" 2>&1 | grep -E "error" && exit 1
  codesign --force --sign - --entitlements "$here/ent.plist" "$out/doze-vmm" 2>/dev/null
fi
ls -l "$out/doze-vmm"
