#!/bin/sh
# render.sh VERSION TARBALL OUT: the Homebrew formula for a release, OUT (doze-containers.rb), from
# doze-containers.rb.tmpl: the version, and the sha256 of TARBALL (doze-containers-<VERSION>-darwin-arm64.tar.gz as
# it will be published). The release workflow runs it and uploads OUT as a release asset. Nothing pushes it anywhere:
# there is no tap repository yet (docs/port/containers/PACKAGING.md §11, "Homebrew").
set -eu
[ $# -eq 3 ] || { echo "usage: $0 VERSION TARBALL OUT" >&2; exit 64; }
version=$1 tarball=$2 out=$3
here=$(cd "$(dirname "$0")" && pwd)
echo "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || { echo "$0: VERSION is X.Y.Z, not $version" >&2; exit 64; }
[ "$(basename "$tarball")" = "doze-containers-$version-darwin-arm64.tar.gz" ] ||
  { echo "$0: TARBALL is doze-containers-$version-darwin-arm64.tar.gz, not $(basename "$tarball")" >&2; exit 64; }
sum=$(if command -v sha256sum > /dev/null; then sha256sum "$tarball"; else shasum -a 256 "$tarball"; fi | cut -c1-64)
sed -e "s/__VERSION__/$version/g" -e "s/__SHA_DARWIN_ARM64__/$sum/g" "$here/doze-containers.rb.tmpl" > "$out"
if grep -n '__[A-Z0-9_]*__' "$out"; then echo "$0: a placeholder was left in $out" >&2; exit 1; fi
