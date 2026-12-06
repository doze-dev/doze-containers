# Source this: my own engine instance for the save/restore work (never the shared ones).
export DOZE_CONTAINERS_RUN=/tmp/dzr-$(id -u)
export DOZE_CONTAINERS_DATA=$HOME/.doze-engine-dev/dzr
export DOZE_CONTAINERS_ASSETS=${DOZE_CONTAINERS_ASSETS:-$HOME/.doze-engine-dev/dzr-assets}
. "$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)/../engine/env.sh"   # DZC: the tree's target/release/dzc-test unless set
