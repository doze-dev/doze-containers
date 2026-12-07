#!/bin/bash
# h2-peers.sh: the doze-h2 crate between real peers, both ways. A buildkitd (grpc-go's server) runs as a
# container of the engine with its socket on the host; the crate's relay example listens beside it; buildctl
# and the docker CLI's buildx (grpc-go's clients, through buildx's remote driver) build through the relay. The
# relay is then grpc-go's server to the clients and grpc-go's client to buildkitd, with build contexts and
# outputs of hundreds of megabytes crossing it in both directions. One line per check, PASS or FAIL; non-zero
# if any failed. About two minutes after the first pull.
#
#   cargo build --release -p doze-h2 --example relay
#   sudo DOCKER_HOST=unix:///run/doze-containers/docker.sock RELAY=<target>/release/examples/relay \
#     spikes/e0-containers/buildkit/h2-peers.sh
#
# A Linux host only (the socket is bound from the host, and a bound socket does not cross a VM). It needs the
# docker CLI with the buildx plugin. H2_PEERS_MB (300) is the size of the large context. It makes and removes
# a directory under /var/tmp, the container dzh2-bk, the builder dzh2 and the image dzh2:1.
set -u
[ "$(uname -s)" = Linux ] && [ "$(id -u)" = 0 ] || { echo "h2-peers.sh: run it as root on a Linux host"; exit 2; }
: "${DOCKER_HOST:?set DOCKER_HOST to the engine socket}" "${RELAY:?set RELAY to the built relay example}"
[ -x "$RELAY" ] || { echo "h2-peers.sh: $RELAY is not a program"; exit 2; }
docker buildx version >/dev/null 2>&1 || { echo "h2-peers.sh: the docker CLI has no buildx plugin"; exit 2; }
IMAGE=${BUILDKIT_IMAGE:-moby/buildkit:buildx-stable-1}
A=public.ecr.aws/docker/library/alpine:3.20
MB=${H2_PEERS_MB:-300}
W=$(mktemp -d /var/tmp/dzh2.XXXXXX); S=$W/sock; relay_pid=
fails=0; ran=0
ok() { ran=$((ran+1)); printf 'PASS  %s\n' "$1"; }
no() { ran=$((ran+1)); fails=$((fails+1)); printf 'FAIL  %s\n      %s\n' "$1" "$(printf %s "${2:-}" | tr '\n' ' ' | cut -c1-400)"; }
is() { if [ "$2" = "$3" ]; then ok "$1"; else no "$1" "wanted '$2', got '$3'"; fi; }
has() { case "$3" in *"$2"*) ok "$1" ;; *) no "$1" "no '$2' in: $3" ;; esac; }
bx() { BUILDKIT_PROGRESS=plain timeout 600 docker buildx "$@" 2>&1; }
cleanup() {
  docker buildx rm -f dzh2 >/dev/null 2>&1
  [ -z "$relay_pid" ] || kill "$relay_pid" 2>/dev/null
  docker rm -f -v dzh2-bk >/dev/null 2>&1
  docker rmi dzh2:1 >/dev/null 2>&1
  rm -rf "$W"
}
trap cleanup EXIT
docker rm -f -v dzh2-bk >/dev/null 2>&1; docker buildx rm -f dzh2 >/dev/null 2>&1
mkdir -p "$S" "$W/big" "$W/app" "$W/out"

# ---- The peers: buildkitd in a container, its socket on the host; the relay beside it ----------------------
docker run -d --name dzh2-bk --privileged -v "$S:/run/buildkit" "$IMAGE" >/dev/null || { echo "h2-peers.sh: cannot run $IMAGE"; exit 1; }
for _ in $(seq 100); do [ -S "$S/buildkitd.sock" ] && break; sleep 0.1; done
[ -S "$S/buildkitd.sock" ] || { echo "h2-peers.sh: buildkitd did not listen: $(docker logs dzh2-bk 2>&1 | tail -3)"; exit 1; }
"$RELAY" "$S/relay.sock" "$S/buildkitd.sock" 2> "$W/relay.log" & relay_pid=$!
for _ in $(seq 50); do [ -S "$S/relay.sock" ] && break; sleep 0.1; done

# ---- 1. buildctl (grpc-go) through the relay: unary calls ---------------------------------------------------
direct=$(docker exec dzh2-bk buildctl --addr unix:///run/buildkit/buildkitd.sock debug workers 2>&1)
relayed=$(docker exec dzh2-bk buildctl --addr unix:///run/buildkit/relay.sock debug workers 2>&1)
has "buildctl lists the workers through the relay" "linux/" "$relayed"
is "... and reads exactly what it reads from buildkitd itself" "$direct" "$relayed"
got=$(for i in 1 2 3 4 5 6 7 8; do docker exec dzh2-bk buildctl --addr unix:///run/buildkit/relay.sock debug info >/dev/null 2>&1 & done; wait; echo done)
is "eight buildctl at once" done "$got"

# ---- 2. buildx's remote driver through the relay ------------------------------------------------------------
got=$(bx create --name dzh2 --driver remote "unix://$S/relay.sock"); has "buildx takes the relay as a remote builder" dzh2 "$got"
got=$(bx inspect dzh2 --bootstrap); has "buildx reads the builder's status and platforms through it" "running" "$got"

# ---- 3. A large context up, and a large output down ---------------------------------------------------------
head -c "$((MB * 1024 * 1024))" /dev/urandom > "$W/big/blob"
sum=$(sha256sum "$W/big/blob" | cut -d' ' -f1)
printf 'FROM %s AS s\nCOPY blob /blob\nRUN sha256sum /blob | cut -d" " -f1 > /sum\nFROM scratch\nCOPY --from=s /blob /sum /\n' "$A" > "$W/big/Dockerfile"
t0=$(date +%s%3N)
got=$(bx build --builder dzh2 --output "type=local,dest=$W/out" "$W/big"); rc=$?
t1=$(date +%s%3N)
is "a build with a $MB MB context and a $MB MB output ends well ($(( (t1 - t0) / 1000 )) s)" 0 "$rc"
[ "$rc" = 0 ] || printf '      %s\n' "$(printf %s "$got" | tail -5 | tr '\n' ' ' | cut -c1-400)"
is "the context arrived whole: the sum taken in the build is the file's" "$sum" "$(cat "$W/out/sum" 2>&1)"
is "the output arrived whole: the file sent back is the file" "$sum" "$(sha256sum "$W/out/blob" 2>/dev/null | cut -d' ' -f1)"

# ---- 4. Several stages, a cache mount, a secret; loaded into the engine; built again from the cache ---------
cat > "$W/app/Dockerfile" <<EOD
FROM $A AS build
RUN --mount=type=cache,target=/c date >> /c/log && wc -l < /c/log > /count
RUN --mount=type=secret,id=tok test "\$(cat /run/secrets/tok)" = hunter2 && echo secret-seen > /s
FROM $A
COPY --from=build /count /s /
COPY <<EOT /heredoc
hello
EOT
EOD
echo hunter2 > "$W/tok"
got=$(bx build --builder dzh2 --secret "id=tok,src=$W/tok" --load -t dzh2:1 "$W/app"); rc=$?
is "a multi-stage build with a cache mount, a secret and a heredoc, loaded" 0 "$rc"
[ "$rc" = 0 ] || printf '      %s\n' "$(printf %s "$got" | tail -5 | tr '\n' ' ' | cut -c1-400)"
is "the image runs and holds what the stages made" "1 secret-seen hello" "$(timeout 60 docker run --rm dzh2:1 sh -c 'cat /count /s /heredoc' 2>&1 | tr '\n' ' ' | sed 's/ $//')"
got=$(bx build --builder dzh2 --secret "id=tok,src=$W/tok" --load -t dzh2:1 "$W/app")
has "the same build again comes from the cache" "CACHED" "$got"

# ---- 5. A build cancelled by its client; the relay and the builder go on ------------------------------------
printf 'FROM %s\nRUN sleep 120\n' "$A" > "$W/app/Dockerfile.slow"
BUILDKIT_PROGRESS=plain timeout -s INT 5 docker buildx build --builder dzh2 -f "$W/app/Dockerfile.slow" "$W/app" >/dev/null 2>&1
got=$(bx build --builder dzh2 --secret "id=tok,src=$W/tok" --load -t dzh2:1 "$W/app"); is "after a cancelled build, the next one works" 0 "$?"
got=$(docker exec dzh2-bk sh -c 'ps | grep -c "[s]leep 120"' 2>&1); is "the cancelled build's step was stopped in the builder" 0 "$got"

# ---- 6. The relay saw no broken rule ------------------------------------------------------------------------
kill -0 "$relay_pid" 2>/dev/null && ok "the relay is still running" || no "the relay is still running" "$(tail -3 "$W/relay.log")"
got=$(grep -c "HTTP/2 " "$W/relay.log"); is "no connection ended on a protocol error (the relay's log)" 0 "$got"
[ "$got" = 0 ] || grep "HTTP/2 " "$W/relay.log" | head -5
# What it holds of a stream is bounded by the stream's window, whatever the size of what crosses.
peak=$(awk '/VmHWM/ { print int($2 / 1024) }' "/proc/$relay_pid/status" 2>/dev/null)
if [ "${peak:-999}" -le 64 ]; then ok "the relay's memory peaked at $peak MB (at most 64) with $MB MB crossing each way"; else no "the relay's memory stays bounded" "peak ${peak:-unknown} MB"; fi

echo "h2-peers.sh: $((ran-fails)) of $ran passed"
[ "$fails" -eq 0 ]
