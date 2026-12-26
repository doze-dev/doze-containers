#!/bin/sh
# purge-test.sh deb FILE | rpm FILE | script DIR: a disk that is mounted in the engine's data is never emptied, whatever
# removes the engine. FILE is the package (doze-containers-pkg.sh), DIR the unpacked tarball. It installs and removes the
# engine and mounts real disks (tmpfs), so it runs as root in a throwaway privileged container only (`docker run
# --privileged`): Debian or Ubuntu for `deb` and `script`, Fedora for `rpm`. No engine is started. What it proves:
# - the data, and what is on the disk, stay while one is mounted under the data, at the data itself, or while the list of
#   mounts cannot be read; the group stays with the data, and what is said names the reason;
# - deb: the purge ends well, dpkg has nothing half done, and with the disk unmounted the engine installs and purges again;
# - script: nothing at all is removed (exit 3); a disk mounted while it works is seen too;
# - the same where the path has a space, a tab, a new line or a backslash in it, which the list of mounts writes otherwise;
# - a data folder that is a link goes as a link, and where the data is is said; without a disk all of it goes.
# - rpm: dnf remove leaves the data and the group, and rpm nothing half done.
set -eu
[ $# -eq 2 ] || { echo "usage: $0 deb FILE | rpm FILE | script DIR" >&2; exit 64; }
[ "$(id -u)" = 0 ] || { echo "$0: run as root" >&2; exit 1; }
[ -e /.dockerenv ] || [ -n "${container:-}" ] || { echo "$0: only in a throwaway container" >&2; exit 1; }
kind=$1 file=$2
data=/var/lib/doze-containers
[ ! -e "$data" ] || { echo "$0: there is an engine's data here already" >&2; exit 1; }
prog=/usr/local/lib/doze-containers
out=$(mktemp)
fail() { echo "FAILED: $case: $*" >&2; cat "$out" >&2; exit 1; }
said() { grep -qF -- "$1" "$out" || fail "it does not say '$1'"; }
group() { getent group doze-containers > /dev/null; }

put() {
  case $kind in
    deb) dpkg -i "$file" ;;
    rpm) rpm -i "$file" ;;
    script) sh "$file/install.sh" --no-systemd ;;
  esac > "$out" 2>&1 || fail "the install"
  mkdir -p "$data/layers"
  echo image > "$data/layers/one"
}
# Asks for the engine and its data to go; $code is how that ended.
take() {
  code=0
  case $kind in
    deb) dpkg --purge doze-containers ;;
    rpm) rpm -e doze-containers ;;
    script) "$prog/uninstall.sh" --purge ;;
  esac > "$out" 2>&1 || code=$?
}
# The same, where /proc is empty: the list of mounts does not read.
take_blind() {
  code=0
  case $kind in
    deb) set -- dpkg --purge doze-containers ;;
    rpm) set -- rpm -e doze-containers ;;
    script) set -- "$prog/uninstall.sh" --purge ;;
  esac
  unshare -m sh -c 'mount -t tmpfs none /proc && exec "$@"' sh "$@" > "$out" 2>&1 || code=$?
}
disk() { mkdir -p "$1"; mount -t tmpfs none "$1"; echo mine > "$1/film"; }
no_package() {
  case $kind in
    deb)
      state=$(dpkg-query -W -f='${db:Status-Abbrev}' doze-containers 2> /dev/null || true)
      case "$state" in "" | un*) ;; *) fail "dpkg still has it ($state)" ;; esac
      [ -z "$(dpkg --audit)" ] || fail "dpkg has something half done: $(dpkg --audit)"
      ;;
    rpm) if rpm -q doze-containers > /dev/null; then fail "rpm still has it"; fi ;;
  esac
}
# What stays when the data cannot go.
kept() {
  group || fail "the group is gone, and the data is not"
  if [ "$kind" = script ]; then
    [ "$code" = 3 ] || fail "exit $code, not 3"
  else
    [ "$code" = 0 ] || fail "exit $code"
    no_package
  fi
}
all_gone() {
  [ "$code" = 0 ] || fail "exit $code"
  no_package
  [ ! -e "$data" ] && [ ! -L "$data" ] || fail "the data is left"
  [ "$kind" = script ] || ! group || fail "the group is left"
}
done_with() { echo "ok  $kind: $case"; }

if [ "$kind" = rpm ]; then
  case="a disk under the data"
  put; disk "$data/disk"; take; kept
  [ -f "$data/disk/film" ] && [ -f "$data/layers/one" ] || fail "the data is gone"
  done_with
  exit 0
fi

for case in "a disk under the data" "a disk at the data itself"; do
  at=$data/disk; [ "$case" = "a disk under the data" ] || at=$data
  put; disk "$at"; take; kept
  [ -f "$at/film" ] || fail "the disk was emptied"
  said "something is mounted at"
  [ "$kind" = deb ] || [ -x "$prog/doze-containerd" ] || fail "the engine was removed"
  umount "$at"
  [ -f "$data/layers/one" ] || fail "the data is gone"
  [ "$kind" = script ] || put
  take; all_gone
  done_with
done

case="the list of mounts does not read"
put; take_blind; kept
[ -f "$data/layers/one" ] || fail "the data is gone"
said "cannot be told"
[ "$kind" = script ] || put
take; all_gone
done_with

case="the data is a link"
put; mv "$data" /srv/data; ln -s /srv/data "$data"; take; all_gone
[ -f /srv/data/layers/one ] || fail "what the link leads to is gone"
said /srv/data
rm -r /srv/data
done_with

# Somebody keeps /var/lib elsewhere, in a folder that the list of mounts writes otherwise than it is.
case="a disk under the data, in a folder with a space, a tab, a new line and a backslash in its name"
odd="/srv/a disk$(printf '\t')of
mine\\040"
mkdir -p "$odd"; cp -a /var/lib "$odd/lib"; mv /var/lib /var/lib.was; ln -s "$odd/lib" /var/lib
put; disk "$data/disk"; take; kept
[ -f "$data/disk/film" ] || fail "the disk was emptied"
said "something is mounted at"
umount "$data/disk"
[ -f "$data/layers/one" ] || fail "the data is gone"
[ "$kind" = script ] || put
take; all_gone
rm /var/lib; mv /var/lib.was /var/lib; rm -r "${odd:?}"
done_with

if [ "$kind" = script ]; then
  case="a disk that is mounted while it works"
  put
  # The uninstaller stops the engine with this client, when an agent left its lock: here it mounts the disk instead.
  mkdir -p /run/doze-containers/agent "$data/disk"
  : > /run/doze-containers/agent/agent.lock
  printf '#!/bin/sh\nmount -t tmpfs none %s/disk && echo mine > %s/disk/film\n' "$data" "$data" > "$prog/dzc-test"
  take; kept
  [ -f "$data/disk/film" ] || fail "the disk was emptied"
  [ ! -e "$prog" ] || fail "the engine is left"
  said "the engine is removed, $data stays"
  umount "$data/disk"
  rm -r "$data"
  done_with
fi
echo "purge-test: $kind: all well"
