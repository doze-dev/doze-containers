#!/bin/sh
# dev-move.sh: the one-time move of the engine's development store into the W3 layout
# (docs/port/containers/INTEGRATION-PLAN.md, W3): ~/.doze-engine-dev/data becomes <home>/containers/data, the home
# being DOZE_HOME, else ~/.doze-engine-dev/home (never the real ~/.doze). A rename on the same volume, so the images already fetched are kept. Run it by hand,
# once; env.sh only says when it is due. It refuses while any engine daemon or helper uses the old store, and when
# the new place already exists.
set -eu
from="${1:-$HOME/.doze-engine-dev/data}"
home="${DOZE_HOME:-$HOME/.doze-engine-dev/home}"
to="${home%/}/containers/data"
[ -d "$from" ] || { echo "dev-move: nothing to move ($from does not exist)"; exit 0; }
[ ! -e "$to" ] || { echo "dev-move: $to exists already; nothing moved" >&2; exit 1; }
# A daemon is started with `--data DIR`, its helper and VM hold files under it: the store must be at rest.
if pgrep -f "doze-containers[d] .*--data $from( |$)" > /dev/null || lsof +D "$from" > /dev/null 2>&1; then
  echo "dev-move: $from is in use; stop its engine first (spikes/e0-containers/engine: . ./env.sh; \"\$DZC\" engine stop)" >&2
  exit 1
fi
mkdir -p "$(dirname "$to")"
mv "$from" "$to"
echo "dev-move: $from -> $to"
