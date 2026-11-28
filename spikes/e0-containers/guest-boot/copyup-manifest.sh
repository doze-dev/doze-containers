# What is in the volume mounted at /v, one line an entry, in an order and a form that do not depend on who lists
# it: directories with mode and owner; everything else with mode, owner, size, link count and modification time;
# every symlink's target; every file's SHA-256. Run with busybox sh in alpine:3.20, under Docker for the
# reference and under doze-guest for the comparison (record-copyup.sh, examples/vmtest/volumes.rs).
cd /v
find . -type d -exec stat -c '%n|dir|%a|%u|%g' {} + | LC_ALL=C sort
find . ! -type d -exec stat -c '%n|%F|%a|%u|%g|%s|%h|%Y' {} + | LC_ALL=C sort
find . -type l -exec sh -c 'for l; do printf "%s -> %s\n" "$l" "$(readlink "$l")"; done' _ {} + | LC_ALL=C sort
find . -type f -exec sha256sum {} + | LC_ALL=C sort -k2
