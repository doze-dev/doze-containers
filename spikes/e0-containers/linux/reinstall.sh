#!/bin/sh
# reinstall.sh [TARBALL]: in a test VM, as root: stops the engine (containers end), installs the tarball again
# (systemd units included) and leaves the data directory as it is. For iterating on a build.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
arch=$(uname -m)
tarball=${1:-$here/out/doze-containers-linux-$arch.tar.gz}
if [ -S /run/doze-containers/docker.sock ]; then
  DOZE_CONTAINERS_RUN=/run/doze-containers timeout 30 /usr/local/bin/dzc engine stop >/dev/null 2>&1 || true
fi
systemctl stop doze-containers.service doze-containers.socket 2>/dev/null || true
pkill -x doze-containersd 2>/dev/null || true
if [ -f /run/doze-containers/agent/agent.lock ]; then kill "$(cat /run/doze-containers/agent/agent.lock)" 2>/dev/null || true; fi
sleep 0.5
rm -rf /tmp/dzc-pkg && mkdir -p /tmp/dzc-pkg && tar -C /tmp/dzc-pkg -xzf "$tarball"
/tmp/dzc-pkg/doze-containers/install.sh "$@" >/dev/null 2>&1 || /tmp/dzc-pkg/doze-containers/install.sh
cat /tmp/dzc-pkg/doze-containers/VERSION
