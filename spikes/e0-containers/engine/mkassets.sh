#!/bin/sh
# mkassets.sh: puts everything the engine's VM needs into out/assets (what DOZE_CONTAINERS_ASSETS points at):
#   doze-vmm            the VMM helper, built and signed from crates/doze-containers/vmm
#   Image               our kernel (build-kernel.sh; Image-engine when it is built, else the spike's Image)
#   initramfs.cpio      the agent (build-agent.sh: a patched copy, see LAYERS.md)
# The data disk is not an asset: the engine formats it itself with doze-ext4 the first time it is needed.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
assets="$here/out/assets"; mkdir -p "$assets"
"$here/../../../crates/doze-containers/vmm/build.sh" "$assets"
[ -f "$here/out/initramfs.cpio" ] || "$here/build-agent.sh"
cp "$here/out/initramfs.cpio" "$assets/initramfs.cpio"
if [ -f "$here/out/Image-engine" ]; then cp "$here/out/Image-engine" "$assets/Image"; else cp "$here/out/Image" "$assets/Image"; fi
ls -l "$assets"
