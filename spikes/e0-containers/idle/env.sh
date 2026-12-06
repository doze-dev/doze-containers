# Source this: this investigation's own engine instance (never the engine author's /tmp/dze-501) and Kiri's.
here=$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)
repo=$(cd "$here/../../.." && pwd)
export IDLE="$here"
export WORK="$here/work"
export DOZE_CONTAINERS_DATA="$WORK/doze/data"
export DOZE_CONTAINERS_RUN="/tmp/dzi-$(id -u)"
export DOZE_CONTAINERS_ASSETS="$WORK/doze/assets"
export DZD="$repo/target-idle/release/doze-containersd"
export DZC="$repo/target-idle/release/dzc-test"
export DOCKER_CONFIG="$WORK/dockercfg"
export DOCKER_CLI_HINTS=false
export KIRI_BASE="$WORK/kiri"
export KIRI_SOCK="/tmp/kri-$(id -u)/kiri.sock"
export IMG="public.ecr.aws/docker/library/alpine:3.20"
mkdir -p "$DOZE_CONTAINERS_DATA" "$DOZE_CONTAINERS_ASSETS" "$DOCKER_CONFIG" "$KIRI_BASE/home" "$KIRI_BASE/data" "$(dirname "$KIRI_SOCK")"
[ -f "$DOCKER_CONFIG/config.json" ] || echo '{}' > "$DOCKER_CONFIG/config.json"
for f in doze-vmm Image initramfs.cpio; do
  [ -f "$DOZE_CONTAINERS_ASSETS/$f" ] || cp "$repo/spikes/e0-containers/engine/out/assets/$f" "$DOZE_CONTAINERS_ASSETS/$f"
done
