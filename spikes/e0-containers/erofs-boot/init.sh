#!/bin/busybox sh
# PID 1 of the proof: mounts every virtio disk as an EROFS layer (vda lowest), stacks them with overlayfs under a
# writable tmpfs, and runs the image's own program from the result.
/bin/busybox --install -s /bin
mount -t proc proc /proc; mount -t sysfs sysfs /sys; mount -t devtmpfs dev /dev
ip link set lo up
lower=""; n=0
for d in /dev/vd?; do
  mkdir -p /l/$n
  mount -t erofs -o ro "$d" /l/$n || echo "MOUNT FAILED $d"
  lower="/l/$n${lower:+:$lower}"; n=$((n+1))
done
mkdir -p /rw /root; mount -t tmpfs tmpfs /rw; mkdir /rw/upper /rw/work
mount -t overlay overlay -o "lowerdir=$lower,upperdir=/rw/upper,workdir=/rw/work" /root || echo "OVERLAY FAILED"
mount -t proc proc /root/proc; mount -t devtmpfs dev /root/dev
mkdir -p /root/dev/shm; mount -t tmpfs shm /root/dev/shm; mount -t tmpfs -o mode=1777 tmp /root/tmp
echo "guest: $n layers mounted, kernel $(uname -r), up $(cut -d' ' -f1 /proc/uptime) s"
P=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
case "$(sed -n 's/.*doze_test=\([a-z]*\).*/\1/p' /proc/cmdline)" in
  postgres) chroot /root /bin/sh -c "export PATH=$P:/usr/lib/postgresql/16/bin; postgres --version && gosu postgres initdb -D /tmp/pg >/dev/null && gosu postgres pg_ctl -D /tmp/pg -w -l /tmp/log start >/dev/null && gosu postgres psql -P pager=off -Atc 'select version(), 6*7' ; ls -ld /var/lib/postgresql/data /var/run/postgresql" ;;
  node) chroot /root /bin/sh -c "export PATH=$P; node -e 'console.log(\"node\", process.version, process.arch, [1,2,3].map(x => x * 2), require(\"fs\").readdirSync(\"/usr/local/lib/node_modules\"))'" ;;
  alpine) chroot /root /bin/sh -c "export PATH=$P; cat /etc/alpine-release; apk --version; ls /bin | wc -l" ;;
esac
echo "guest: exit $? at $(cut -d' ' -f1 /proc/uptime) s"
echo DOZE-DONE
