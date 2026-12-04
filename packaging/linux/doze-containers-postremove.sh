#!/bin/sh
# doze-containers, removed (Debian: remove, then purge; rpm: $1 = 0). On upgrade (Debian: upgrade; rpm: 1) nothing.
# - remove: systemd forgets the units. The data (/var/lib/doze-containers: images, volumes, containers) and the group
#   stay, so that installing again finds them, as Debian keeps a removed package's configuration.
# - purge (Debian only): the data and the group go too. rpm has no purge: after `dnf remove` the data and the group
#   stay (as Fedora's guidelines keep groups); `sudo rm -rf /var/lib/doze-containers && sudo groupdel doze-containers`
#   removes them (docs/port/containers/PACKAGING.md §8).
case "${1:-}" in
  remove | 0 | purge) ;;
  *) exit 0 ;;
esac
if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
  systemctl daemon-reload || true
  systemctl reset-failed doze-containers.service doze-containers.socket 2>/dev/null || true
fi
if [ "$1" = purge ]; then
  # Anything a container mounted under the data directory is gone with its agent (the preremove stopped it); a
  # mount still there would make rm cross into it, so refuse instead.
  if grep -q ' /var/lib/doze-containers/' /proc/self/mounts 2>/dev/null; then
    echo "doze-containers: something is still mounted under /var/lib/doze-containers; not removed" >&2
  else
    rm -rf /var/lib/doze-containers
  fi
  if getent group doze-containers >/dev/null 2>&1; then
    groupdel doze-containers 2>/dev/null || delgroup --system doze-containers 2>/dev/null || true
  fi
fi
exit 0
