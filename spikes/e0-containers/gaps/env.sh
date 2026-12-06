# Source this: the gaps pass's own engine instance (run dir /tmp/dzg-501, data ~/.doze-engine-dev/dzg).
export DOZE_CONTAINERS_RUN=/tmp/dzg-$(id -u)
export DOZE_CONTAINERS_DATA=$HOME/.doze-engine-dev/dzg
export DOZE_CONTAINERS_ASSETS=${DOZE_CONTAINERS_ASSETS:-$HOME/.doze-engine-dev/dzg-assets}
export DOZE_CONTAINERS_DAEMON_ARGS="${DOZE_CONTAINERS_DAEMON_ARGS:---idle-exit-secs never --memory 2048 --cpus 4}"
. "$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)/../engine/env.sh"   # DZC: the tree's target/release/dzc-test unless set
export DOCKER_HOST=$DOZE_DOCKER_HOST
