#!/bin/sh
# measure.sh SCENARIO [LAYER.erofs]   one boot of the spike VM per scenario; prints what the guest measured.
# Scenarios: blk (the boot-time virtio-blk baseline), virtiofs, virtiofs-dio, loop, nbd, usb, pool.
# LAYER defaults to postgres:16's biggest layer as doze-oci converted it (347 MB).
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
out="$here/out"
scenario=$1
layer=${2:-${DOZE_LAYER:-$here/out/keep/pg-08.erofs}}
share="$out/share"; mkdir -p "$share/layers"
cp "$out/sp" "$share/sp"
[ -f "$share/layers/l.erofs" ] || cp -c "$layer" "$share/layers/l.erofs"
bytes=$(stat -f %z "$share/layers/l.erofs")
sectors=$((bytes / 512))
disks=""
case $scenario in
  blk)      disks="layer=$share/layers/l.erofs"; show='sp erofs /dev/vda /mnt' ;;
  virtiofs) show='sp erofs /host/layers/l.erofs /mnt' ;;
  virtiofs-dio) show='sp erofs /host/layers/l.erofs /mnt directio' ;;
  loop)     show='mount -t erofs -o loop,ro /host/layers/l.erofs /mnt' ;;
  nbd)      show="sp nbd 7001 /dev/nbd0 $bytes && sp erofs /dev/nbd0 /mnt" ;;
  usb)      show="sp ask 7000 'usb $share/layers/l.erofs'; until [ -b /dev/sda ]; do :; done; sp erofs /dev/sda /mnt" ;;
  pool)     [ -f "$out/pool.img" ] || mkfile -n 64g "$out/pool.img"; disks="pool=$out/pool.img"
            show="sp ask 7000 'pool $share/layers/l.erofs 1048576'; sp dm l0 /dev/vda 2048 $sectors >/dev/null && sp erofs /dev/mapper-l0 /mnt" ;;
  *) echo "unknown scenario"; exit 64 ;;
esac
cat > "$share/run.sh" <<RUN
export PATH=/host:/bin
mem() { awk '/^(MemAvailable|Cached|MemFree):/ {printf "%s%d MB ", \$1, \$2/1024}' /proc/meminfo; echo "host-footprint: \$((\$(sp ask 7000 fp) / 1048576)) MB"; }
echo "scenario $scenario kernel \$(uname -r)"
echo -n "before:   "; mem
t0=\$(sp now)
$show || { echo "FAILED to show the layer"; dmesg | tail -5; exit 1; }
t1=\$(sp now)
echo "visible+mounted in \$(( (t1 - t0) / 1000 )).\$(( (t1 - t0) % 1000 )) ms"
echo -n "cold "; sp walk /mnt
echo 3 > /proc/sys/vm/drop_caches
echo -n "cold "; sp catall /mnt
echo -n "after read: "; mem
echo -n "warm "; sp catall /mnt
echo -n "warm "; sp walk /mnt
echo 3 > /proc/sys/vm/drop_caches
echo -n "after drop: "; mem
echo -n "again "; sp catall /mnt
${EXTRA:-}
RUN
rm -f "$share/result.txt"
NBD_FILE="$share/layers/l.erofs" POOL="$out/pool.img" "$out/spike" "$out/Image" "$out/spike-initramfs.cpio" "${MEM:-1024}" "$share" $disks 2> "$out/console-$scenario.log" || echo "harness exit $?"
cat "$share/result.txt" 2>/dev/null || { echo "no result; console:"; tail -20 "$out/console-$scenario.log"; }
