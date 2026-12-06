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
# Inside a Linux test VM (spikes/e0-containers/linux/README.md) the binaries are cross-built on the Mac first and
# named here: DOZE_GUEST_TESTS (the test executables, space-separated) and DOZE_GUEST_MKDISK; nothing is built.
if [ -n "${DOZE_GUEST_TESTS:-}" ]; then
  tests=$DOZE_GUEST_TESTS; mkdisk=$DOZE_GUEST_MKDISK
else
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/rust-lld"
tests=$(cd "$repo" && cargo test -q -p doze-guest --target aarch64-unknown-linux-musl --no-run --message-format=json \
  | python3 -c 'import json,sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m.get("profile", {}).get("test") and m.get("executable"):
        print(m["executable"])')
[ -n "$tests" ] || { echo "no test binaries were built" >&2; exit 1; }
# Our own formatter, built for the container: the data disks of the tests are made by it (DOZE_MKDATA=mke2fs
# makes them with real mke2fs instead, as a cross-check).
(cd "$repo" && cargo build -q --release -p doze-ext4 --example mkdisk --target aarch64-unknown-linux-musl)
mkdisk="$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/examples/mkdisk"
fi
name="doze-guest-test-$$"
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT INT TERM
# The network scenarios recorded from Docker (doze-runspec's oracle, copied into doze-guest), for the test that replays them.
golden="$repo/crates/doze-guest/tests/net-oracle/net-golden"
docker run --rm --privileged --name "$name" -v "$CARGO_TARGET_DIR:$CARGO_TARGET_DIR:ro" \
  -v "$golden:/net-golden:ro" -e DOZE_NET_GOLDEN=/net-golden -e DOZE_NET_ONLY="${DOZE_NET_ONLY:-}" \
  -v "$repo/crates/doze-guest/tests/cp-golden:/cp-golden:ro" -e DOZE_CP_GOLDEN=/cp-golden \
  -e TESTS="$tests" -e FILTER="${1:-}" -e MKDISK="$mkdisk" -e DOZE_MKDATA="${DOZE_MKDATA:-}" alpine:3 sh -euc '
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
# A data disk for the agents: an ext4 file system as the host would make it (the same mke2fs line as mkdata.sh),
# on a loop device, mounted as the agent mounts the real one. Every agent of a test gets a directory of it. A second,
# small one is for filling up.
for try in 1 2 3 4 5 6; do apk add -q e2fsprogs attr nftables iproute2 socat dnsmasq strace >/dev/null 2>&1 && break; sleep 5; done
apk add -q e2fsprogs attr nftables iproute2 socat dnsmasq strace >/dev/null
features=none,has_journal,ext_attr,dir_index,filetype,extent,64bit,flex_bg,sparse_super,large_file,huge_file,dir_nlink,extra_isize,metadata_csum
for disk in data:6G data-small:96M; do
  name=${disk%%:*}; size=${disk##*:}
  truncate -s "$size" "/var/tmp/$name.img"
  if [ "$DOZE_MKDATA" = mke2fs ]; then
    mke2fs -q -t ext4 -L doze-data -b 4096 -I 256 -m 1 -J size=16 -O "$features" -E lazy_itable_init=1,lazy_journal_init=1,nodiscard "/var/tmp/$name.img"
  else
    rm -f "/var/tmp/$name.img"
    DOZE_EXT4_RESERVED=1 DOZE_EXT4_JOURNAL_BLOCKS=4096 "$MKDISK" "/var/tmp/$name.img" "$size" doze-data >/dev/null
  fi
  mkdir -p "/run/doze-guest-$name"
  mount -o loop,discard,noinit_itable,resuid=65533,resgid=65533,nosuid,nodev "/var/tmp/$name.img" "/run/doze-guest-$name"
done
echo "kernel $(uname -r), $(nproc) CPUs, data disk: $(df -h /run/doze-guest-data | tail -1 | tr -s " ")"
status=0
for t in $TESTS; do
  echo "== $(basename "$t")"
  DOZE_GUEST_ROOTFS="$root" "$t" --include-ignored --test-threads=1 $FILTER || status=1
done
exit $status'
