#!/bin/sh
# doze-containers-pkg.sh TARBALL VERSION ARCH OUT: the `doze-containers` deb and rpm for ARCH (amd64 or arm64), made
# from the engine's Linux tarball (`cargo xtask containers-assets --linux`, doze-containers-linux-<arch>.tar.gz) by
# nfpm, into OUT. Run from anywhere; nfpm must be on the PATH. The release workflow's `linux-packages` job runs it.
#
# Checks before packaging: the tarball is for ARCH (its doze-containersd is an ELF of that machine), and each
# program's sha256 is the one its manifest names (the daemon checks only sizes at start; this is where the bytes are
# held to the build). The systemd units are rendered from the tarball's (the same files install.sh renders), for
# /usr/libexec/doze-containers and the group doze-containers.
#
# The product's command: a tarball that carries `doze-containers/bin/dzc` gets it packaged as /usr/bin/dzc; one that
# does not (every tarball today: the command is not built yet) gives the same package as before. The `dzc-test` at
# the tarball's top is the engine's test client and stays in /usr/libexec/doze-containers, off the PATH.
set -eu
[ $# -eq 4 ] || { echo "usage: $0 TARBALL VERSION ARCH OUT" >&2; exit 64; }
tarball=$1 version=$2 arch=$3 out=$4
repo=$(cd "$(dirname "$0")/../.." && pwd)
lib=/usr/libexec/doze-containers
group=doze-containers
case "$arch" in
  amd64) machine='x86-64' ;;
  arm64) machine='aarch64' ;;
  *) echo "$0: ARCH is amd64 or arm64, not $arch" >&2; exit 64 ;;
esac
echo "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || { echo "$0: VERSION is X.Y.Z, not $version" >&2; exit 64; }
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -xzf "$tarball" -C "$work"
set_dir=$work/doze-containers
stage=$work/stage
mkdir -p "$stage"

sha() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -c1-64; }
for f in doze-containersd doze-guest dzc-test; do
  [ -f "$set_dir/$f" ] || { echo "$0: $tarball has no doze-containers/$f" >&2; exit 1; }
  sum=$(sha "$set_dir/$f")
  # The manifest is one file per line: "name": {"bytes": N, "sha256": "..."} (xtask containers_manifest.rs).
  grep -q "\"$f\": {\"bytes\": [0-9]*, \"sha256\": \"$sum\"}" "$set_dir/manifest.json" ||
    { echo "$0: $f's sha256 is not the one its manifest names" >&2; exit 1; }
  cp "$set_dir/$f" "$stage/$f"
done
file "$stage/doze-containersd" | grep -q "ELF 64-bit.*$machine" ||
  { echo "$0: doze-containersd is not a $machine program: $(file -b "$stage/doze-containersd")" >&2; exit 1; }
cp "$set_dir/manifest.json" "$set_dir/VERSION" "$stage/"
sed -e "s#@LIB@#$lib#g" -e "s#@GROUP@#$group#g" "$set_dir/doze-containers.service" > "$stage/doze-containers.service"
sed -e "s#@GROUP@#$group#g" "$set_dir/doze-containers.socket" > "$stage/doze-containers.socket"
if grep -n '@[A-Z]*@' "$stage"/doze-containers.*; then echo "$0: a placeholder was left in the units" >&2; exit 1; fi

product=
if [ -f "$set_dir/bin/dzc" ]; then
  file "$set_dir/bin/dzc" | grep -q "ELF 64-bit.*$machine" ||
    { echo "$0: bin/dzc is not a $machine program: $(file -b "$set_dir/bin/dzc")" >&2; exit 1; }
  mkdir -p "$stage/bin"
  cp "$set_dir/bin/dzc" "$stage/bin/dzc"
  product=1
  echo "$0: the tarball carries bin/dzc: packaged as /usr/bin/dzc"
else
  echo "$0: no bin/dzc in the tarball: the package is the engine alone"
fi
sed -e "s#\${VERSION}#$version#g" -e "s#\${ARCH}#$arch#g" -e "s#\${STAGE}#$stage#g" \
  "$repo/packaging/linux/nfpm-doze-containers.yaml" |
  awk -v product="$product" -v stage="$stage" '
    /@PRODUCT_DZC@/ {
      if (product != "") {
        print "  - src: " stage "/bin/dzc"
        print "    dst: /usr/bin/dzc"
        print "    file_info:"
        print "      mode: 0755"
      }
      next
    }
    { print }' > "$work/nfpm.yaml"
cd "$repo"
for f in deb rpm; do nfpm package -f "$work/nfpm.yaml" -p "$f" -t "$out/"; done
