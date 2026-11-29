# The tree every copy case starts from. Run as root by /bin/sh (busybox) inside the container, with one argument:
# the directory to build it in (/fx on a writable root, /vol/fx in a container whose root is read-only).
# Everything gets one fixed time, so that what is recorded does not depend on when it was made.
set -e
top=${1:-/fx}
rm -rf "$top"
mkdir -p "$top/dir/sub" "$top/empty"
# What the hostile cases try to reach from inside a scratch directory.
rm -rf "$top-outside"
mkdir -p "$top-outside"
printf 'outside\n' > "$top-outside/secret"
cd "$top"
printf 'hello\n' > file
printf 'inner\n' > dir/inner
printf 'deep\n' > dir/sub/deep
ln -s file link-file
ln -s dir link-dir
ln -s "$top/dir/inner" link-abs
ln -s /nowhere/at/all link-dangling
ln -s ../../../../../etc/passwd link-climb
ln dir/inner dir/hard
mkfifo dir/fifo
mknod dir/null c 1 3
chmod 4755 dir/sub/deep
chmod 750 dir/sub
chmod 1777 empty
chmod 600 dir/fifo
chown 1234:5678 dir/inner
chown -h 42:43 link-file
# One directory for each case that writes: a file, a directory with a file in it, a link to each.
for n in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
  mkdir -p "p$n/adir"
  printf 'old\n' > "p$n/afile"
  printf 'keep\n' > "p$n/adir/keep"
  ln -s afile "p$n/alink"
  ln -s adir "p$n/dlink"
done
find "$top" "$top-outside" -exec touch -h -d '2001-02-03 04:05:06' {} +
# What a container's own mounts hold, when it has them.
if [ -d /vol ] && [ "$top" = /fx ]; then
  printf 'in the volume\n' > /vol/seed
  mkdir -p /vol/vdir
  touch -d '2001-02-03 04:05:06' /vol/seed /vol/vdir /vol
fi
if [ -d /tmpfs ]; then
  printf 'in the tmpfs\n' > /tmpfs/in-tmpfs
fi
