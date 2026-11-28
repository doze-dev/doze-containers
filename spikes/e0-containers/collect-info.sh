#!/bin/sh
# Collects facts about this Linux (or macOS, or WSL) machine for the E0 report. Read-only: it changes nothing.
# usage: ./collect-info.sh LABEL     (writes results/machine-LABEL.txt and prints it)
# UNTESTED on Linux and WSL (written on macOS); fix what does not run and say so in the report.
label=${1:?usage: collect-info.sh LABEL}
mkdir -p results
out=results/machine-$label.txt
{
  echo "label: $label"; echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "uname: $(uname -a)"
  [ -r /etc/os-release ] && . /etc/os-release && echo "distro: $PRETTY_NAME"
  grep -qi microsoft /proc/version 2>/dev/null && echo "wsl: yes ($(cat /proc/version))"
  echo "arch: $(uname -m)"
  command -v lscpu >/dev/null && lscpu | grep -E "Model name|^CPU\(s\)|Thread|Core|Virtualization" | sed 's/^/cpu: /'
  [ -r /proc/meminfo ] && echo "mem: $(grep MemTotal /proc/meminfo)"
  echo "kvm: $( [ -e /dev/kvm ] && echo present || echo absent )"
  echo "cgroup fs: $(stat -fc %T /sys/fs/cgroup 2>/dev/null)   (cgroup2fs means cgroup v2)"
  echo "cgroup controllers delegated to the user: $(cat /sys/fs/cgroup/user.slice/user-$(id -u).slice/user@$(id -u).service/cgroup.controllers 2>/dev/null)"
  for k in user.max_user_namespaces kernel.unprivileged_userns_clone kernel.apparmor_restrict_unprivileged_userns kernel.unprivileged_bpf_disabled vm.max_map_count fs.inotify.max_user_watches; do
    v=$(sysctl -n $k 2>/dev/null); [ -n "$v" ] && echo "sysctl $k = $v"
  done
  echo "lsm: $(cat /sys/kernel/security/lsm 2>/dev/null)"
  command -v getenforce >/dev/null && echo "selinux: $(getenforce)"
  echo "subuid: $(grep "^$(id -un):" /etc/subuid 2>/dev/null)"
  command -v systemctl >/dev/null && echo "systemd: $(systemctl --version | head -1)"
  command -v docker >/dev/null && echo "docker: $(docker --version 2>&1)"
  command -v podman >/dev/null && echo "podman: $(podman --version 2>&1)"
  command -v python3 >/dev/null && echo "python3: $(python3 --version 2>&1)"
  echo "filesystem of $(pwd): $(df -T . 2>/dev/null | tail -1 | awk '{print $2}')"
  command -v lsblk >/dev/null && lsblk -d -o NAME,ROTA,SIZE,MODEL 2>/dev/null | sed 's/^/disk: /'
} 2>&1 | tee "$out"
echo "written to $out"
