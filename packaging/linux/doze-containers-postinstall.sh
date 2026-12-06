#!/bin/sh
# doze-containers, installed or upgraded (Debian: configure, or abort-*; rpm: $1 = 1 install, 2 or more upgrade).
# - the group doze-containers, from /usr/lib/sysusers.d (or groupadd where systemd-sysusers is missing);
# - SELinux: the programs' label from the policy (bin_t under /usr/libexec), in case the package manager did not set it;
# - install: doze-containers.socket enabled and listening. Nothing else starts: the first connection starts the daemon.
# - upgrade: the socket left as it was (enabled or not). A running engine with no container switches to the new
#   programs now (stopped; the next connection starts the new one); with containers it keeps the old programs until
#   it is idle, as the macOS engine is updated only when idle (docs/port/containers/PACKAGING.md §8).
# Nothing here is fatal: a package that installed its files is installed; what failed is printed.
lib=/usr/libexec/doze-containers
group=doze-containers
mark=/run/doze-containers.pkg-upgrade
upgrade=0
[ -e "$mark" ] && upgrade=1
rm -f "$mark"
case "${1:-}" in
  abort-*) upgrade=1 ;;   # Debian rolling back a failed upgrade or removal: the old state, not a new install
esac

if command -v systemd-sysusers >/dev/null 2>&1; then
  systemd-sysusers /usr/lib/sysusers.d/doze-containers.conf || echo "doze-containers: systemd-sysusers failed" >&2
fi
if ! getent group "$group" >/dev/null 2>&1; then
  groupadd --system "$group" 2>/dev/null || addgroup --system "$group" 2>/dev/null ||
    echo "doze-containers: could not create the group $group" >&2
fi

if command -v selinuxenabled >/dev/null 2>&1 && selinuxenabled && command -v restorecon >/dev/null 2>&1; then
  restorecon -R "$lib" || true
fi

if [ -e /etc/systemd/system/doze-containers.service ] || [ -e /etc/systemd/system/doze-containers.socket ]; then
  echo "doze-containers: a script install of the engine is present (/etc/systemd/system/doze-containers.*):" >&2
  echo "  its units take precedence over this package's. Remove it first: sudo doze containers uninstall" >&2
fi

command -v systemctl >/dev/null 2>&1 || exit 0
running=0
[ -d /run/systemd/system ] && running=1
[ "$running" = 1 ] && systemctl daemon-reload
if [ "$upgrade" = 0 ]; then
  systemctl enable doze-containers.socket || true
  if [ "$running" = 1 ]; then systemctl start doze-containers.socket || true; fi
  echo "doze-containers: the engine starts on the first connection to /run/doze-containers/docker.sock"
  echo "  for members of the group $group: sudo usermod -aG $group \$USER, then log out and in (or: newgrp $group)"
  echo "  docker -H unix:///run/doze-containers/docker.sock run --rm hello-world"
elif [ "$running" = 1 ] && systemctl is-active --quiet doze-containers.service; then
  # `dzc-test ps` lists the running, asleep and waking containers under a header line. An engine that cannot be asked is
  # left alone.
  if listed=$(DOZE_CONTAINERS_RUN=/run/doze-containers timeout 30 "$lib/dzc-test" ps 2>/dev/null); then
    if [ "$(printf '%s\n' "$listed" | wc -l)" -le 1 ]; then
      DOZE_CONTAINERS_RUN=/run/doze-containers timeout 60 "$lib/dzc-test" engine stop --exit >/dev/null 2>&1 || true
    else
      echo "doze-containers: containers are running: the engine keeps its previous version until they stop and it"
      echo "  is idle (or now, ending them: doze containers stop --force)"
    fi
  fi
fi
exit 0
