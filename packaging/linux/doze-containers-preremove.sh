#!/bin/sh
# doze-containers, about to be removed (Debian: remove or deconfigure; rpm: $1 = 0). An upgrade (Debian: upgrade or
# failed-upgrade; rpm: 1) changes nothing here: the postinstall of the new version decides.
# The engine is stopped (its containers end; images, volumes and stopped containers stay in /var/lib/doze-containers),
# the socket disabled, and what a stopped engine can leave behind on the host removed: an agent still running, the
# containers' cgroups, the bridges, the nftables table, the rules added to another program's forward chain, the run
# directory. The same cleanup as the tarball's uninstall.sh (crates/doze-containers/assets/linux), without removing
# files, which are the package manager's.
case "${1:-}" in
  remove | deconfigure | 0) ;;
  *) exit 0 ;;
esac
lib=/usr/libexec/doze-containers
run=/run/doze-containers

# A clean stop, through the engine itself, only when something of it runs: a connection to the socket would start
# a daemon just to stop it.
if pgrep -f 'doze-containers*[d]( |$)' >/dev/null 2>&1 || [ -f "$run/agent/agent.lock" ]; then
  DOZE_CONTAINERS_RUN=$run timeout 60 "$lib/dzc-test" engine stop --exit >/dev/null 2>&1 || true
fi
if command -v systemctl >/dev/null 2>&1; then
  systemctl disable doze-containers.socket >/dev/null 2>&1 || true
  [ -d /run/systemd/system ] && systemctl stop doze-containers.socket doze-containers.service 2>/dev/null
fi
pkill -f 'doze-containers*[d]( |$)' 2>/dev/null || true   # -f: whatever arguments follow; s*: an engine up to 0.1.10 is doze-containersd
if [ -f "$run/agent/agent.lock" ]; then
  pid=$(cat "$run/agent/agent.lock" 2>/dev/null || true)
  [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
fi
cg=/sys/fs/cgroup/doze-containers
[ -f "$cg/cgroup.kill" ] && { echo 1 > "$cg/cgroup.kill"; } 2>/dev/null || true
rmdir "$cg"/* "$cg" 2>/dev/null || true
if command -v iptables >/dev/null 2>&1; then
  for chain in DOCKER-USER FORWARD; do
    while iptables -w -D "$chain" -i dz+ -j ACCEPT 2>/dev/null; do :; done
    while iptables -w -D "$chain" -o dz+ -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT 2>/dev/null; do :; done
    while iptables -w -D "$chain" -o dz+ -m conntrack --ctstate DNAT -j ACCEPT 2>/dev/null; do :; done
  done
fi
if command -v nft >/dev/null 2>&1; then
  nft delete table inet doze_containers 2>/dev/null
  nft delete table ip doze_containers_ports 2>/dev/null   # published ports (doze-guest nft::PORTS_TABLE)
fi
for i in /sys/class/net/dzc0 /sys/class/net/dz-*; do
  [ -e "$i" ] && ip link delete "${i##*/}" 2>/dev/null
done
rm -rf "$run"
exit 0
