#!/bin/sh
# purge-in-containers.sh DIR VERSION: purge-test.sh over a release's deb, rpm and tarball in DIR, each in a privileged
# container of its own that is removed after. The machine around them keeps its /var/lib and gets no engine; it needs docker
# (or DOCKER=podman) that may start a privileged container. engine-release.yml runs it on its Linux runners.
set -eu
[ $# -eq 2 ] || { echo "usage: $0 DIR VERSION" >&2; exit 64; }
dir=$(cd "$1" && pwd) version=$2 here=$(cd "$(dirname "$0")" && pwd)
docker=${DOCKER:-docker}
case $(uname -m) in
  x86_64) deb=amd64 rpm=x86_64 tar=x86_64 ;;
  aarch64 | arm64) deb=arm64 rpm=aarch64 tar=arm64 ;;
  *) echo "$0: no release for $(uname -m)" >&2; exit 1 ;;
esac
in_one() { # IMAGE COMMAND
  "$docker" run --rm --privileged -v "$dir:/dist:ro" -v "$here:/linux:ro" "$1" sh -euc "$2"
}
in_one ubuntu:24.04 "sh /linux/purge-test.sh deb /dist/doze-containers_${version}_$deb.deb"
in_one ubuntu:24.04 "mkdir /t; tar -xzf /dist/doze-containers-$version-linux-$tar.tar.gz -C /t; sh /linux/purge-test.sh script /t/*/"
in_one fedora:43 "sh /linux/purge-test.sh rpm /dist/doze-containers-$version-1.$rpm.rpm"
