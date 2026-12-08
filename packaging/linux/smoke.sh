#!/bin/sh
# smoke.sh DEB VERSION: the doze-containers package on this machine, from install to purge. Run as root, on a
# Debian or Ubuntu with systemd and a `docker` command (its own engine, if any, is left alone: separate sockets,
# units and tables). The release workflow runs it on what it built before anything is published; a failure here
# stops the release. What it proves, in order:
# - the package installs and is VERSION; the installed daemon says VERSION (`--version`);
# - activation: the group exists, the socket unit is enabled and listening (660, the group's), and no engine runs;
# - the first connection starts the engine, and a container runs: `docker run --rm hello-world` through the socket
#   prints its greeting (an image pulled from a registry, unpacked, run and removed), and `docker ps` answers;
# - the engine says what it is to both kinds of client: `docker version` (the Docker API) and `engine.status` (the
#   control protocol, asked by the package's own client) both name VERSION;
# - the product's command is /usr/bin/dzc and says VERSION; against the engine it gives the list (`dzc -a` names a
#   container docker made), `status` and `status -o json`, each in its own name (no line names `doze containers`);
# - remove takes the files, the units and the engine and keeps the group; purge takes the group and the data.
# What it does not prove: the rpm (built from the same staged files, never installed here), an upgrade, published
# ports, a second user in the group, and anything on macOS.
set -eu
[ $# -eq 2 ] || { echo "usage: $0 DEB VERSION" >&2; exit 64; }
deb=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
version=$2
lib=/usr/libexec/doze-containers
sock=/run/doze-containers/docker.sock
fail() {
  echo "smoke: $*" >&2
  journalctl -u doze-containers.service --no-pager 2> /dev/null | tail -40 >&2 || true
  exit 1
}
[ "$(id -u)" = 0 ] || fail "run as root"
step() { echo; echo "== $*"; }

step "the package"
dpkg-deb --info "$deb"
dpkg-deb --contents "$deb"
apt-get install -y "$deb"
[ "$(dpkg-query -W -f='${Version}' doze-containers)" = "$version" ] || fail "the installed package is not $version"
said=$("$lib/doze-containersd" --version | head -1)
[ "$said" = "doze-containersd $version" ] || fail "--version says '$said', not 'doze-containersd $version'"
"$lib/doze-containersd" --version
if command -v dzc-test >/dev/null 2>&1; then fail "the engine's test client is on the PATH: $(command -v dzc-test)"; fi
[ -x /usr/bin/dzc ] || fail "the package did not put dzc on the PATH as /usr/bin/dzc"
said=$(/usr/bin/dzc --version)
[ "$said" = "dzc $version" ] || fail "dzc --version says '$said', not 'dzc $version'"

step "activation"
getent group doze-containers || fail "no group doze-containers"
[ "$(systemctl is-enabled doze-containers.socket)" = enabled ] || fail "the socket is not enabled"
systemctl is-active --quiet doze-containers.socket || fail "the socket is not listening"
if systemctl is-active --quiet doze-containers.service; then fail "the engine runs before anything connected"; fi
[ "$(stat -c '%a %G' "$sock")" = "660 doze-containers" ] || fail "the socket is not 660 and the group's"
# What this host has and lacks, as the engine sees it: printed for whoever reads a failure below.
"$lib/doze-containersd" --doctor --json || true

step "a container through the socket"
out=$(timeout 300 docker -H "unix://$sock" run --rm hello-world) || fail "docker run --rm hello-world failed"
echo "$out"
echo "$out" | grep -q "Hello from Docker!" || fail "hello-world did not print its greeting"
timeout 60 docker -H "unix://$sock" ps || fail "docker ps failed"
[ -z "$(timeout 60 docker -H "unix://$sock" ps -aq)" ] || fail "the container was not removed after --rm"

step "the engine says what it is"
server=$(timeout 60 docker -H "unix://$sock" version --format '{{.Server.Version}}') || fail "docker version failed"
echo "docker version: server $server"
[ "$server" = "29.0.0-doze.$version" ] || fail "the Docker API says server version $server, not 29.0.0-doze.$version"
status=$(DOZE_CONTAINERS_RUN=/run/doze-containers timeout 60 "$lib/dzc-test" engine status) || fail "engine.status failed"
echo "$status"
echo "$status" | grep -q "\"version\": \"$version\"" || fail "engine.status does not say version $version"

step "dzc, against the engine"
timeout 120 docker -H "unix://$sock" run --name dzc-smoke hello-world > /dev/null || fail "docker run --name dzc-smoke failed"
for args in "" "-a" "status" "status -o json"; do
  # shellcheck disable=SC2086 # the words are separate arguments
  out=$(timeout 60 /usr/bin/dzc $args 2>&1) || { echo "$out" >&2; fail "dzc $args failed"; }
  echo "\$ dzc $args"; echo "$out"
  if echo "$out" | grep -q 'doze containers'; then fail "dzc $args names \`doze containers\`"; fi
  [ "$args" != "-a" ] || echo "$out" | grep -q dzc-smoke || fail "dzc -a does not list the container dzc-smoke"
done
echo "$out" | grep -q '"doze/v2"' || fail "dzc status -o json is not a doze/v2 document"
timeout 60 docker -H "unix://$sock" rm dzc-smoke > /dev/null || fail "docker rm dzc-smoke failed"

step "remove, then purge"
apt-get remove -y doze-containers
for f in "$lib" /usr/bin/dzc /usr/lib/systemd/system/doze-containers.socket /run/doze-containers; do
  [ ! -e "$f" ] || fail "$f is left after remove"
done
if systemctl is-enabled doze-containers.socket 2> /dev/null; then fail "the socket is still enabled after remove"; fi
if pgrep -f 'doze-containers[d]( |$)'; then fail "the engine still runs after remove"; fi
getent group doze-containers > /dev/null || fail "remove took the group (only purge does)"
apt-get purge -y doze-containers
if getent group doze-containers; then fail "the group is left after purge"; fi
[ ! -e /var/lib/doze-containers ] || fail "/var/lib/doze-containers is left after purge"
state=$(dpkg-query -W -f='${db:Status-Abbrev}' doze-containers 2> /dev/null || true)
case "$state" in "" | un* | pn*) ;; *) fail "dpkg still has doze-containers after purge ($state)" ;; esac
echo
echo "smoke: doze-containers $version installed, ran a container, said its version, dzc read it, and went away"
