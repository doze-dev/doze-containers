# Source this: where the engine under test keeps things. The data directory is kept between runs so that images
# are fetched once; the run directory is short because a Unix socket's path is at most 103 bytes on macOS.
here=$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)
repo=$(cd "$here/../../.." && pwd)
if [ "$(uname -s)" = Linux ]; then
  # A Linux host: the engine as installed (spikes/e0-containers/linux/install.sh), run as root.
  export DOZE_CONTAINERS_DATA="${DOZE_CONTAINERS_DATA:-/var/lib/doze-containers}"
  export DOZE_CONTAINERS_RUN="${DOZE_CONTAINERS_RUN:-/run/doze-containers}"
  export DOZE_CONTAINERS_ASSETS="${DOZE_CONTAINERS_ASSETS:-/usr/local/lib/doze-containers}"
  export DZC="${DZC:-/usr/local/bin/dzc}"
fi
export DOZE_CONTAINERS_DATA="${DOZE_CONTAINERS_DATA:-$HOME/.doze-engine-dev/data}"
export DOZE_CONTAINERS_RUN="${DOZE_CONTAINERS_RUN:-/tmp/dze-$(id -u)}"
# The newest asset set `cargo xtask containers-assets` built in this tree (each set is its own directory, with a
# manifest the daemon checks), unless DOZE_CONTAINERS_ASSETS names one.
newest=$(ls -td "$repo"/target/containers-assets/*/manifest.json 2>/dev/null | head -1)
export DOZE_CONTAINERS_ASSETS="${DOZE_CONTAINERS_ASSETS:-${newest%/manifest.json}}"
export DZC="${DZC:-$repo/target/release/dzc}"
export DOZE_DOCKER_HOST="unix://$DOZE_CONTAINERS_RUN/docker.sock"
