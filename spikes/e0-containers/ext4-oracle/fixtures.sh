#!/bin/sh
# fixtures.sh: makes the golden files of crates/doze-ext4/tests/fixtures with real mke2fs (e2fsprogs from Alpine
# 3.20) in a container. Needs a Docker engine. The images are made in the container's own file system and only
# their non-zero blocks, or checksums of them, come out.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=$(cd "$here/../../../crates/doze-ext4/tests/fixtures" && pwd)
docker image inspect doze-ext4-oracle >/dev/null 2>&1 || docker build -q -t doze-ext4-oracle "$here" >/dev/null
docker run --rm --name "doze-ext4-fixtures-$$" -v "$here/fixtures.py:/fixtures.py:ro" -v "$out:/out" doze-ext4-oracle python3 /fixtures.py /out
ls -l "$out"
