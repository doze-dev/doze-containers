#!/bin/sh
# Makes vz/initramfs-run.cpio: a static busybox and init.sh as /init (uncompressed: the kernel has no gzip).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
docker run --rm -v "$here:/src:ro" -v "$here/../vz:/out" alpine:3.20 sh -c '
set -eu; apk add -q busybox-static cpio >/dev/null
mkdir -p /i/bin /i/proc /i/sys /i/dev /i/l && cp /bin/busybox.static /i/bin/busybox && cp /src/init.sh /i/init && chmod +x /i/init
cd /i && find . | cpio -o -H newc 2>/dev/null > /out/initramfs-run.cpio && ls -la /out/initramfs-run.cpio'
