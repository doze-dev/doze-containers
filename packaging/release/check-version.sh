#!/bin/sh
# check-version.sh VERSION: a release's version is X.Y.Z and is the one this tree builds.
#
# The engine says its version in its hello, in `engine.status`, in `--version` and in its manifest, and all of them
# are compiled from `crates/doze-containers/Cargo.toml` (the agent's from `crates/doze-guest/Cargo.toml`,
# `dzc --version` from `crates/dzc/Cargo.toml`). A tag that names another version would publish files that call
# themselves something else, so the release workflow's first job runs this and stops there. Run from anywhere.
set -eu
[ $# -eq 1 ] || { echo "usage: $0 VERSION" >&2; exit 64; }
version=$1
repo=$(cd "$(dirname "$0")/../.." && pwd)
echo "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || { echo "$0: the version is X.Y.Z, not '$version'" >&2; exit 1; }
bad=0
for crate in doze-containers doze-guest dzc; do
  file=crates/$crate/Cargo.toml
  said=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$repo/$file" | head -1)
  if [ "$said" != "$version" ]; then
    echo "$0: this release is $version, but $file says version = \"$said\"" >&2
    bad=1
  fi
done
# What changed, in words for whoever uses it: the release workflow puts it at the top of the release's page.
if [ ! -s "$repo/packaging/release/notes/$version.md" ]; then
  echo "$0: packaging/release/notes/$version.md is missing: say there what changed since the last release" >&2
  bad=1
fi
if [ "$bad" = 1 ]; then
  cat >&2 <<FIX
fix: in a pull request, set version = "$version" in crates/doze-containers/Cargo.toml, crates/doze-guest/Cargo.toml and
     crates/dzc/Cargo.toml, write packaging/release/notes/$version.md,
     run \`cargo xtask gates\` (it rewrites Cargo.lock; commit that too), merge it, and tag the merge commit:
       git tag engine/v$version <the merge commit on main> && git push origin engine/v$version
FIX
  exit 1
fi
echo "version $version: the tree's"
