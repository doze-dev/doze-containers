# Source this: where the engine under test keeps things. The data directory is kept between runs so that images
# are fetched once; the run directory is short because a Unix socket's path is at most 103 bytes on macOS.
here=$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)
repo=$(cd "$here/../../.." && pwd)
export DOZE_CONTAINERS_DATA="${DOZE_CONTAINERS_DATA:-$HOME/.doze-engine-dev/data}"
export DOZE_CONTAINERS_RUN="${DOZE_CONTAINERS_RUN:-/tmp/dze-$(id -u)}"
export DOZE_CONTAINERS_ASSETS="${DOZE_CONTAINERS_ASSETS:-$here/out/assets}"
export DZC="${DZC:-$repo/target/release/dzc}"
export DOZE_DOCKER_HOST="unix://$DOZE_CONTAINERS_RUN/docker.sock"
