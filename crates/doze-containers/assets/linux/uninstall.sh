#!/bin/sh
# uninstall.sh [--prefix DIR] [--purge]: stops the engine (its containers end), removes the binaries and the units.
# --purge also removes /var/lib/doze-containers (images, volumes, containers' layers and logs).
set -eu
prefix=/usr/local; purge=0
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) prefix=$2; shift 2 ;;
    --purge) purge=1; shift ;;
    *) echo "uninstall.sh: unknown option $1" >&2; exit 64 ;;
  esac
done
[ "$(id -u)" = 0 ] || { echo "uninstall.sh: run as root" >&2; exit 1; }
lib="$prefix/lib/doze-containers"
# A clean stop through the engine, as the package's preremove does, only when something of it runs (a connection to
# the socket would start a daemon just to stop it). The test client finds the one socket under systemd (docker.sock)
# itself. An install from before it was renamed has it as $lib/dzc.
client="$lib/dzc-test"; [ -x "$client" ] || client="$lib/dzc"
if [ -x "$client" ] && { pgrep -f 'doze-containers*[d]( |$)' >/dev/null 2>&1 || [ -f /run/doze-containers/agent/agent.lock ]; }; then
  DOZE_CONTAINERS_RUN=/run/doze-containers timeout 60 "$client" engine stop --exit >/dev/null 2>&1 || true
fi
if [ -d /run/systemd/system ]; then
  systemctl disable --now doze-containers.socket doze-containers.service 2>/dev/null || true
  rm -f /etc/systemd/system/doze-containers.service /etc/systemd/system/doze-containers.socket
  systemctl daemon-reload
fi
pkill -f 'doze-containers*[d]( |$)' 2>/dev/null || true   # -f: whatever arguments follow; s*: an engine up to 0.1.10 is doze-containersd
if command -v semanage >/dev/null && semanage fcontext -l 2>/dev/null | grep -q "^$lib(/\.\*)?"; then
  semanage fcontext -d "$lib(/.*)?" 2>/dev/null || true
fi
# The agent, if a daemon left one with containers: shutting it down ends them and removes its bridges and table.
if [ -f /run/doze-containers/agent/agent.lock ]; then
  pid=$(cat /run/doze-containers/agent/agent.lock 2>/dev/null || true); [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
fi
[ -f /sys/fs/cgroup/doze-containers/cgroup.kill ] && echo 1 > /sys/fs/cgroup/doze-containers/cgroup.kill || true
rmdir /sys/fs/cgroup/doze-containers/* /sys/fs/cgroup/doze-containers 2>/dev/null || true
# The rules the engine added to another program's forward chain (Docker's DOCKER-USER, or FORWARD under ufw).
if command -v iptables >/dev/null; then
  for chain in DOCKER-USER FORWARD; do
    while iptables -w -D "$chain" -i dz+ -j ACCEPT 2>/dev/null; do :; done
    while iptables -w -D "$chain" -o dz+ -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT 2>/dev/null; do :; done
    while iptables -w -D "$chain" -o dz+ -m conntrack --ctstate DNAT -j ACCEPT 2>/dev/null; do :; done
  done
fi
command -v nft >/dev/null && nft delete table inet doze_containers 2>/dev/null || true
# The published ports' table (kernel translation of IPv4 ports), which the agent leaves if it was killed.
command -v nft >/dev/null && nft delete table ip doze_containers_ports 2>/dev/null || true
for i in $(ls /sys/class/net); do case "$i" in dzc0|dz-*) ip link delete "$i" 2>/dev/null || true;; esac; done
# The link an install from before the rename put on the PATH, if it is still that link.
if [ -L "$prefix/bin/dzc" ] && [ "$(readlink "$prefix/bin/dzc")" = "$lib/dzc" ]; then rm -f "$prefix/bin/dzc"; fi
# The product's command's link, if it is still this install's.
if [ -L "$prefix/bin/dzc" ] && [ "$(readlink "$prefix/bin/dzc")" = "$lib/bin/dzc" ]; then rm -f "$prefix/bin/dzc"; fi
rm -rf "$lib" /run/doze-containers
[ "$purge" = 1 ] && rm -rf /var/lib/doze-containers
echo "removed"
