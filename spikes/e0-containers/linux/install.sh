#!/bin/sh
# install.sh [--prefix DIR] [--no-systemd] [--group NAME]: installs the engine from this directory.
#   binaries to PREFIX/lib/doze-containers (doze-containersd, doze-guest) and PREFIX/bin/dzc;
#   a group (doze-containers by default) whose members may use the sockets;
#   with systemd: doze-containers.socket (listens on /run/doze-containers/docker.sock, which speaks both the Docker
#   API and the engine's protocol) and doze-containers.service (started by the first connection; exits when idle,
#   running containers kept by the agent).
# Without systemd (WSL without it, containers): start it with `PREFIX/lib/doze-containers/doze-containersd`.
# Use it with:   DOCKER_HOST=unix:///run/doze-containers/docker.sock docker ...
set -eu
here=$(cd "$(dirname "$0")" && pwd)
prefix=/usr/local; systemd=1; group=doze-containers
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) prefix=$2; shift 2 ;;
    --no-systemd) systemd=0; shift ;;
    --group) group=$2; shift 2 ;;
    *) echo "install.sh: unknown option $1" >&2; exit 64 ;;
  esac
done
[ "$(id -u)" = 0 ] || { echo "install.sh: run as root" >&2; exit 1; }
lib="$prefix/lib/doze-containers"
mkdir -p "$lib" "$prefix/bin"
install -m 0755 "$here/doze-containersd" "$here/doze-guest" "$lib/"
install -m 0755 "$here/dzc" "$lib/"
ln -sf "$lib/dzc" "$prefix/bin/dzc"
getent group "$group" >/dev/null 2>&1 || groupadd --system "$group" 2>/dev/null || addgroup -S "$group"
if [ "$systemd" = 1 ] && [ -d /run/systemd/system ]; then
  sed -e "s#@LIB@#$lib#g" -e "s#@GROUP@#$group#g" "$here/doze-containers.service" > /etc/systemd/system/doze-containers.service
  sed -e "s#@GROUP@#$group#g" "$here/doze-containers.socket" > /etc/systemd/system/doze-containers.socket
  systemctl daemon-reload
  systemctl enable --now doze-containers.socket
  echo "installed; the engine starts on the first connection to /run/doze-containers/docker.sock"
else
  echo "installed to $lib; start the engine with: $lib/doze-containersd --socket-group $group &"
fi
echo "use it with: export DOCKER_HOST=unix:///run/doze-containers/docker.sock  (members of group $group, or root)"
