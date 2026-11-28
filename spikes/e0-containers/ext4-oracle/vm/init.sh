#!/bin/busybox sh
# PID 1 of the proof on our own kernel: mounts /dev/vda (an image our crate formatted) as ext4, writes, reads back
# across a remount, removes, unmounts cleanly, and prints one line a check: GUEST-PASS or GUEST-FAIL.
/bin/busybox --install -s /bin
mount -t proc proc /proc; mount -t sysfs sysfs /sys; mount -t devtmpfs dev /dev
mkdir -p /mnt
ok() { echo "GUEST-PASS $*"; }
bad() { echo "GUEST-FAIL $*"; }
echo "GUEST-KERNEL $(uname -r)"
# As the guest agent does: the clock starts at 1970 here, and is raised to a real time before the mount; and the
# agent's mount options.
date -s @1795000000 >/dev/null
OPTS=discard,noinit_itable,resuid=65533,resgid=65533,nosuid,nodev
if mount -t ext4 -o $OPTS /dev/vda /mnt; then ok "mount -o $OPTS: $(grep ' /mnt ' /proc/mounts | cut -d' ' -f3,4)"; else bad "mount"; echo DOZE-DONE; sleep 5; fi
ls -d /mnt/lost+found >/dev/null && ok "lost+found is there, mode $(stat -c %a /mnt/lost+found)" || bad "lost+found"
i=0; while [ $i -lt 3000 ]; do d=/mnt/tree/$((i % 7))/$((i % 11))/$((i % 13)); mkdir -p $d; echo "file $i" > $d/f$i; i=$((i+1)); done
dd if=/dev/urandom of=/mnt/blob bs=1M count=64 2>/dev/null; sum=$(sha256sum < /mnt/blob)
ln /mnt/blob /mnt/hard; ln -s blob /mnt/sym
dd if=/dev/zero of=/mnt/holes bs=1 count=1 seek=1073741824 2>/dev/null
sync; umount /mnt && ok "wrote 3000 files in 1001 directories, 64 MiB of random bytes, a hard link, a symlink, a file with a hole; unmounted" || bad "first unmount"
mount -t ext4 -o $OPTS /dev/vda /mnt || bad "second mount"
n=$(find /mnt/tree -type f | wc -l); [ "$n" = 3000 ] && ok "3000 files after a remount" || bad "$n files after a remount"
[ "$(cat /mnt/tree/3/4/0/f2600)" = "file 2600" ] && ok "a file reads back" || bad "a file's content"
[ "$(sha256sum < /mnt/blob)" = "$sum" ] && [ "$(sha256sum < /mnt/sym)" = "$sum" ] && ok "the 64 MiB read back the same, by name and through the symlink" || bad "blob content"
[ "$(stat -c %h /mnt/hard)" = 2 ] && ok "the hard link counts 2" || bad "hard link count"
[ "$(du -k /mnt/holes | cut -f1)" -lt 64 ] && ok "the hole is a hole: 1 GiB apparent, $(du -k /mnt/holes | cut -f1) KiB used" || bad "hole filled"
rm -rf /mnt/tree/1 /mnt/tree/3 /mnt/tree/5 /mnt/blob
ok "df after removing half: $(df -k /mnt | tail -1 | tr -s ' ' | cut -d' ' -f2-4) (KiB total, used, free)"
sync; umount /mnt && ok "second unmount" || bad "second unmount"
dmesg | grep -E "EXT4-fs|JBD2" | sed 's/^/GUEST-DMESG /'
if dmesg | grep -E "EXT4-fs|JBD2" | grep -Eiq "error|warning|corrupt|invalid|bad "; then bad "the kernel complained"; else ok "the kernel log has no ext4 or jbd2 warning or error"; fi
echo DOZE-DONE
sleep 5
