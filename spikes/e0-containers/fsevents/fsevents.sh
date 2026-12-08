#!/bin/bash
# fsevents.sh: file events for changes made on the Mac in a bound folder, heard by four watchers in containers
# (fsevents.ts), against a REAL engine and its VM. Prints the table and exits non-zero if any change was missed.
#
# It runs an engine of its own and touches nothing else: a throwaway home under /tmp (never ~/.doze), the socket
# inside it, DOCKER_HOST set for this script only; the bound folder is under /tmp. It stops what it started by exact
# PID and leaves no VM.
#
#   cargo xtask containers-assets --out "$T/assets"   # with a kernel that has doze-fsnotify.patch, the agent, helper, daemon
#   DOZE_CONTAINERS_ASSETS="$T/assets" spikes/e0-containers/fsevents/fsevents.sh
#
# The watchers are built here: notify-watch (cargo, aarch64-unknown-linux-musl, linked by rust-lld) and
# fsnotify-watch (go). FSEVENTS_KEEP=1 leaves the home and the daemon's log.
set -u
here=$(cd "$(dirname "$0")" && pwd)
[ "$(uname -s)" = Darwin ] || { echo "fsevents.sh is the macOS run"; exit 2; }
assets=${DOZE_CONTAINERS_ASSETS:?the asset set (DOZE_CONTAINERS_ASSETS)}
daemon=${DOZE_DAEMON:-$assets/doze-containersd}
[ -x "$daemon" ] && [ -f "$assets/Image" ] || { echo "fsevents.sh: no daemon and kernel in $assets"; exit 2; }

home=$(mktemp -d /tmp/dzfe-home.XXXXXX)
bin=$home/bin; tree=$home/tree
mkdir -p "$bin" "$tree"
target=${CARGO_TARGET_DIR:-$home/target}
(cd "$here/notify-watch" && CARGO_TARGET_DIR=$target \
  RUSTFLAGS="-C linker=rust-lld -C linker-flavor=ld.lld -C target-feature=+crt-static" \
  cargo build -q --release --target aarch64-unknown-linux-musl) || exit 2
cp "$target/aarch64-unknown-linux-musl/release/notify-watch" "$bin/"
(cd "$here/fsnotify-watch" && CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go build -o "$bin/fsnotify-watch" .) || exit 2
cp "$here/chokidar-watch.mjs" "$bin/"

export DOZE_HOME=$home DOZE_CONTAINERS_DATA=$home/containers/data DOZE_CONTAINERS_RUN=$home/containers/run
export DOZE_CONTAINERS_ASSETS=$assets DOCKER_HOST=unix://$home/containers/run/docker.sock
unset DOCKER_CONTEXT
gone() { ! kill -0 "$1" 2>/dev/null; }
wait_gone() { for _ in $(seq 1 100); do gone "$1" && return 0; sleep 0.1; done; return 1; }
"$daemon" --home "$home" --assets "$assets" --idle-exit-secs never >> "$home/daemon.out" 2>&1 &
daemon_pid=$!
cleanup() {
  trap - EXIT INT TERM
  ids=$(docker ps -aq 2>/dev/null); [ -z "$ids" ] || docker rm -f -v $ids >/dev/null 2>&1
  vm=$(cat "$DOZE_CONTAINERS_RUN/vmm.lock" 2>/dev/null)
  kill "$daemon_pid" 2>/dev/null; wait_gone "$daemon_pid"
  [ -z "$vm" ] || wait_gone "$vm" || { kill "$vm" 2>/dev/null; echo "fsevents.sh: the VM helper $vm had to be told to stop"; }
  if [ -n "${FSEVENTS_KEEP:-}" ]; then echo "kept: $home"; else rm -rf "$home"; fi
}
trap cleanup EXIT; trap 'exit 130' INT TERM
for _ in $(seq 1 100); do [ -S "$DOZE_CONTAINERS_RUN/docker.sock" ] && docker version >/dev/null 2>&1 && break; sleep 0.05; done
# An image: pulled, or with FSEVENTS_IMAGES=DIR loaded from DIR (and saved there after the first pull), since every
# run starts from an empty store and a registry limits how often one address may pull.
for image in public.ecr.aws/docker/library/alpine:3.20 public.ecr.aws/docker/library/node:22-alpine; do
  tar=${FSEVENTS_IMAGES:+$FSEVENTS_IMAGES/$(printf %s "$image" | tr "/:" "__").tar}
  if [ -n "$tar" ] && [ -f "$tar" ] && docker load -q -i "$tar" >/dev/null 2>&1; then continue; fi
  # Google's mirror of Docker Hub's library when the first registry refuses.
  mirror=mirror.gcr.io/library/${image##*/}
  docker pull -q "$image" >/dev/null 2>&1 || { docker pull -q "$mirror" >/dev/null && docker tag "$mirror" "$image"; } ||
    { echo "fsevents.sh: cannot pull $image"; exit 1; }
  [ -z "$tar" ] || { mkdir -p "$FSEVENTS_IMAGES" && docker save -o "$tar" "$image"; }
done
bun "$here/fsevents.ts" "$tree" "$bin"
