# Known changes to an alpine root, for `docker diff` and the agent's `changes` to report alike. Run as the
# container's command by /bin/sh (busybox), as root.
set -e
mkdir -p /work/a/b
echo one > /work/a/b/one
echo two > /work/two
ln -s two /work/link
ln /work/two /work/hard
mkfifo /work/pipe
echo temp > /work/gone
rm /work/gone
echo more >> /etc/passwd
rm /etc/motd
rm -r /media/cdrom
chmod 700 /media/floppy
touch /media/usb
echo x > /srv/tmpfile
rm /srv/tmpfile
rm -r /var/spool
mkdir /var/spool
echo new > /var/spool/new
mv /etc/issue /etc/issue.moved
chown 5:5 /etc/shells
chmod 600 /etc/fstab
mkdir /home/newdir
touch /etc/group
