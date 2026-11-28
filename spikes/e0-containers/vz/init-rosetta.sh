#!/bin/sh
# Init for the `rosetta` scenario of vzharness: mounts the Rosetta share (virtio-fs tag "rosetta") and registers it with binfmt_misc.
# The registration string is passed with plain echo: the kernel parses the \x escapes itself, and busybox printf would turn them into raw bytes.
# Initramfs = Alpine minirootfs + this as /init + an x86_64 static busybox (Alpine `busybox-static` package) as /usr/local/bin/busybox-x86.
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
mkdir -p /mnt/rosetta
mount -t virtiofs rosetta /mnt/rosetta || echo "ROSETTA MOUNT FAILED"
mount -t binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc || echo "BINFMT MOUNT FAILED"
echo ':rosetta:M::\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x00\x3e\x00:\xff\xff\xff\xff\xff\xfe\xfe\x00\xff\xff\xff\xff\xff\xff\xff\xff\xfe\xff\xff\xff:/mnt/rosetta/rosetta:CF' > /proc/sys/fs/binfmt_misc/register || echo REGISTER-FAILED
ls /mnt/rosetta
exec </dev/console >/dev/console 2>&1
echo "READY $(cut -d' ' -f1 /proc/uptime)"
exec /bin/sh
