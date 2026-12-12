#!/bin/bash
# real-check.sh: plain `docker build` with BuildKit against a real engine, with the stock docker CLI, its buildx
# plugin and Compose. One line per check, PASS or FAIL; non-zero if any failed. Re-runnable.
#
#   DOCKER_HOST=unix://<RUN>/docker.sock spikes/e0-containers/buildkit/real-check.sh
#
# Start the engine for it with a short builder idle time and warm window, so that the sleep checks end soon:
#   doze-containersd ... --builder-idle-secs 20 --warm-secs 30      (macOS: the VM then sleeps)
# BUILDER_IDLE (20) and VM_SLEEP_WAIT (120) are how long the script waits for each; AMD64=0 leaves out the amd64
# build. On a Linux host there is no VM: "after the sleep" is after the builder stopped. Needs curl, and network for Docker Hub (alpine, busybox).
# It makes and removes a directory under $TMPDIR (never the home) and images named dzbk-check-*; it prunes the
# engine's BuildKit cache (the throwaway engine's: never point it at an engine whose cache you want).
set -u
: "${DOCKER_HOST:?set DOCKER_HOST to the engine socket}"
SOCK=${DOCKER_HOST#unix://}; RUN=$(dirname "$SOCK")
IDLE=${BUILDER_IDLE:-20}; SLEEP_WAIT=${VM_SLEEP_WAIT:-120}
W=$(mktemp -d "${TMPDIR:-/tmp}/dzbk-check.XXXXXX")
fails=0; ran=0
ok() { ran=$((ran+1)); printf 'PASS  %s\n' "$1"; }
no() { ran=$((ran+1)); fails=$((fails+1)); printf 'FAIL  %s\n      %s\n' "$1" "$(printf %s "${2:-}" | tr '\n' ' ' | cut -c1-400)"; }
is() { if [ "$2" = "$3" ]; then ok "$1"; else no "$1" "wanted '$2', got '$3'"; fi; }
bounded() { if command -v timeout >/dev/null; then timeout "$@"; else shift; "$@"; fi; }  # macOS has no timeout(1)
build() { BUILDKIT_PROGRESS=plain bounded 900 docker build "$@" 2>&1; }
cleanup() {
  docker rmi -f $(docker images -q 'dzbk-check-*' 2>/dev/null) >/dev/null 2>&1
  docker rmi -f busybox:1.36 >/dev/null 2>&1
  rm -rf "$W"
}
trap cleanup EXIT
waited() { # waited SECONDS COMMAND...: true once COMMAND is true, false if it never was
  local end=$((SECONDS + $1)); shift
  until "$@" >/dev/null 2>&1; do [ $SECONDS -ge $end ] && return 1; sleep 2; done
}
no_builder() { ! docker inspect doze-builder >/dev/null 2>&1; }
vm_asleep() { ! pgrep -f "doze-vmm --run $RUN" ; }

docker buildx version >/dev/null 2>&1 && ok "the CLI has buildx (so docker build is BuildKit)" || no "buildx" "the docker CLI has no buildx plugin"

# 1. Multi-stage, a cache mount, a build secret, a heredoc.
mkdir -p "$W/app" "$W/base" "$W/child" "$W/compose" "$W/pull"
echo "s3cr3t-$RANDOM" > "$W/secret.txt"
cat > "$W/app/Dockerfile" <<'EOF'
# syntax=docker/dockerfile:1
FROM alpine:3.20 AS build
RUN --mount=type=cache,target=/var/cache/stuff echo once >> /var/cache/stuff/runs && wc -l < /var/cache/stuff/runs > /runs
RUN --mount=type=secret,id=token sha256sum < /run/secrets/token | cut -d' ' -f1 > /token.sum
COPY <<HERE /hello.txt
hello from a heredoc
HERE
FROM alpine:3.20
COPY --from=build /token.sum /hello.txt /
CMD ["sh", "-c", "cat /hello.txt /token.sum"]
EOF
out=$(build --secret id=token,src="$W/secret.txt" -t dzbk-check-app "$W/app")
want="hello from a heredoc $(sha256sum < "$W/secret.txt" | cut -d' ' -f1)"
is "multi-stage build with a cache mount, a secret and a heredoc runs" "$want" "$(docker run --rm dzbk-check-app 2>&1 | tr '\n' ' ' | sed 's/ $//')"
case "$out" in *"127.0.0.1:15000"*|*doze-build/*) no "progress names the image, not the engine's repository" "$out" ;; *) ok "progress names the image, not the engine's repository" ;; esac

# 2. A rebuild hits the cache.
out=$(build --secret id=token,src="$W/secret.txt" -t dzbk-check-app "$W/app")
n=$(printf '%s\n' "$out" | grep -c CACHED)
[ "$n" -ge 3 ] && ok "a rebuild hits the cache ($n steps cached)" || no "a rebuild hits the cache" "$n cached: $out"

# 3. The builder is the engine's own: hidden and not removable.
case "$(docker ps -a --format '{{.Names}}')" in *doze-builder*) no "the builder is hidden from docker ps -a" ;; *) ok "the builder is hidden from docker ps -a" ;; esac
out=$(docker rm -f doze-builder 2>&1)
case "$out" in *"engine's builder"*) ok "docker rm of the builder is refused by name" ;; *) no "docker rm of the builder is refused" "$out" ;; esac

# 4. The builder stops when idle; df then says its cache without waking it.
if waited $((IDLE + 40)) no_builder; then ok "the builder stopped within $((IDLE + 40)) s of the last build"; else no "the builder stops when idle" "still there"; fi
df=$(docker system df --format '{{.Type}} {{.Size}}' | grep 'Build Cache')
case "$df" in "Build Cache 0B") no "docker system df counts BuildKit's cache" "$df" ;; "Build Cache "*) ok "docker system df counts BuildKit's cache ($df)" ;; *) no "docker system df" "$df" ;; esac
no_builder && ok "df did not start the builder" || no "df did not start the builder" "it runs"

# 5. After the VM slept (macOS) or the builder stopped (Linux): the next build wakes both and hits the cache.
if [ "$(uname -s)" = Darwin ]; then
  if waited "$SLEEP_WAIT" vm_asleep; then ok "the VM slept after the build"; else no "the VM slept after the build" "the helper of $RUN still runs"; fi
fi
out=$(build --secret id=token,src="$W/secret.txt" -t dzbk-check-app "$W/app")
n=$(printf '%s\n' "$out" | grep -c CACHED)
[ "$n" -ge 3 ] && ok "after the sleep the build woke the builder and hit the cache ($n cached)" || no "after the sleep, the cache" "$out"
is "after the sleep the image runs" "$want" "$(docker run --rm dzbk-check-app 2>&1 | tr '\n' ' ' | sed 's/ $//')"

# 6. FROM an image built here.
printf 'FROM alpine:3.20\nRUN echo from-local-base > /base.txt\n' > "$W/base/Dockerfile"
printf 'FROM dzbk-check-base\nCMD ["cat", "/base.txt"]\n' > "$W/child/Dockerfile"
build -t dzbk-check-base "$W/base" >/dev/null
out=$(build -t dzbk-check-child "$W/child")
is "FROM an image built here" "from-local-base" "$(docker run --rm dzbk-check-child 2>&1 || printf %s "$out" | tail -3)"

# 7. A local image under a registry's name: a plain build uses it, --pull asks the registry.
printf 'FROM alpine:3.20\nRUN echo local-copy > /marker\n' > "$W/base/Dockerfile.fake"
build -t dzbk-check-fake -f "$W/base/Dockerfile.fake" "$W/base" >/dev/null && docker tag dzbk-check-fake busybox:1.36
printf 'FROM busybox:1.36\nCMD ["sh", "-c", "cat /marker 2>/dev/null || echo registry-copy"]\n' > "$W/pull/Dockerfile"
build -t dzbk-check-plain "$W/pull" >/dev/null
is "a plain build uses the local image of that name" "local-copy" "$(docker run --rm dzbk-check-plain 2>&1)"
build --pull -t dzbk-check-pulled "$W/pull" >/dev/null
is "--pull gets the registry's image" "registry-copy" "$(docker run --rm dzbk-check-pulled 2>&1)"

# 8. Compose build.
printf 'FROM alpine:3.20\nCMD ["echo", "built by compose"]\n' > "$W/compose/Dockerfile"
printf 'services:\n  app:\n    build: .\n    image: dzbk-check-compose\n' > "$W/compose/compose.yaml"
out=$( (cd "$W/compose" && bounded 600 docker compose build 2>&1) )
is "docker compose build" "built by compose" "$(docker run --rm dzbk-check-compose 2>&1 || printf %s "$out" | tail -3)"

# 8b. FROM a registry no local image names: BuildKit (Go's resolver, which drops a reply not marked as one) looks the
# registry up through the builder's DNS server, with no mirror in front; then a RUN step resolves a name. In the VM
# both failed with "lookup ... on 127.0.0.11:53: i/o timeout" until the agent marked the Mac's answers (12 Dec).
mkdir -p "$W/remote"
printf 'FROM public.ecr.aws/docker/library/busybox:1.36\nRUN nslookup registry.npmjs.org >/dev/null && echo resolved-in-run > /r\nCMD ["cat", "/r"]\n' > "$W/remote/Dockerfile"
out=$(build --no-cache -t dzbk-check-remote "$W/remote")
is "FROM public.ecr.aws (the builder resolves the registry), and a RUN step resolves a name" "resolved-in-run" "$(docker run --rm dzbk-check-remote 2>&1 || printf %s "$out" | tail -3)"
docker rmi -f public.ecr.aws/docker/library/busybox:1.36 >/dev/null 2>&1

# 8c. On a Mac, a RUN step and a `--network host` container reach the Mac as every other container does: the
# router is their resolver (not BuildKit's public fallback), host.docker.internal resolves, and a server on the
# Mac's loopback answers it (decisions 0016, 0022, 0024). Before, both had 8.8.8.8 and "bad address 'host.docker.internal'".
if [ "$(uname -s)" = Darwin ] && command -v bun >/dev/null; then
  port=18093
  bun -e "Bun.serve({hostname:'127.0.0.1',port:$port,fetch(){return new Response('mac-loopback')}})" >/dev/null 2>&1 & srv=$!
  sleep 1
  printf 'FROM alpine:3.20\nRUN wget -q -O /r -T 5 http://host.docker.internal:%s/\nCMD ["cat", "/r"]\n' "$port" > "$W/remote/Dockerfile.mac"
  out=$(build --no-cache -t dzbk-check-mac -f "$W/remote/Dockerfile.mac" "$W/remote")
  is "a RUN step reaches a server on the Mac's loopback by host.docker.internal" "mac-loopback" "$(docker run --rm dzbk-check-mac 2>&1 || printf %s "$out" | tail -3)"
  is "a --network host container reaches it too" "mac-loopback" "$(docker run --rm --network host alpine:3.20 wget -q -O- -T 5 "http://host.docker.internal:$port/" 2>&1)"
  { kill "$srv"; wait "$srv"; } 2>/dev/null
  docker rmi -f dzbk-check-mac >/dev/null 2>&1
fi

# 9. An amd64 image built on an arm64 machine (AMD64=0 leaves it out): in the macOS VM its RUN steps run through
# Rosetta, on a Linux host through BuildKit's QEMU; the image is kept and runs.
arm=$(uname -m); if [ "${AMD64:-1}" = 1 ] && { [ "$arm" = arm64 ] || [ "$arm" = aarch64 ]; }; then
  printf 'FROM alpine:3.20\nRUN apk add --no-cache file >/dev/null && echo "ran as $(uname -m)"\n' > "$W/base/Dockerfile.amd64"
  out=$(build --no-cache --platform linux/amd64 -t dzbk-check-amd64 -f "$W/base/Dockerfile.amd64" "$W/base")
  case "$out" in *"ran as x86_64"*) ok "an amd64 build on arm64: its RUN ran as x86_64" ;; *) no "an amd64 build's RUN ran as x86_64" "$out" ;; esac
  is "the image kept is amd64" "amd64" "$(docker image inspect -f '{{.Architecture}}' dzbk-check-amd64 2>&1)"
  # Running it needs x86-64 translation on the machine: Rosetta in the VM; on a Linux host, QEMU's binfmt if installed.
  if [ "$(uname -s)" = Darwin ]; then
    is "the amd64 image runs (Rosetta)" "x86_64" "$(docker run --rm --platform linux/amd64 dzbk-check-amd64 uname -m 2>&1)"
  fi
fi

# 10. /build/prune (docker system prune, a CLI without buildx) wakes the builder and frees the real figure.
waited $((IDLE + 40)) no_builder
freed=$(curl -s --unix-socket "$SOCK" -X POST "http://x/v1.45/build/prune?all=1" | sed -n 's/.*"SpaceReclaimed":\([0-9]*\).*/\1/p')
[ "${freed:-0}" -gt 0 ] && ok "/build/prune freed BuildKit's cache ($freed B), not 0 B" || no "/build/prune freed the cache" "SpaceReclaimed ${freed:-none}"
is "docker system df after the prune" "Build Cache 0B" "$(docker system df --format '{{.Type}} {{.Size}}' | grep 'Build Cache')"

echo "real-check: $((ran - fails)) of $ran passed"
[ "$fails" -eq 0 ]
