#!/bin/sh
# The init (PID 1) of the experiment initramfs: an Alpine minirootfs plus this file as /init, and for the `srv` and `fresh` scenarios
# valkey-server, valkey-cli, libssl, libcrypto and libgcc copied from the valkey/valkey:9-alpine image into /usr/local/bin and /usr/lib.
# This is the "quiet" variant: nothing wakes the guest on a timer. The first harness runs added a background loop that printed a TICK
# line every 0.1 s, which kept the VM from ever being idle; do not add it back when measuring idle behaviour.
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
mkdir -p /dev/shm
mount -t tmpfs -o size=1800m tmpfs /dev/shm
ip link set lo up 2>/dev/null || ifconfig lo 127.0.0.1 up   # the bare VM has no network setup; valkey-cli needs loopback
exec </dev/console >/dev/console 2>&1
echo "READY $(cut -d' ' -f1 /proc/uptime)"
exec /bin/sh
