#!/bin/sh
# smoke.sh TARBALL VERSION COMMIT: the Homebrew formula, installed for real from the macOS tarball. FOR A CI RUNNER
# ONLY: it taps, installs and uninstalls with this machine's Homebrew. The release workflow runs it in `smoke-macos`.
#
# The formula is rendered as the release renders it, with one change: its url is this TARBALL as a file, since a dry
# run's release does not exist. Installed twice, from a tap made for the test and removed after:
# 1. from TARBALL as it is. Proves: the formula installs today, with no `dzc`; its own test passes; and the keg's
#    engine set is still its manifest's, byte for byte, with valid signatures (Homebrew rewrites programs that link
#    its own libraries; these link none, and this is where that is seen rather than assumed).
# 2. from a copy of TARBALL with a stand-in `bin/dzc` (a two-line script). Proves: the same formula, unchanged, puts
#    a `dzc` on the PATH the day a tarball carries one.
# What it does not prove: that a real `dzc` works, the published url, or a tap people can use (there is none yet).
set -eu
[ $# -eq 3 ] || { echo "usage: $0 TARBALL VERSION COMMIT" >&2; exit 64; }
tarball=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
version=$2 commit=$3
repo=$(cd "$(dirname "$0")/../.." && pwd)
fail() { echo "formula smoke: $*" >&2; exit 1; }
export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_CLEANUP=1 HOMEBREW_NO_ENV_HINTS=1 HOMEBREW_NO_ANALYTICS=1
tap=doze-dev/release-smoke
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

# The formula for `from`, a tarball of the release's name in some directory.
formula() {
  sh "$repo/packaging/homebrew/render.sh" "$version" "$1" "$work/doze-containers.rb"
  sed -e "s#^  url \".*\"\$#  url \"file://$1\"#" "$work/doze-containers.rb" > "$formulae/doze-containers.rb"
  grep -q "^  url \"file://$1\"\$" "$formulae/doze-containers.rb" || fail "the formula's url line was not found"
}

echo "== 1. the release's tarball: the engine alone"
formula "$tarball"
cat "$formulae/doze-containers.rb"
brew style "$formulae/doze-containers.rb"
brew install "$name"
brew test "$name"
keg=$(brew --prefix "$name")
engine=$keg/libexec/doze-containers
sh "$repo/packaging/release/verify-set.sh" darwin "$engine" "$version" "$commit"
for p in doze-containersd doze-vmm; do
  codesign --verify --strict "$engine/$p" || fail "$p in the keg does not pass codesign --verify --strict"
done
[ ! -e "$keg/bin/dzc" ] || fail "the keg has a bin/dzc the tarball did not carry"
brew uninstall "$name"

echo "== 2. the same tarball with a stand-in bin/dzc"
mkdir -p "$work/with/unpacked"
tar -xzf "$tarball" -C "$work/with/unpacked"
mkdir -p "$work/with/unpacked/doze-containers/bin"
printf '#!/bin/sh\necho "dzc stand-in"\n' > "$work/with/unpacked/doze-containers/bin/dzc"
chmod 0755 "$work/with/unpacked/doze-containers/bin/dzc"
with=$work/with/$(basename "$tarball")
COPYFILE_DISABLE=1 tar --no-mac-metadata --no-xattrs -C "$work/with/unpacked" -czf "$with" doze-containers
formula "$with"
brew install "$name"
brew test "$name"
linked=$(brew --prefix)/bin/dzc
[ -x "$linked" ] || fail "the formula did not link bin/dzc from a tarball that carries it"
[ "$("$linked")" = "dzc stand-in" ] || fail "the linked dzc is not the tarball's"
brew uninstall "$name"
echo "formula smoke: installs without dzc today (the keg's set unchanged), and links dzc when the tarball has it"
