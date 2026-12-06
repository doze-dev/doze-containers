#!/bin/sh
# reinstall.sh [TARBALL] [INSTALL OPTIONS]: as root: stops the engine (containers end), installs the tarball again
# (systemd units included unless --no-systemd is passed on to install.sh) and leaves the data directory as it is.
# For iterating on a build.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
arch=$(uname -m)
tarball=$(ls -t "$here"/../../../target/containers-assets/*/doze-containers-linux-$arch.tar.gz 2>/dev/null | head -1)
# The first argument is the tarball unless it is an option; the rest go to install.sh.
if [ $# -gt 0 ] && [ "${1#-}" = "$1" ]; then tarball=$1; shift; fi
if [ -S /run/doze-containers/docker.sock ]; then
  DOZE_CONTAINERS_RUN=/run/doze-containers timeout 30 /usr/local/lib/doze-containers/dzc-test engine stop >/dev/null 2>&1 || true
fi
systemctl stop doze-containers.service doze-containers.socket 2>/dev/null || true
pkill -f 'doze-containers[d]( |$)' 2>/dev/null || true   # -f: the name is 16 bytes, the kernel keeps 15
if [ -f /run/doze-containers/agent/agent.lock ]; then kill "$(cat /run/doze-containers/agent/agent.lock)" 2>/dev/null || true; fi
sleep 0.5
rm -rf /tmp/dzc-pkg && mkdir -p /tmp/dzc-pkg && tar -C /tmp/dzc-pkg -xzf "$tarball"
log=$(/tmp/dzc-pkg/doze-containers/install.sh "$@" 2>&1) || { echo "$log" >&2; exit 1; }
cat /tmp/dzc-pkg/doze-containers/VERSION
