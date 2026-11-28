#!/bin/sh
# record-copyup.sh OUTDIR: what real Docker puts in a new named volume, for three images and paths, as manifests
# (copyup-manifest.sh) that doze-guest's copy-up is then compared with, line for line.
#
#   postgres:16    /var/lib/postgresql/data      an empty directory with an owner and a mode of its own
#   node:22-slim   /usr/local/lib/node_modules   a few thousand files, with symlinks
#   alpine:3.20    /etc                          files, symlinks, and the three files Docker mounts over
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=$1; mkdir -p "$out"
record() {
  name=$1; image=$2; path=$3; volume="doze-guest-copyup-$name-$$"
  docker volume create "$volume" >/dev/null
  docker run --rm --name "doze-guest-copyup-fill-$$" --entrypoint true -v "$volume:$path" "$image"
  docker run --rm --name "doze-guest-copyup-list-$$" -v "$volume:/v:ro" alpine:3.20 sh -c "$(cat "$here/copyup-manifest.sh")" > "$out/$name.manifest"
  docker volume rm "$volume" >/dev/null
  echo "$name: $(wc -l < "$out/$name.manifest") lines"
}
record postgres postgres:16 /var/lib/postgresql/data
record node node:22-slim /usr/local/lib/node_modules
record alpine alpine:3.20 /etc
docker version --format 'recorded from Docker {{.Server.Version}}' > "$out/ENGINE"
cat "$out/ENGINE"
