#!/bin/sh
# mkassets.sh: puts everything the engine's VM needs into out/assets (what DOZE_CONTAINERS_ASSETS points at):
#   doze-vmm            the VMM helper, built and signed from crates/doze-containers/vmm
#   Image               our kernel (build-kernel.sh; Image-engine when it is built, else the spike's Image)
#   initramfs.cpio      the agent (build-agent.sh: a patched copy, see LAYERS.md)
#   data-template.img   an empty 64 GiB sparse ext4 data disk; the engine clones it for a new data directory.
#                       Made with real mke2fs in a container (../guest-boot/mkdata.sh) until doze-ext4 can.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
assets="$here/out/assets"; mkdir -p "$assets"
"$here/../../../crates/doze-containers/vmm/build.sh" "$assets"
[ -f "$here/out/initramfs.cpio" ] || "$here/build-agent.sh"
cp "$here/out/initramfs.cpio" "$assets/initramfs.cpio"
if [ -f "$here/out/Image-engine" ]; then cp "$here/out/Image-engine" "$assets/Image"; else cp "$here/out/Image" "$assets/Image"; fi
[ -f "$assets/data-template.img" ] || "$here/../guest-boot/mkdata.sh" "$assets/data-template.img" 64G
ls -l "$assets"
