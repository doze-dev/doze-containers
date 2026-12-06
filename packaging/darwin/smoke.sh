#!/bin/sh
# smoke.sh TARBALL VERSION COMMIT: the macOS download, unpacked on this Mac and asked what it is. The release workflow
# runs it on a fresh runner before anything is published; a failure here stops the release.
#
# NO VM IS BOOTED AND NO CONTAINER RUNS. GitHub's macOS runners are VMs without nested virtualisation, so the engine's
# VM cannot start there. What this proves:
# - the tarball has PACKAGING.md §11's layout and nothing else;
# - its engine set is its manifest's (version, commit, clean, every size and sha256) and within its size lines
#   (packaging/release/verify-set.sh), after a trip through tar;
# - both programs pass `codesign --verify --strict` with the hardened runtime, and only doze-vmm carries the
#   virtualization entitlement;
# - `doze-containersd --version` runs and says VERSION;
# - the daemon starts from the unpacked set under a home of its own (its start check accepts the set), and answers
#   the Docker API's `_ping` and `/version` with VERSION. Neither wakes the VM.
# What it does not prove: that the VM boots from these files, a pull, a run, sleep and wake, the idle exit. Those
# are run on a real Mac (PACKAGING.md §6, "Stays manual").
set -eu
[ $# -eq 3 ] || { echo "usage: $0 TARBALL VERSION COMMIT" >&2; exit 64; }
tarball=$1 version=$2 commit=$3
repo=$(cd "$(dirname "$0")/../.." && pwd)
fail() { echo "smoke: $*" >&2; exit 1; }
work=$(mktemp -d)
pid=
cleanup() {
  [ -z "$pid" ] || kill "$pid" 2> /dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT
step() { echo; echo "== $*"; }

step "the layout"
tar -xzf "$tarball" -C "$work"
top=$work/doze-containers
engine=$top/libexec/doze-containers
want="LICENSE
NOTICE
README.md
libexec/doze-containers/Image
libexec/doze-containers/doze-containersd
libexec/doze-containers/doze-vmm
libexec/doze-containers/initramfs.cpio
libexec/doze-containers/manifest.json"
has=$(cd "$top" && find . -type f | sed 's#^\./##' | grep -v '^bin/dzc$' | LC_ALL=C sort)
[ "$has" = "$(echo "$want" | LC_ALL=C sort)" ] || fail "the tarball's files are not the release set's:
$has"
[ "$(ls "$work")" = doze-containers ] || fail "the tarball has more than the one folder doze-containers"
if [ -f "$top/bin/dzc" ]; then echo "bin/dzc is in this tarball"; else echo "no bin/dzc in this tarball (the product's command is not built yet)"; fi

step "the set and its manifest"
sh "$repo/packaging/release/verify-set.sh" darwin "$engine" "$version" "$commit"

step "the signatures"
for p in doze-containersd doze-vmm; do
  codesign --verify --strict "$engine/$p" || fail "$p does not pass codesign --verify --strict"
  codesign -dv "$engine/$p" 2>&1 | grep -q 'flags=.*runtime' || fail "$p is not signed with the hardened runtime"
  codesign -dv "$engine/$p" 2>&1 | grep -E '^(Identifier|CodeDirectory|Signature|TeamIdentifier)'
done
codesign -d --entitlements - --xml "$engine/doze-vmm" 2> /dev/null | grep -q 'com.apple.security.virtualization' ||
  fail "doze-vmm does not carry the virtualization entitlement"
if codesign -d --entitlements - --xml "$engine/doze-containersd" 2> /dev/null | grep -q '<key>'; then
  fail "doze-containersd carries an entitlement; only doze-vmm may"
fi

step "--version"
said=$("$engine/doze-containersd" --version | head -1)
[ "$said" = "doze-containersd $version" ] || fail "--version says '$said', not 'doze-containersd $version'"
"$engine/doze-containersd" --version

step "the daemon answers (no VM)"
# A home of its own and short: the sockets' paths have a length limit.
home=$(mktemp -d /tmp/dzc-smoke.XXXXXX)
sock=$home/containers/run/docker.sock
"$engine/doze-containersd" --home "$home" --log - --idle-exit-secs never > "$work/daemon.log" 2>&1 &
pid=$!
n=0
while [ ! -S "$sock" ]; do
  n=$((n + 1))
  if [ "$n" -gt 100 ] || ! kill -0 "$pid" 2> /dev/null; then cat "$work/daemon.log" >&2; rm -rf "$home"; fail "the daemon did not start"; fi
  sleep 0.1
done
ping=$(curl -fsS --max-time 20 --unix-socket "$sock" http://localhost/_ping) || { cat "$work/daemon.log" >&2; fail "_ping failed"; }
[ "$ping" = OK ] || fail "_ping said '$ping'"
answer=$(curl -fsS --max-time 20 --unix-socket "$sock" http://localhost/version) || { cat "$work/daemon.log" >&2; fail "/version failed"; }
echo "$answer"
echo "$answer" | grep -q "\"Version\": *\"29.0.0-doze.$version\"" || fail "the Docker API does not say version 29.0.0-doze.$version"
kill "$pid"
wait "$pid" 2> /dev/null || true
pid=
cat "$work/daemon.log"
rm -rf "$home"
echo
echo "smoke: doze-containers $version for macOS is whole, signed, and says what it is. No container ran here: this runner cannot boot the VM."
