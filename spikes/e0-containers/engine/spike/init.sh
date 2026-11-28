#!/bin/busybox sh
# /init of the layer-delivery spike: a shell, the host's share at /host, and whatever /host/run.sh says.
/bin/busybox --install -s /bin
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev
mount -t virtiofs host /host || { echo "no virtiofs share"; poweroff -f; }
sh /host/run.sh > /host/result.txt 2>&1
sync
poweroff -f
