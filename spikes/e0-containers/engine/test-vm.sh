#!/bin/bash
# test-vm.sh: everything of the engine that needs the real VM, in order. `cargo test -p doze-containers` needs
# none of this (it runs against a fake agent and a fake VM, with no network).
#
#   ./build-kernel.sh            our kernel with the spike's options (or with only the chosen ones:
#                                DOZE_ENGINE_CONFIG=$PWD/chosen.config DOZE_ENGINE_IMAGE=Image-engine ./build-kernel.sh)
#   ./build-agent.sh             a patched copy of the agent (LAYERS.md says why)
#   ./mkassets.sh                the helper, the kernel, the agent and an empty data disk, in out/assets
#   cargo build --release -p doze-containers
#   ./test-vm.sh [battery|differential|replay|gates|all]
#
# The state is in ~/.doze-engine-dev/data (images are fetched once) and the sockets in /tmp/dze-$UID.
set -u
here=$(cd "$(dirname "$0")" && pwd); source "$here/env.sh"
what=${1:-all}
smoke() {
  export DOZE_CONTAINERS_DAEMON_ARGS="--idle-exit-secs never"
  "$DZC" pull public.ecr.aws/docker/library/alpine:3.20 > /dev/null || return 1
  [ "$("$DZC" run --rm public.ecr.aws/docker/library/alpine:3.20 echo hi)" = hi ] || { echo "smoke: dzc-test run failed"; return 1; }
  [ "$(DOCKER_HOST=$DOZE_DOCKER_HOST docker run --rm public.ecr.aws/docker/library/alpine:3.20 echo hi)" = hi ] || { echo "smoke: docker run failed"; return 1; }
  echo "smoke: dzc-test run and docker run print hi"
}
smoke || exit 1
case $what in battery|all) "$here/battery.sh" ;; esac
case $what in differential|all) DOZE_CONTAINERS_DAEMON_ARGS="--idle-exit-secs never" "$DZC" engine status > /dev/null; python3 "$here/differential.py" ;; esac
case $what in replay|all) DOZE_CONTAINERS_DAEMON_ARGS="--idle-exit-secs never" "$DZC" engine status > /dev/null; python3 "$here/replay.py" ;; esac
case $what in gates|all) python3 "$here/gates.py" ;; esac
