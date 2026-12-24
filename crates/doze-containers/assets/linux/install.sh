#!/bin/sh
# install.sh [--prefix DIR] [--no-systemd] [--group NAME]: installs the engine from this directory.
#   binaries to PREFIX/lib/doze-containers: doze-containerd, doze-guest, and dzc-test, the engine's own test
#   client, which uninstall.sh stops the engine with (never on the PATH);
#   the product's command, `dzc`, to PREFIX/lib/doze-containers/bin/dzc, linked as PREFIX/bin/dzc unless something
#   else already has that name (it is then left alone, and said);
#   a group (doze-containers by default) whose members may use the sockets;
#   with systemd: doze-containers.socket (listens on /run/doze-containers/docker.sock, which speaks both the Docker
#   API and the engine's protocol) and doze-containers.service (started by the first connection; exits when idle,
#   running containers kept by the agent).
# Without systemd (WSL without it, containers): start it with
#   PREFIX/lib/doze-containers/doze-containerd --socket-group GROUP --idle-exit-secs never &
# (`--idle-exit-secs never`: with nothing to start it again on the next connection, a daemon that exits when idle,
# its default after 30 s, would leave no socket behind it.)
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
mkdir -p "$lib"
install -m 0755 "$here/doze-containerd" "$here/doze-guest" "$lib/"
install -m 0755 "$here/dzc-test" "$lib/"
# The daemon under the name it had up to engine 0.1.10. One that runs keeps running until it is idle.
rm -f "$lib/doze-containersd"
[ -f "$here/VERSION" ] && install -m 0644 "$here/VERSION" "$lib/VERSION"   # the build's commit, for reports
# The set's manifest: the daemon checks doze-guest against it at start (doze_containers::assets).
[ -f "$here/manifest.json" ] && install -m 0644 "$here/manifest.json" "$lib/manifest.json"
# The uninstaller beside the programs, so the engine can be removed without the tarball it came from.
[ -f "$here/uninstall.sh" ] && install -m 0755 "$here/uninstall.sh" "$lib/uninstall.sh"
# An install from before the test client was renamed left it as $lib/dzc, linked as PREFIX/bin/dzc. That name is the
# product's command now: the old program goes, and the link too if it is still that link (anything else there is
# somebody else's and stays).
rm -f "$lib/dzc"
if [ -L "$prefix/bin/dzc" ] && [ "$(readlink "$prefix/bin/dzc")" = "$lib/dzc" ]; then rm -f "$prefix/bin/dzc"; fi
if [ -f "$here/bin/dzc" ]; then
  mkdir -p "$lib/bin" "$prefix/bin"
  install -m 0755 "$here/bin/dzc" "$lib/bin/dzc"
  if [ ! -e "$prefix/bin/dzc" ] && [ ! -L "$prefix/bin/dzc" ]; then
    ln -s "$lib/bin/dzc" "$prefix/bin/dzc"
  elif [ "$(readlink "$prefix/bin/dzc" 2>/dev/null)" != "$lib/bin/dzc" ]; then
    echo "install.sh: $prefix/bin/dzc is not this install's and was left alone; the command is $lib/bin/dzc" >&2
  fi
fi
# SELinux (Fedora, RHEL): a file under .../lib is lib_t, and systemd starts a lib_t program in its own domain
# (init_t), which may not connect to a registry (Fedora 44, 3 Dec: `avc: denied { name_connect } ... init_t ...
# http_port_t`, every pull "Permission denied"). Labelled as programs (bin_t, as anything in /usr/local/bin), the
# daemon runs as unconfined_service_t, as any service installed by hand. A rule for the next relabel too, where
# semanage is installed (policycoreutils-python-utils).
if command -v selinuxenabled >/dev/null && selinuxenabled; then
  if command -v semanage >/dev/null; then
    semanage fcontext -a -t bin_t "$lib(/.*)?" 2>/dev/null || semanage fcontext -m -t bin_t "$lib(/.*)?"
    restorecon -R "$lib"
  else
    chcon -R -t bin_t "$lib"
  fi
fi
getent group "$group" >/dev/null 2>&1 || groupadd --system "$group" 2>/dev/null || addgroup -S "$group"
if [ "$systemd" = 1 ] && [ -d /run/systemd/system ]; then
  sed -e "s#@LIB@#$lib#g" -e "s#@GROUP@#$group#g" "$here/doze-containers.service" > /etc/systemd/system/doze-containers.service
  sed -e "s#@GROUP@#$group#g" "$here/doze-containers.socket" > /etc/systemd/system/doze-containers.socket
  systemctl daemon-reload
  systemctl enable --now doze-containers.socket
  echo "installed; the engine starts on the first connection to /run/doze-containers/docker.sock"
else
  echo "installed to $lib; start the engine with: $lib/doze-containerd --socket-group $group --idle-exit-secs never &"
fi
echo "use it with: export DOCKER_HOST=unix:///run/doze-containers/docker.sock  (members of group $group, or root)"
