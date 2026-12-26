#!/bin/sh
# verify-mac.sh TARBALL VERSION COMMIT KERNEL: what a Linux runner can see for itself in the macOS tarball a maintainer's
# Mac built (engine-release.yml, `mac-files`), after tools/release-mac/check.ts has checked its signature and sha256:
# - it is the one folder doze-containers, with the release set's files and no other;
# - its engine set is its manifest's, within its size lines (verify-set.sh);
# - its kernel is KERNEL, the `Image` this run built itself, byte for byte. The kernel is the one macOS part GitHub
#   still builds.
# What it cannot see: that the programs were built from COMMIT, their signatures, or that they run. The Mac's checks
# say so (mac-build.json), under a maintainer's signature.
set -eu
[ $# -eq 4 ] || { echo "usage: $0 TARBALL VERSION COMMIT KERNEL" >&2; exit 64; }
tarball=$1 version=$2 commit=$3 kernel=$4
here=$(cd "$(dirname "$0")" && pwd)
fail() { echo "$0: $*" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
want="doze-containers/LICENSE
doze-containers/NOTICE
doze-containers/README.md
doze-containers/bin/dzc
doze-containers/libexec/doze-containers/Image
doze-containers/libexec/doze-containers/doze-containerd
doze-containers/libexec/doze-containers/doze-vmm
doze-containers/libexec/doze-containers/initramfs.cpio
doze-containers/libexec/doze-containers/manifest.json"
has=$(tar -tzf "$tarball" | grep -v '/$' | LC_ALL=C sort)
[ "$has" = "$want" ] || fail "the tarball's files are not the release set's:
$has"
tar -xzf "$tarball" -C "$work"
[ -z "$(find "$work" -type l)" ] || fail "the tarball holds a link"
engine=$work/doze-containers/libexec/doze-containers
sh "$here/verify-set.sh" darwin "$engine" "$version" "$commit"
[ -f "$kernel" ] || fail "no $kernel: this run's kernel is not here to compare with"
cmp "$engine/Image" "$kernel" || fail "its kernel is not the one this run built (wait for the run's \`kernel\` job, then on the Mac: just release-mac engine/v$version --rebuild --upload)"
echo "the kernel is this run's own"
