#!/bin/sh
# verify-set.sh darwin|linux SET VERSION COMMIT: an engine set, held to its manifest and to its size lines.
#
# SET is the directory that holds `manifest.json` and the files it names: `libexec/doze-containers` of the macOS
# tarball, `doze-containers` of a Linux one. Checked, each with the reason it failed:
# - the manifest says engine VERSION, commit COMMIT (the full hash), `"dirty": false`, and a guest protocol;
# - every file the platform's set must have is there and named by the manifest (darwin: doze-containersd, doze-vmm,
#   Image, initramfs.cpio; linux: doze-containersd, doze-guest, dzc-test);
# - every file the manifest names has the size and the sha256 it says (the daemon compares only sizes at start);
# - darwin: every line of xtask/containers-asset-limits.txt has its file, within the line. (A Linux set has no lines
#   there: its daemon's is `cargo xtask weight doze-containers`, which CI holds.)
# The release workflow runs it on what it built and again, in the smoke jobs, on what it unpacked. Run from anywhere.
set -eu
[ $# -eq 4 ] || { echo "usage: $0 darwin|linux SET VERSION COMMIT" >&2; exit 64; }
platform=$1 set_dir=$2 version=$3 commit=$4
repo=$(cd "$(dirname "$0")/../.." && pwd)
manifest=$set_dir/manifest.json
case "$platform" in
  darwin) needed="doze-containersd doze-vmm Image initramfs.cpio" ;;
  linux) needed="doze-containersd doze-guest dzc-test" ;;
  *) echo "$0: the platform is darwin or linux, not $platform" >&2; exit 64 ;;
esac
fail() { echo "$0: $*" >&2; exit 1; }
[ -f "$manifest" ] || fail "no $manifest"
sha() { if command -v sha256sum > /dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -c1-64; }
size() { wc -c < "$1" | tr -d ' '; }

# The manifest is one value per line (xtask containers_manifest.rs): `  "key": value,`.
value() { sed -n "s/^  \"$1\": \(.*\),\$/\1/p" "$manifest"; }
[ "$(value engine)" = "\"$version\"" ] || fail "the manifest says engine $(value engine), not \"$version\""
[ "$(value commit)" = "\"$commit\"" ] || fail "the manifest says commit $(value commit), not \"$commit\""
[ "$(value dirty)" = false ] || fail "the manifest says dirty: $(value dirty) (a release is built from a clean tree)"
value guest_proto | grep -Eq '^[0-9]+$' || fail "the manifest names no guest protocol"
if [ "$platform" = darwin ]; then
  grep -q '^  "kernel": {"version": "[0-9.]*", "source_sha256": "[0-9a-f]\{64\}", "inputs_sha256": "[0-9a-f]\{64\}"},$' "$manifest" ||
    fail "the manifest does not name the kernel and its inputs"
fi

# Each file: `    "name": {"bytes": N, "sha256": "hex"}`.
listed=$(sed -n 's/^    "\([^"]*\)": {"bytes": \([0-9]*\), "sha256": "\([0-9a-f]\{64\}\)"},\{0,1\}$/\1 \2 \3/p' "$manifest")
[ -n "$listed" ] || fail "the manifest names no file"
for name in $needed; do
  echo "$listed" | grep -q "^$name " || fail "the manifest does not name $name"
done
echo "$listed" | while read -r name bytes sum; do
  [ -f "$set_dir/$name" ] || fail "$name is named by the manifest and is not in the set"
  [ "$(size "$set_dir/$name")" = "$bytes" ] || fail "$name is $(size "$set_dir/$name") B, the manifest says $bytes"
  [ "$(sha "$set_dir/$name")" = "$sum" ] || fail "$name's sha256 is not the manifest's"
  echo "  $name $bytes B, as the manifest says"
done

if [ "$platform" = darwin ]; then
  # `name max_bytes`, `#` starts a comment.
  sed -e 's/#.*//' "$repo/xtask/containers-asset-limits.txt" | while read -r name max; do
    [ -n "$name" ] || continue
    [ -f "$set_dir/$name" ] || fail "$name has a size line and is not in the set"
    bytes=$(size "$set_dir/$name")
    [ "$bytes" -le "$max" ] || fail "$name is $bytes B, over its line of $max B (xtask/containers-asset-limits.txt)"
    echo "  $name $bytes B, within its line of $max B"
  done
fi
echo "engine $version, commit $commit, clean, guest protocol $(value guest_proto): the set is its manifest's"
