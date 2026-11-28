#!/bin/sh
# Ring (b): runs doze-guest's tests on a real Linux kernel, as root, in a privileged container on the local Docker
# engine (Colima). The tests are cross-built here (static musl binaries, so the container needs no Rust), into
# the same target directory build.sh uses, which is mounted at the same path so that the tests find the agent's
# binary where cargo said it would be.
#
#   test-linux.sh                 every test: the unit tests again, on Linux, then tests/linux
#   test-linux.sh cycles          only tests whose name contains "cycles"
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
export CARGO_TARGET_DIR="${DOZE_GUEST_TARGET:-$repo/target-guest}"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/rust-lld"
tests=$(cd "$repo" && cargo test -q -p doze-guest --target aarch64-unknown-linux-musl --no-run --message-format=json \
  | python3 -c 'import json,sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m.get("profile", {}).get("test") and m.get("executable"):
        print(m["executable"])')
[ -n "$tests" ] || { echo "no test binaries were built" >&2; exit 1; }
name="doze-guest-test-$$"
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT INT TERM
docker run --rm --privileged --name "$name" -v "$CARGO_TARGET_DIR:$CARGO_TARGET_DIR:ro" \
  -e TESTS="$tests" -e FILTER="${1:-}" alpine:3 sh -euc '
# cgroup v2 lets a cgroup hand controllers to its children only if it holds no processes itself: move out of the way.
mkdir -p /sys/fs/cgroup/init
for pid in $(cat /sys/fs/cgroup/cgroup.procs); do echo "$pid" > /sys/fs/cgroup/init/cgroup.procs 2>/dev/null || true; done
# The root file system the containers run from: this container'"'"'s own, copied to a tmpfs (an overlay cannot
# be the lower layer of another on every kernel), with a user and two groups for the tests.
mkdir -p /run/doze-guest-test && mount -t tmpfs tmpfs /run/doze-guest-test
root=/run/doze-guest-test/rootfs; mkdir -p "$root"
for d in bin sbin lib usr etc; do cp -a "/$d" "$root/"; done
mkdir -p "$root/proc" "$root/sys" "$root/dev" "$root/tmp" "$root/home/app" "$root/root" "$root/run" "$root/mnt"
chmod 1777 "$root/tmp"
echo "app:x:1000:1000::/home/app:/bin/sh" >> "$root/etc/passwd"
echo "app:x:1000:" >> "$root/etc/group"; echo "extra:x:2000:app" >> "$root/etc/group"
rm -f "$root/etc/hosts" "$root/etc/hostname" "$root/etc/resolv.conf"
echo "kernel $(uname -r), $(nproc) CPUs"
status=0
for t in $TESTS; do
  echo "== $(basename "$t")"
  DOZE_GUEST_ROOTFS="$root" "$t" --include-ignored --test-threads=1 $FILTER || status=1
done
exit $status'
