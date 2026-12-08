#!/bin/sh
# darwin-tarball.sh SET VERSION OUT DZC: the macOS download, doze-containers-<VERSION>-darwin-arm64.tar.gz, in OUT.
#
# SET is a whole engine set as `cargo xtask containers-assets --only kernel,agent,helper,daemon` wrote it: the
# programs are signed already and the manifest names every byte, so this copies and never signs
# (docs/port/containers/PACKAGING.md §3). DZC is the product's command as `cargo xtask dzc` built and signed it; it
# is not in the set's manifest, which describes the engine alone. The layout is PACKAGING.md §11's:
#
#   doze-containers/LICENSE, NOTICE, README.md
#   doze-containers/libexec/doze-containers/{doze-containersd,doze-vmm,Image,initramfs.cpio,manifest.json}
#   doze-containers/bin/dzc
set -eu
[ $# -eq 4 ] || { echo "usage: $0 SET VERSION OUT DZC" >&2; exit 64; }
set_dir=$1 version=$2 out=$3 dzc=$4
repo=$(cd "$(dirname "$0")/../.." && pwd)
said=$("$dzc" --version) || { echo "$0: $dzc does not run" >&2; exit 1; }
[ "$said" = "dzc $version" ] || { echo "$0: $dzc says '$said', not 'dzc $version'" >&2; exit 1; }
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
top=$work/doze-containers
engine=$top/libexec/doze-containers
mkdir -p "$engine" "$top/bin"
for f in doze-containersd doze-vmm; do install -m 0755 "$set_dir/$f" "$engine/$f"; done
for f in Image initramfs.cpio manifest.json; do install -m 0644 "$set_dir/$f" "$engine/$f"; done
for f in LICENSE NOTICE; do install -m 0644 "$repo/$f" "$top/$f"; done
install -m 0644 "$repo/packaging/darwin/README.md" "$top/README.md"
install -m 0755 "$dzc" "$top/bin/dzc"
name=doze-containers-$version-darwin-arm64.tar.gz
# macOS's tar would store extended attributes as headers GNU tar warns about on every file (containers_assets.rs).
if [ "$(uname -s)" = Darwin ]; then
  COPYFILE_DISABLE=1 tar --no-mac-metadata --no-xattrs -C "$work" -czf "$out/$name" doze-containers
else
  tar -C "$work" -czf "$out/$name" doze-containers
fi
tar -tzvf "$out/$name"
