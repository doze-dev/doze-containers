#!/bin/sh
# smoke.sh TARBALL VERSION COMMIT: the macOS download, unpacked on this Mac and asked what it is. `just release-mac`
# runs it on the owner's Mac before anything is uploaded; a failure here stops the release.
#
# NO VM IS BOOTED AND NO CONTAINER RUNS, and nothing outside its own temporary folders is touched: the daemon has a home
# of its own, and dzc is told where that daemon is, so it sets no engine and no launchd job up. What this proves:
# - the tarball has PACKAGING.md §11's layout and nothing else;
# - its engine set is its manifest's (version, commit, clean, every size and sha256) and within its size lines
#   (packaging/release/verify-set.sh), after a trip through tar;
# - the three programs (doze-containersd, doze-vmm, bin/dzc) pass `codesign --verify --strict` with the hardened
#   runtime, and only doze-vmm carries an entitlement (virtualization);
# - `doze-containersd --version` runs and says VERSION;
# - the daemon starts from the unpacked set under a home of its own (its start check accepts the set), and answers
#   the Docker API's `_ping` and `/version` with VERSION. Neither wakes the VM;
# - `bin/dzc` is signed as the engine's programs are (hardened runtime, no entitlement), says `dzc VERSION`, and
#   against that daemon gives the list, `status` and `status -o json` (reads, which never wake the VM), in its own
#   name: no line names `doze containers`.
# What it does not prove: that the VM boots from these files, a pull, a run, sleep and wake, the idle exit, `dzc top`.
# Those are run on a real Mac (PACKAGING.md §6, "Stays manual").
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
libexec/doze-containers/manifest.json
bin/dzc"
has=$(cd "$top" && find . -type f | sed 's#^\./##' | LC_ALL=C sort)
[ "$has" = "$(echo "$want" | LC_ALL=C sort)" ] || fail "the tarball's files are not the release set's:
$has"
[ "$(ls "$work")" = doze-containers ] || fail "the tarball has more than the one folder doze-containers"
[ "$(stat -f %Lp "$top/bin/dzc")" = 755 ] || fail "bin/dzc is not 0755"

step "the set and its manifest"
sh "$repo/packaging/release/verify-set.sh" darwin "$engine" "$version" "$commit"

step "the signatures"
for p in libexec/doze-containers/doze-containersd libexec/doze-containers/doze-vmm bin/dzc; do
  codesign --verify --strict "$top/$p" || fail "$p does not pass codesign --verify --strict"
  codesign -dv "$top/$p" 2>&1 | grep -q 'flags=.*runtime' || fail "$p is not signed with the hardened runtime"
  codesign -dv "$top/$p" 2>&1 | grep -E '^(Identifier|CodeDirectory|Signature|TeamIdentifier)'
done
codesign -d --entitlements - --xml "$engine/doze-vmm" 2> /dev/null | grep -q 'com.apple.security.virtualization' ||
  fail "doze-vmm does not carry the virtualization entitlement"
for p in libexec/doze-containers/doze-containersd bin/dzc; do
  if codesign -d --entitlements - --xml "$top/$p" 2> /dev/null | grep -q '<key>'; then
    fail "$p carries an entitlement; only doze-vmm may"
  fi
done

step "--version"
said=$("$engine/doze-containersd" --version | head -1)
[ "$said" = "doze-containersd $version" ] || fail "--version says '$said', not 'doze-containersd $version'"
"$engine/doze-containersd" --version

step "the daemon answers (no VM)"
# A home of its own and short: the sockets' paths have a length limit.
base=${TMPDIR:-/tmp}
[ "${#base}" -le 60 ] || base=/tmp
home=$(mktemp -d "${base%/}/dzs.XXXXXX")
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

step "dzc, against that daemon (reads: none wakes the VM)"
dzc=$top/bin/dzc
said=$("$dzc" --version)
[ "$said" = "dzc $version" ] || fail "dzc --version says '$said', not 'dzc $version'"
# `dzc` alone is the list; `status` the engine; `-o json` the doze/v2 document a program reads. Each in dzc's own
# words: a line naming `doze containers` is the other front door's, said in the wrong place.
for args in "" "status" "-a" "status -o json"; do
  # shellcheck disable=SC2086 # the words are separate arguments
  DOZE_HOME=$home DOZE_CONTAINERS_RUN=$home/containers/run "$dzc" $args > "$work/dzc.out" 2>&1 || { cat "$work/dzc.out" >&2; fail "dzc $args failed"; }
  echo "\$ dzc $args"; cat "$work/dzc.out"
  if grep -q 'doze containers' "$work/dzc.out"; then fail "dzc $args names \`doze containers\`"; fi
done
grep -q '"doze/v2"' "$work/dzc.out" || fail "dzc status -o json is not a doze/v2 document"
kill "$pid"
wait "$pid" 2> /dev/null || true
pid=
cat "$work/daemon.log"
rm -rf "$home"
echo
echo "smoke: doze-containers $version for macOS is whole, signed, says what it is, and dzc reads its engine. No container ran here."
