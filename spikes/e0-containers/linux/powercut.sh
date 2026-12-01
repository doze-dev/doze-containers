#!/bin/bash
# powercut.sh VM [ROUNDS] [OUTDIR]: on the Mac, ROUNDS (default 5) power cuts of a Lima test VM in the middle of
# writes: a pull, a build, a container writing to its own layer and two volume writers, one of them acknowledging
# each record after `sync FILE` (its acks come back over ssh and are kept here). The VM is cut with
# `limactl stop -f` (the VM's process is killed: what the guest had not flushed is lost; what it flushed is in the
# disk image), started again (at most one start per 10 s), and powercut-vm.sh checks it (see there).
# Each round's acks and check are in OUTDIR (default ./powercut-out).
set -u
VM=${1:?VM}; ROUNDS=${2:-5}; OUT=${3:-./powercut-out}
here=$(cd "$(dirname "$0")" && pwd)
vm() { limactl shell "$VM" -- sudo bash "$here/powercut-vm.sh" "$@"; }
mkdir -p "$OUT"; fails=0
for r in $(seq "$ROUNDS"); do
  limactl list --format '{{.Status}}' "$VM" | grep -qx Running || { limactl start "$VM" >/dev/null 2>&1; sleep 10; }
  vm start >"$OUT/start.$r" 2>&1
  vm writer >"$OUT/acks.$r" 2>/dev/null &
  wpid=$!
  delay=$(( 3 + RANDOM % 8 ))
  sleep "$delay"
  acks=$(grep -c '^ack ' "$OUT/acks.$r")
  limactl stop -f "$VM" >/dev/null 2>&1
  wait "$wpid" 2>/dev/null
  sleep 10
  limactl start "$VM" >/dev/null 2>&1
  vm check <"$OUT/acks.$r" >"$OUT/check.$r" 2>&1; rc=$?
  [ $rc -eq 0 ] || fails=$((fails+1))
  echo "round $r: cut after ${delay} s, ${acks}+ acks held on the Mac; check $( [ $rc -eq 0 ] && echo PASS || echo FAIL )"
  sed 's/^/    /' "$OUT/check.$r"
  sleep 10
done
echo "rounds: $ROUNDS, failed: $fails"
exit $(( fails > 0 ))
