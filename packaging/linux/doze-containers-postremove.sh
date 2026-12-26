#!/bin/sh
# doze-containers, removed (Debian: remove, then purge; rpm: $1 = 0). On upgrade (Debian: upgrade; rpm: 1) nothing.
# - remove: systemd forgets the units. The data (/var/lib/doze-containers: images, volumes, containers) and the group
#   stay, so that installing again finds them, as Debian keeps a removed package's configuration.
# - purge (Debian only): the data and the group go too. While a disk is mounted in the data, or that cannot be told, both
#   stay, and what to do is printed. The purge still ends well (exit 0), so dpkg is done with the package: a failure would
#   leave it listed as removed but not purged, and end whatever else apt was asked to do in the same run.
#   rpm has no purge: after `dnf remove` the data and the group stay (as Fedora's guidelines keep groups); how to remove
#   them by hand is in docs/port/containers/PACKAGING.md §8.
case "${1:-}" in
  remove | 0 | purge) ;;
  *) exit 0 ;;
esac
if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
  systemctl daemon-reload || true
  systemctl reset-failed doze-containers.service doze-containers.socket 2>/dev/null || true
fi

# Whether the data may go: `rm` would go into a disk that is mounted there. Fails, with $why, when something is mounted at
# $data or under it, and also when the list of mounts does not say: that is not "nothing is mounted". The list has the
# place itself, wherever a link above it leads. The same function is in the tarball's uninstall.sh.
data=/var/lib/doze-containers
data_is_free() {
  at=$(cd -P /var/lib 2>/dev/null && pwd)/doze-containers || at=$data
  # The list writes a space, a tab, a new line and a backslash in a path as \ and three digits.
  at=$(printf '%s\n' "$at" | LC_ALL=C sed -e ':a' -e '$!{' -e N -e ba -e '}' \
    -e 's/\\/\\134/g' -e 's/ /\\040/g' -e "s/$(printf '\t')/\\\\011/g" -e 's/\n/\\012/g')
  found=0
  grep -qF -e " $at/" -e " $at " /proc/self/mounts 2>/dev/null || found=$?
  case $found in
    0) why="something is mounted at $data or under it" ;;
    1) return 0 ;;
    *) why="whether something is mounted under $data cannot be told (/proc/self/mounts does not read)" ;;
  esac
  return 1
}

if [ "$1" = purge ]; then
  # What the engine itself mounts there is in its agent's own mount namespace, and gone with it (the preremove stopped it).
  if [ -e "$data" ] || [ -L "$data" ]; then
    to=$(readlink "$data" 2>/dev/null) || to=
    if data_is_free; then
      why="it could not be removed"
      rm -rf "$data"
      [ -z "$to" ] || echo "doze-containers: $data was a link; the data is still in $to" >&2
    fi
  fi
  if [ -e "$data" ] || [ -L "$data" ]; then
    echo "doze-containers: $data stays, and the group doze-containers with it: $why" >&2
    echo "  findmnt -R shows what is mounted. Unmount what is in $data, then:" >&2
    echo "  sudo rm -rf $data && sudo groupdel doze-containers" >&2
  elif getent group doze-containers >/dev/null 2>&1; then
    groupdel doze-containers 2>/dev/null || delgroup --system doze-containers 2>/dev/null || true
  fi
fi
exit 0
