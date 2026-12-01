# Source this: my own engine instance for the save/restore work (never the shared ones).
export DOZE_CONTAINERS_RUN=/tmp/dzr-$(id -u)
export DOZE_CONTAINERS_DATA=$HOME/.doze-engine-dev/dzr
export DOZE_CONTAINERS_ASSETS=${DOZE_CONTAINERS_ASSETS:-$HOME/.doze-engine-dev/dzr-assets}
export DZC=/Users/srini/Code/doze-dev/wt-cutover/target-save/release/dzc
. /Users/srini/Code/doze-dev/wt-cutover/spikes/e0-containers/engine/env.sh
