#!/bin/sh
# smoke.sh TARBALL VERSION COMMIT: the Homebrew formula, installed for real from the macOS tarball. It taps, installs
# and uninstalls with the `brew` on the PATH, so NEVER RUN IT WITH A PERSON'S OWN HOMEBREW: `just release-mac` gives it
# one cloned for the test (tools/release-mac/recipe.ts), and it refuses one with anything installed.
#
# The formula is rendered as the release renders it, with one change: its url is this TARBALL as a file, since a dry
# run's release does not exist. Installed from a tap made for the test and removed after. Proves: the formula passes
# `brew style` and installs; its own test passes (the daemon's and dzc's --version, the manifest); the keg's engine set
# is still its manifest's, byte for byte, with valid signatures (Homebrew rewrites programs that link its own
# libraries; these link none, and this is where that is seen rather than assumed); and `dzc` is linked onto Homebrew's
# PATH, still signed, and says this version.
# What it does not prove: the published url, or the tap (the release workflow's `tap` job proposes the formula there).
set -eu
[ $# -eq 3 ] || { echo "usage: $0 TARBALL VERSION COMMIT" >&2; exit 64; }
tarball=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
version=$2 commit=$3
repo=$(cd "$(dirname "$0")/../.." && pwd)
fail() { echo "formula smoke: $*" >&2; exit 1; }
export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_CLEANUP=1 HOMEBREW_NO_ENV_HINTS=1 HOMEBREW_NO_ANALYTICS=1
tap=doze-dev/release-smoke
[ -z "$(brew list --full-name 2> /dev/null)" ] || fail "$(brew --prefix) has packages in it: this is somebody's Homebrew, not one made for the test"
name=$tap/doze-containers
work=$(mktemp -d)
cleanup() {
  brew uninstall --force "$name" > /dev/null 2>&1 || true
  brew untap "$tap" > /dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
brew tap-new --no-git "$tap"
formulae=$(brew --repository "$tap")/Formula
mkdir -p "$formulae"

sh "$repo/packaging/homebrew/render.sh" "$version" "$tarball" "$work/doze-containers.rb"
sed -e "s#^  url \".*\"\$#  url \"file://$tarball\"#" "$work/doze-containers.rb" > "$formulae/doze-containers.rb"
grep -q "^  url \"file://$tarball\"\$" "$formulae/doze-containers.rb" || fail "the formula's url line was not found"
cat "$formulae/doze-containers.rb"
brew style "$formulae/doze-containers.rb"
brew install "$name"
brew test "$name"
keg=$(brew --prefix "$name")
engine=$keg/libexec/doze-containers
sh "$repo/packaging/release/verify-set.sh" darwin "$engine" "$version" "$commit"
for p in "$engine/doze-containersd" "$engine/doze-vmm" "$keg/bin/dzc"; do
  codesign --verify --strict "$p" || fail "$p in the keg does not pass codesign --verify --strict"
done
linked=$(brew --prefix)/bin/dzc
[ -x "$linked" ] || fail "the formula did not link bin/dzc"
[ "$("$linked" --version)" = "dzc $version" ] || fail "the linked dzc does not say 'dzc $version'"
brew uninstall "$name"
[ ! -e "$linked" ] || fail "brew uninstall left $linked"
echo "formula smoke: installs, its test passes, the keg's set is unchanged, and dzc $version is on Homebrew's PATH"
